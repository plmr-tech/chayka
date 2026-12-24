use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{
    id::PeerId,
    model::{Member, Uid},
};

pub const MAX_TEXT: usize = 64 * 1024;
pub const MAX_NAME: usize = 64;
pub const MAX_NOTE: usize = 500;
pub const MAX_MEMBERS: usize = 32;
pub const CHUNK: usize = 32 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileMeta {
    pub id: Uid,
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
}

/// The first packet in both directions.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Hello {
    /// The sender has the receiver in contacts or asks to add them.
    pub known: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub pass: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Packet {
    Hello(Hello),
    Ping,
    Typing { group: Option<Uid> },
    /// Delivered at least once, in order, until it is acknowledged.
    Op { id: Uid, op: Op },
    Ack { id: Uid },
    FileGet { file: Uid, offset: u64 },
    FileChunk {
        file: Uid,
        offset: u64,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    FileAck { file: Uid, offset: u64 },
    FileStop { file: Uid },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Op {
    Message {
        group: Option<Uid>,
        id: Uid,
        sent: i64,
        text: String,
        reply: Option<Uid>,
        file: Option<FileMeta>,
        ttl: u32,
    },
    Edit { id: Uid, text: String },
    Delete { id: Uid },
    React { id: Uid, emoji: String },
    Read { ids: Vec<Uid> },
    Rename { name: String },
    Group { id: Uid, name: String, members: Vec<Member>, rev: u64, closed: bool },
    Leave { group: Uid },
}

impl Op {
    pub fn message_id(&self) -> Option<Uid> {
        match self {
            Op::Message { id, .. } | Op::Edit { id, .. } | Op::React { id, .. } => Some(*id),
            _ => None,
        }
    }
}

pub fn encode(p: &Packet) -> Result<Vec<u8>> {
    Ok(rmp_serde::to_vec_named(p)?)
}

pub fn decode(b: &[u8]) -> Result<Packet> {
    Ok(rmp_serde::from_slice(b)?)
}

/// Names come from strangers: one line, no control or direction-changing characters.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control() && !is_bidi(*c)).collect();
    clip(s.trim(), MAX_NAME)
}

pub fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn is_bidi(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub fn has_member(members: &[Member], id: &PeerId) -> bool {
    members.iter().any(|m| m.id == *id)
}
