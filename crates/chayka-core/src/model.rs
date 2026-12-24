use std::{collections::BTreeMap, fmt, path::PathBuf, str::FromStr};

use anyhow::{Result, ensure};
use data_encoding::HEXLOWER;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::id::PeerId;

/// A random 128-bit id of a message, group or file.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uid(pub [u8; 16]);

impl Uid {
    pub fn new() -> Self {
        Self(crate::random())
    }
}

impl Default for Uid {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Uid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&HEXLOWER.encode(&self.0))
    }
}

impl fmt::Debug for Uid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl FromStr for Uid {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let v = HEXLOWER.decode(s.as_bytes())?;
        ensure!(v.len() == 16, "bad id");
        Ok(Self(v.as_slice().try_into()?))
    }
}

impl Serialize for Uid {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Uid {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

/// A conversation: a contact or a group. The text form is the address or `g:<id>`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Chat {
    Peer(PeerId),
    Group(Uid),
}

impl fmt::Display for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Chat::Peer(p) => write!(f, "{p}"),
            Chat::Group(g) => write!(f, "g:{g}"),
        }
    }
}

impl FromStr for Chat {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.strip_prefix("g:") {
            Some(g) => Chat::Group(g.parse()?),
            None => Chat::Peer(s.parse()?),
        })
    }
}

impl Serialize for Chat {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Chat {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    /// Both sides agreed.
    Contact,
    /// We asked, they have not answered yet.
    Outgoing,
    /// They asked, we have not answered yet.
    Incoming,
    Blocked,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Peer {
    pub id: PeerId,
    /// The name the peer gave to themselves.
    pub name: String,
    /// The name we gave to the peer.
    #[serde(default)]
    pub alias: String,
    pub relation: Relation,
    /// The pass from their invite, sent with our contact request.
    #[serde(default)]
    pub pass: String,
    /// The text of the contact request.
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub last_seen: Option<i64>,
    #[serde(default)]
    pub prefs: Prefs,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub unread: u32,
    /// Everything up to this position has been read.
    #[serde(default)]
    pub read_seq: u64,
    /// Disappearing messages, seconds. Zero keeps them.
    #[serde(default)]
    pub ttl: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: PeerId,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub id: Uid,
    pub name: String,
    pub owner: PeerId,
    pub members: Vec<Member>,
    pub rev: u64,
    /// False until the user accepts the invitation.
    pub joined: bool,
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub prefs: Prefs,
}

impl Group {
    pub fn has(&self, id: &PeerId) -> bool {
        self.members.iter().any(|m| m.id == *id)
    }

    pub fn active(&self) -> bool {
        self.joined && !self.closed
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    Offered,
    Active,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileInfo {
    pub id: Uid,
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
    pub state: FileState,
    /// The source on the sender side, the destination on the receiver side.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Metadata has to be cut out of the source while it is being sent.
    #[serde(default)]
    pub stripped: bool,
    #[serde(default)]
    pub got: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Receipt {
    pub delivered: Option<i64>,
    pub read: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: Uid,
    pub chat: Chat,
    /// `None` is us.
    pub from: Option<PeerId>,
    /// Position in the chat: local, monotonic.
    pub seq: u64,
    pub sent: i64,
    #[serde(default)]
    pub received: Option<i64>,
    pub text: String,
    #[serde(default)]
    pub reply: Option<Uid>,
    #[serde(default)]
    pub file: Option<FileInfo>,
    #[serde(default)]
    pub edited: bool,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub expires: Option<i64>,
    #[serde(default)]
    pub reactions: BTreeMap<PeerId, String>,
    #[serde(default)]
    pub receipts: BTreeMap<PeerId, Receipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Masking {
    Direct,
    Snowflake,
    Obfs4,
    Custom,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub pass: String,
    pub theme: String,
    pub masking: Masking,
    pub bridges: String,
    pub downloads: Option<PathBuf>,
    pub auto_images: bool,
    pub send_read: bool,
    pub send_typing: bool,
    pub strip_metadata: bool,
    pub notify_text: bool,
    /// Minutes without activity before the profile is closed. Zero never closes it.
    pub autolock: u32,
    pub close_to_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: String::new(),
            pass: crate::Invite::new_pass(),
            theme: "auto".into(),
            masking: Masking::Direct,
            bridges: String::new(),
            downloads: None,
            auto_images: false,
            send_read: true,
            send_typing: true,
            strip_metadata: true,
            notify_text: false,
            autolock: 0,
            close_to_tray: cfg!(windows),
        }
    }
}
