//! Two profiles meet through the real Tor network.
//! `cargo run --release --example tor_pair -- [direct|snowflake|obfs4|<file with bridge lines>] [path to lyrebird]`

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use chayka_core::{Engine, model::*, net::NetState, tor::Tor};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    let mut args = std::env::args().skip(1);
    let mut bridges = String::new();
    let masking = match args.next().as_deref() {
        Some("snowflake") => Masking::Snowflake,
        Some("obfs4") => Masking::Obfs4,
        None | Some("direct") => Masking::Direct,
        Some(file) => {
            bridges = std::fs::read_to_string(file)?;
            Masking::Custom
        }
    };
    let helper = PathBuf::from(args.next().unwrap_or("lyrebird".into()));
    let tmp = tempfile::tempdir()?;
    let t = Instant::now();
    let log = |s: &str| println!("{:6.1}s  {s}", t.elapsed().as_secs_f32());

    let mut nodes = vec![];
    for name in ["Ann", "Bob"] {
        let e = Engine::create(&tmp.path().join(name), "password", name, &tmp.path().join(format!("{name}-files")))?;
        e.update_settings(Settings { masking, bridges: bridges.clone(), ..e.settings() })?;
        let tor = Tor::start(&e, &helper).await?;
        nodes.push((e, tor));
    }
    let (a, b) = (nodes[0].0.clone(), nodes[1].0.clone());
    until("both online", 240, || a.net() == NetState::Online && b.net() == NetState::Online).await?;
    log("both online");
    a.add_contact(&b.snapshot().invite, "", "hello")?;
    let relation = |e: &Engine| e.snapshot().chats.first().and_then(|c| c.relation);
    until("request", 240, || relation(&b) == Some(Relation::Incoming)).await?;
    log("contact request arrived");
    b.accept_contact(&a.id())?;
    until("contact", 240, || relation(&a) == Some(Relation::Contact) && a.snapshot().chats[0].online).await?;
    log("contact accepted");

    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    let mut rtt = vec![];
    for i in 0..5 {
        let s = Instant::now();
        let m = a.send_text(&ab, &format!("message {i}"), None)?;
        until("ack", 60, || a.messages(&ab, None, 1).iter().any(|x| x.id == m.id && x.receipts[&b.id()].delivered.is_some())).await?;
        rtt.push(s.elapsed().as_millis());
    }
    log(&format!("5 messages delivered, round trips in ms: {rtt:?}"));

    let src = tmp.path().join("file.bin");
    std::fs::write(&src, vec![7u8; 5_000_000])?;
    let m = a.send_file(&ab, &src, "", None).await?;
    until("offer", 60, || b.messages(&ba, None, 1).iter().any(|x| x.id == m.id)).await?;
    let s = Instant::now();
    b.accept_file(&m.id)?;
    until("file", 240, || b.messages(&ba, None, 1)[0].file.as_ref().unwrap().state == FileState::Done).await?;
    log(&format!("5 MB file verified, {:.0} KB/s", 5000.0 / s.elapsed().as_secs_f32()));

    let seed = b.identity().seed();
    let leaked = walk(tmp.path()).into_iter().any(|p| std::fs::read(p).is_ok_and(|d| d.windows(32).any(|w| w == seed)));
    println!("identity key in clear text on disk: {leaked}");
    a.close();
    b.close();
    if leaked { bail!("the key leaked") } else { Ok(()) }
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
    }
    out
}

async fn until(what: &str, secs: u64, f: impl Fn() -> bool) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    bail!("timed out: {what}")
}
