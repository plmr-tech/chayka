//! Tor inside the process: our onion service, outgoing streams and pluggable transports.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use arti_client::{
    DataStream, IsolationToken, StreamPrefs, TorClient, TorClientConfig,
    config::{BoolOrAuto, BridgeConfigBuilder, TorClientConfigBuilder, pt::TransportConfigBuilder},
};
use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream as Incoming};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    runtime::{Builder, Runtime},
    sync::Mutex,
    task::JoinHandle,
    time::timeout,
};
use tor_cell::relaycell::msg::{Connected, End, EndReason};
use tor_config::{ExplicitOrAuto, Reconfigure};
use tor_hsservice::{RunningOnionService, StreamRequest, config::OnionServiceConfigBuilder, status::State};
use tor_keymgr::config::ArtiKeystoreKind;
use tor_llcrypto::pk::ed25519;
use tor_proto::stream::IncomingStreamRequest;
use tor_rtcompat::PreferredRuntime;

use crate::{
    Engine,
    id::PeerId,
    model::Masking,
    net::{BoxStream, NetState, Transport},
};

pub const PORT: u16 = 9559;
const PT_START: Duration = Duration::from_secs(20);

/// Public bridges shipped with Tor Browser, from `pt_config.json` of Tor Expert Bundle.
pub const SNOWFLAKE: &str = include_str!("../bridges/snowflake.txt");
pub const OBFS4: &str = include_str!("../bridges/obfs4.txt");

pub struct Tor {
    client: Arc<TorClient<PreferredRuntime>>,
    incoming: Mutex<Incoming<'static, StreamRequest>>,
    service: Arc<RunningOnionService>,
    dir: PathBuf,
    helper: PathBuf,
    helper_process: Mutex<Option<Child>>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    /// Some tasks of Arti outlive its client and hold the state lock. They all live here and end together.
    runtime: std::sync::Mutex<Option<Runtime>>,
}

/// Shuts the runtime down without waiting, which is allowed in async code.
struct Guard(Option<Runtime>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(r) = self.0.take() {
            r.shutdown_background();
        }
    }
}

impl Tor {
    /// `helper` is the path to `lyrebird`, the pluggable transport client of Tor Project.
    pub async fn start(engine: &Arc<Engine>, helper: &Path) -> Result<Arc<Self>> {
        engine.set_net(NetState::Starting { percent: 0 });
        // Fails only when a provider is already installed, which is fine.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let dir = engine.dir().join("tor");
        std::fs::create_dir_all(&dir)?;
        // Introduction points of the last run are useless: their keys were only in memory.
        match std::fs::remove_dir_all(dir.join("state").join("hss")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).context("cannot clean the onion service state"),
            _ => {}
        }
        let s = engine.settings();
        let (config, process) = configure(&dir, helper, s.masking, &s.bridges).await?;
        let secret = ed25519::ExpandedKeypair::from(&ed25519::Keypair::from_bytes(&engine.identity().seed()));
        let service_config = OnionServiceConfigBuilder::default().nickname("chayka".parse()?).build()?;
        let mut runtime = Guard(Some(Builder::new_multi_thread().worker_threads(4).thread_name("tor").enable_all().build()?));
        let start = async move {
            let client = TorClient::builder().config(config).create_unbootstrapped_async().await?;
            let (service, requests) = client
                .launch_onion_service_with_hsid(service_config, secret.into())?
                .context("the onion service is disabled")?;
            anyhow::Ok((client, service, requests))
        };
        let (client, service, requests) = runtime.0.as_ref().context("no runtime")?.spawn(start).await??;
        ensure!(service.onion_address().is_some_and(|a| a.as_ref() == &engine.id().0), "the onion address does not match");

