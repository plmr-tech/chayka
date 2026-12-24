#![forbid(unsafe_code)]

pub mod crypto;
pub mod engine;
pub mod files;
pub mod id;
pub mod model;
pub mod net;
pub mod proto;
pub mod store;
pub mod strip;
pub mod tor;

pub use engine::Engine;
pub use id::{Identity, Invite, PeerId};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("system randomness is unavailable");
    b
}
