use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Serialize;
use tokio::{
    io::{AsyncRead, AsyncWrite, DuplexStream, duplex},
    sync::mpsc,
};

use crate::id::PeerId;

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
pub type BoxStream = Box<dyn Stream>;

#[async_trait]
pub trait Transport: Send + Sync {
    async fn dial(&self, peer: &PeerId) -> Result<BoxStream>;
    /// `None` means that the transport is closed.
    async fn accept(&self) -> Option<BoxStream>;
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum NetState {
    Off,
    Starting { percent: u8 },
    /// Outgoing connections work, our address is being published.
    Publishing,
    Online,
    Failed { error: String },
}

/// In-process network for tests.
#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<HashMap<PeerId, mpsc::Sender<DuplexStream>>>>);

pub struct HubTransport {
    hub: Hub,
    rx: tokio::sync::Mutex<mpsc::Receiver<DuplexStream>>,
}

impl Hub {
    pub fn join(&self, id: PeerId) -> HubTransport {
        let (tx, rx) = mpsc::channel(16);
        self.0.lock().unwrap().insert(id, tx);
        HubTransport { hub: self.clone(), rx: rx.into() }
    }

    pub fn leave(&self, id: &PeerId) {
        self.0.lock().unwrap().remove(id);
    }
}

#[async_trait]
impl Transport for HubTransport {
    async fn dial(&self, peer: &PeerId) -> Result<BoxStream> {
        let tx = self.hub.0.lock().unwrap().get(peer).cloned().context("peer is offline")?;
        let (a, b) = duplex(1 << 18);
        if tx.send(b).await.is_err() {
            bail!("peer is offline");
        }
        Ok(Box::new(a))
    }

    async fn accept(&self) -> Option<BoxStream> {
        self.rx.lock().await.recv().await.map(|s| Box::new(s) as BoxStream)
    }
}