        let me = Arc::new(Self {
            client,
            incoming: Mutex::new(tor_hsservice::handle_rend_requests(requests).boxed()),
            service,
            dir,
            helper: helper.into(),
            helper_process: Mutex::new(process),
            tasks: Default::default(),
            runtime: std::sync::Mutex::new(runtime.0.take()),
        });
        me.watch(engine);
        engine.attach(me.clone());
        Ok(me)
    }

    fn watch(&self, engine: &Arc<Engine>) {
        let client = self.client.clone();
        let boot = tokio::spawn(async move {
            loop {
                match client.bootstrap().await {
                    Ok(()) => return,
                    Err(e) => tracing::warn!("bootstrap failed, trying again: {e}"),
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        let (client, service, engine) = (self.client.clone(), self.service.clone(), Arc::downgrade(engine));
        let watch = tokio::spawn(async move {
            let mut boot = client.bootstrap_events();
            let mut hs = service.status_events();
            loop {
                let b = client.bootstrap_status();
                let state = if !b.ready_for_traffic() {
                    NetState::Starting { percent: (b.as_frac() * 100.0) as u8 }
                } else if matches!(service.status().state(), State::Running | State::DegradedReachable) {
                    NetState::Online
                } else {
                    NetState::Publishing
                };
                let Some(e) = engine.upgrade() else { return };
                e.set_net(state);
                drop(e);
                tokio::select! {
                    Some(_) = boot.next() => {}
                    Some(_) = hs.next() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
        });
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).extend([boot, watch]);
    }

    /// Switches the way we reach Tor without closing the profile.
    pub async fn set_masking(&self, masking: Masking, bridges: &str) -> Result<()> {
        let (config, process) = configure(&self.dir, &self.helper, masking, bridges).await?;
        self.client.reconfigure(&config, Reconfigure::WarnOnFailures)?;
        *self.helper_process.lock().await = process;
        Ok(())
    }

    /// The future resolves when Arti has let go of its files. All owners of `self` must drop it first.
    /// Starting again earlier would leave the new client with a read-only state.
    pub fn stop(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        for t in self.tasks.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            t.abort();
        }
        drop(Guard(self.runtime.lock().unwrap_or_else(|e| e.into_inner()).take()));
        self.client.wait_for_stop()
    }
}

impl Drop for Tor {
    fn drop(&mut self) {
        drop(self.stop());
    }
}

#[async_trait]
impl Transport for Tor {
    async fn dial(&self, peer: &PeerId) -> Result<BoxStream> {
        let mut prefs = StreamPrefs::new();
        prefs.connect_to_onion_services(BoolOrAuto::Explicit(true)).set_isolation(IsolationToken::new());
        let s: DataStream = self.client.connect_with_prefs((peer.onion(), PORT), &prefs).await?;
        Ok(Box::new(s))
    }

    async fn accept(&self) -> Option<BoxStream> {
        let mut incoming = self.incoming.lock().await;
        loop {
            let request = incoming.next().await?;
            let ours = matches!(request.request(), IncomingStreamRequest::Begin(b) if b.port().get() == PORT);
            if !ours {
                let _ = request.reject(End::new_with_reason(EndReason::DONE)).await;
                continue;
            }
            match request.accept(Connected::new_empty()).await {
                Ok(s) => return Some(Box::new(s)),
                Err(e) => tracing::debug!("cannot accept a stream: {e}"),
            }
        }
    }
}

pub fn bridge_lines(masking: Masking, custom: &str) -> Vec<String> {
    let text = match masking {
        Masking::Direct => "",
        Masking::Snowflake => SNOWFLAKE,
        Masking::Obfs4 => OBFS4,
        Masking::Custom => custom,
    };
    text.lines()
        .map(|l| l.trim())
        .map(|l| l.strip_prefix("Bridge ").unwrap_or(l).trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

fn parse_bridges(lines: &[String]) -> Result<Vec<BridgeConfigBuilder>> {
    lines
        .iter()
        .enumerate()
        .map(|(n, l)| l.parse::<BridgeConfigBuilder>().map_err(|e| anyhow!("bridge line {}: {e}", n + 1)))
        .collect()
}

pub fn check_bridges(masking: Masking, custom: &str) -> Result<()> {
    let lines = bridge_lines(masking, custom);
    ensure!(masking == Masking::Direct || !lines.is_empty(), "add at least one bridge line");
    parse_bridges(&lines).map(drop)
}

async fn configure(dir: &Path, helper: &Path, masking: Masking, custom: &str) -> Result<(TorClientConfig, Option<Child>)> {
    check_bridges(masking, custom)?;
    let mut b = TorClientConfigBuilder::from_directories(dir.join("state"), dir.join("cache"));
    b.address_filter().allow_onion_addrs(true);
    // The identity key lives only in memory and in the encrypted profile.
    b.storage().keystore().primary().kind(ExplicitOrAuto::Explicit(ArtiKeystoreKind::Ephemeral));
    if masking == Masking::Direct {
        b.bridges().enabled(BoolOrAuto::Explicit(false));
        return Ok((b.build()?, None));
    }
    let lines = bridge_lines(masking, custom);
    b.bridges().enabled(BoolOrAuto::Explicit(true));
    b.bridges().bridges().extend(parse_bridges(&lines)?);
    let names: Vec<&str> = ["obfs4", "webtunnel", "snowflake", "meek_lite"]
        .into_iter()
        .filter(|t| lines.iter().any(|l| l.split_whitespace().next() == Some(t)))
        .collect();
    if names.is_empty() {
        return Ok((b.build()?, None));
    }
    let (child, proxies) = launch_helper(dir, helper, &names).await?;
    for (name, addr) in proxies {
        let mut t = TransportConfigBuilder::default();
        t.protocols(vec![name.parse()?]).proxy_addr(addr.parse()?);
        b.bridges().transports().push(t);
    }
    Ok((b.build()?, Some(child)))
}

/// Speaks the client side of the Tor pluggable transport protocol, version 1.
/// We start the helper ourselves to keep its console window hidden on Windows.
async fn launch_helper(dir: &Path, helper: &Path, names: &[&str]) -> Result<(Child, Vec<(String, String)>)> {
    let state = dir.join("transport");
    std::fs::create_dir_all(&state)?;
    let mut cmd = Command::new(helper);
    cmd.env("TOR_PT_MANAGED_TRANSPORT_VER", "1")
        .env("TOR_PT_STATE_LOCATION", &state)
        .env("TOR_PT_CLIENT_TRANSPORTS", names.join(","))
        .env("TOR_PT_EXIT_ON_STDIN_CLOSE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().with_context(|| format!("cannot start {}", helper.display()))?;
    let mut out = BufReader::new(child.stdout.take().context("no output")?).lines();
    let mut found = vec![];
    let read = async {
        while let Some(line) = out.next_line().await? {
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["CMETHOD", name, "socks5", addr, ..] => found.push((name.to_string(), addr.to_string())),
                ["CMETHODS", "DONE"] => return Ok(()),
                ["CMETHOD-ERROR", ..] | ["ENV-ERROR", ..] | ["VERSION-ERROR", ..] => bail!("masking transport: {line}"),
                _ => {}
            }
        }
        bail!("the masking transport stopped")
    };
    timeout(PT_START, read).await.context("the masking transport does not answer")??;
    ensure!(!found.is_empty(), "the masking transport offers nothing");
    tokio::spawn(async move { while let Ok(Some(_)) = out.next_line().await {} });
    Ok((child, found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_bridges_parse() {
        assert!(check_bridges(Masking::Snowflake, "").is_ok());
        assert!(check_bridges(Masking::Obfs4, "").is_ok());
        assert!(check_bridges(Masking::Direct, "").is_ok());
        assert!(check_bridges(Masking::Custom, "\n # note\n").is_err());
        assert!(check_bridges(Masking::Custom, "obfs4 nonsense").is_err());
        let web = "Bridge webtunnel 192.0.2.5:443 316E643333645F6D79216558614D3931657A5F5F url=https://example.com/secret ver=0.0.1";
        assert!(check_bridges(Masking::Custom, web).is_ok());
    }
}
