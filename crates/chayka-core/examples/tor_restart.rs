//! Closes a profile and opens it again on the real Tor network, several times.
//! `cargo run --release --example tor_restart -- [path to lyrebird]`

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use chayka_core::{Engine, model::*, net::NetState, tor::Tor};
use tokio::time::{sleep, timeout};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    let helper = PathBuf::from(std::env::args().nth(1).unwrap_or("lyrebird".into()));
    let tmp = tempfile::tempdir()?;
    let (dir, files) = (tmp.path().join("p"), tmp.path().join("files"));
    drop(Engine::create(&dir, "password", "Ann", &files)?);
    for round in 0..3 {
        let e = Engine::open(&dir, "password", &files)?;
        let tor = Tor::start(&e, &helper).await?;
        let t = Instant::now();
        while e.net() != NetState::Online {
            ensure!(t.elapsed() < Duration::from_secs(120), "still offline");
            sleep(Duration::from_millis(100)).await;
        }
        println!("round {round}: online in {:.1?}", t.elapsed());
        tor.set_masking([Masking::Snowflake, Masking::Direct][round % 2], "").await.context("cannot switch")?;
        e.close();
        let t = Instant::now();
        let stopped = tor.stop();
        drop((tor, e));
        timeout(Duration::from_secs(20), stopped).await.context("Arti did not stop")?;
        println!("round {round}: stopped in {:.1?}", t.elapsed());
    }
    Ok(())
}
