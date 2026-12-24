//! Contacts, messages, groups, delivery and connections. Knows nothing about Tor or the interface.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::{
    io::split,
    sync::{Notify, Semaphore, broadcast, mpsc, watch},
    time::{sleep, timeout},
};

use crate::{
    crypto,
    files::{self, Source},
    id::{self, Identity, Invite, PeerId},
    model::*,
    net::{BoxStream, NetState, Transport},
    now_ms,
    proto::{self, CHUNK, FileMeta, Hello, MAX_MEMBERS, MAX_NOTE, MAX_TEXT, Op, Packet, clean_name, clip},
    store::{self, Store},
};

const HANDSHAKE: Duration = Duration::from_secs(60);
const DIAL: Duration = Duration::from_secs(90);
const SILENCE: Duration = Duration::from_secs(120);
const SETTLED: Duration = Duration::from_secs(30);
const WINDOW: u64 = 1 << 20;
const MAX_REQUESTS: usize = 100;
const MAX_QUEUED: usize = 50_000;
const AUTO_IMAGE: u64 = 5 << 20;
const PREVIEW: u64 = 16 << 20;
const MAX_TTL: u32 = 366 * 86_400;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// The chat list, a contact, a group or settings have changed.
    Chats,
    Message { message: Box<Message> },
    Removed { chat: Chat, id: Uid },
    Typing { chat: Chat, from: PeerId },
    File { chat: Chat, id: Uid, got: u64, size: u64 },
    Notify { chat: Chat, title: String, text: String },
    Net { net: NetState },
}

#[derive(Serialize)]
pub struct ChatView {
    pub chat: Chat,
    pub title: String,
    pub name: String,
    pub relation: Option<Relation>,
    pub online: bool,
    pub verified: bool,
    pub note: String,
    pub last_seen: Option<i64>,
    pub prefs: Prefs,
    pub last: Option<Message>,
    pub members: Vec<Member>,
    pub owner: Option<PeerId>,
    pub joined: bool,
    pub closed: bool,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub me: PeerId,
    pub invite: String,
    pub settings: Settings,
    pub downloads: PathBuf,
    pub chats: Vec<ChatView>,
}

#[derive(Serialize, Deserialize)]
struct Queued {
    seq: u64,
    peer: PeerId,
    id: Uid,
    op: Op,
}

struct Link {
    initiator: PeerId,
    generation: u64,
    since: Instant,
    ctrl: mpsc::UnboundedSender<Packet>,
    queued: Arc<AtomicUsize>,
    bulk: mpsc::Sender<Packet>,
    kill: Arc<Notify>,
}

impl Link {
    fn send(&self, p: Packet) {
        self.queued.fetch_add(1, Ordering::Relaxed);
        let _ = self.ctrl.send(p);
    }
}

#[derive(Default)]
struct Dial {
    busy: bool,
    failures: u32,
    next: Option<Instant>,
}

struct Download {
    file: File,
    got: u64,
    shown: Instant,
}

#[derive(Default)]
struct State {
    settings: Settings,
    peers: BTreeMap<PeerId, Peer>,
    groups: BTreeMap<Uid, Group>,
    messages: HashMap<Chat, BTreeMap<u64, Message>>,
    index: HashMap<Uid, (Chat, u64)>,
    files: HashMap<Uid, Uid>,
    outbox: HashMap<PeerId, BTreeMap<u64, Queued>>,
    seq: u64,
    links: HashMap<PeerId, Link>,
    dials: HashMap<PeerId, Dial>,
    serving: HashMap<(PeerId, Uid), watch::Sender<u64>>,
    downloads: HashMap<Uid, Download>,
    /// Peers whose message we could not place yet: their group is still unknown to us.
    starved: HashSet<PeerId>,
}

impl State {
    fn relation(&self, p: &PeerId) -> Option<Relation> {
        self.peers.get(p).map(|p| p.relation)
    }

    fn is_contact(&self, p: &PeerId) -> bool {
        self.relation(p) == Some(Relation::Contact)
    }

    fn shares_group(&self, p: &PeerId) -> bool {
        self.relation(p) != Some(Relation::Blocked) && self.groups.values().any(|g| g.active() && g.has(p))
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn message(&self, id: &Uid) -> Option<&Message> {
        let (chat, seq) = self.index.get(id)?;
        self.messages.get(chat)?.get(seq)
    }

    fn message_mut(&mut self, id: &Uid) -> Option<&mut Message> {
        let (chat, seq) = self.index.get(id)?;
        self.messages.get_mut(chat)?.get_mut(seq)
    }

    fn by_file(&self, file: &Uid) -> Option<&Message> {
        self.message(self.files.get(file)?)
    }

    fn insert(&mut self, m: Message) {
        self.index.insert(m.id, (m.chat, m.seq));
        if let Some(f) = &m.file {
            self.files.insert(f.id, m.id);
        }
        self.seq = self.seq.max(m.seq);
        self.messages.entry(m.chat).or_default().insert(m.seq, m);
    }

    fn prefs_mut(&mut self, chat: &Chat) -> Option<&mut Prefs> {
        match chat {
            Chat::Peer(p) => self.peers.get_mut(p).map(|p| &mut p.prefs),
            Chat::Group(g) => self.groups.get_mut(g).map(|g| &mut g.prefs),
        }
    }

    fn name_of(&self, p: &PeerId) -> String {
        if let Some(p) = self.peers.get(p) {
            if !p.alias.is_empty() {
                return p.alias.clone();
            }
            if !p.name.is_empty() {
                return p.name.clone();
            }
        }
        self.groups
            .values()
            .flat_map(|g| &g.members)
            .find(|m| m.id == *p && !m.name.is_empty())
            .map(|m| m.name.clone())
            .unwrap_or_else(|| p.to_string()[..8].to_string())
    }

    fn can_talk(&self, chat: &Chat, p: &PeerId) -> bool {
        match chat {
            Chat::Peer(c) => c == p && self.is_contact(p),
            Chat::Group(g) => {
                self.relation(p) != Some(Relation::Blocked) && self.groups.get(g).is_some_and(|g| !g.closed && g.has(p))
            }
        }
    }
}

enum Verdict {
    Accept,
    Refuse,
    Silent,
}

pub struct Engine {
    me: Identity,
    id: PeerId,
    store: Store,
    st: Mutex<State>,
    events: broadcast::Sender<Event>,
    net: watch::Sender<NetState>,
    wake: Notify,
    closed: watch::Sender<bool>,
    default_downloads: PathBuf,
}

impl Engine {
    pub fn create(dir: &Path, password: &str, name: &str, downloads: &Path) -> Result<Arc<Self>> {
        let name = clean_name(name);
        ensure!(!name.is_empty(), "the name is empty");
        let store = Store::create(dir, password)?;
        let me = Identity::generate();
        store.put("seed", &me.seed())?;
        let st = State { settings: Settings { name, ..Default::default() }, ..Default::default() };
        store.put("settings", &st.settings)?;
        Ok(Self::build(me, store, st, downloads))
    }

    pub fn open(dir: &Path, password: &str, downloads: &Path) -> Result<Arc<Self>> {
        let (store, records) = Store::open(dir, password)?;
        let (mut st, mut me) = (State::default(), None);
        for (key, value) in records {
            let r = (|| -> Result<()> {
                match key.split('/').next().unwrap_or("") {
                    "seed" => me = Some(Identity::from_seed(&store::decode(&value)?)),
                    "settings" => st.settings = store::decode(&value)?,
                    "peer" => {
                        let p: Peer = store::decode(&value)?;
                        st.peers.insert(p.id, p);
                    }
                    "group" => {
                        let g: Group = store::decode(&value)?;
                        st.groups.insert(g.id, g);
                    }
                    "msg" => st.insert(store::decode(&value)?),
                    "out" => {
                        let q: Queued = store::decode(&value)?;
                        st.seq = st.seq.max(q.seq);
                        st.outbox.entry(q.peer).or_default().insert(q.seq, q);
                    }
                    _ => {}
                }
                Ok(())
            })();
            if let Err(e) = r {
                tracing::warn!("skipped a record: {e}");
            }
        }
        Ok(Self::build(me.context("the profile has no identity")?, store, st, downloads))
    }

    fn build(me: Identity, store: Store, st: State, downloads: &Path) -> Arc<Self> {
        Arc::new(Self {
            id: me.id(),
            me,
            store,
            st: Mutex::new(st),
            events: broadcast::channel(4096).0,
            net: watch::channel(NetState::Off).0,
            wake: Notify::new(),
            closed: watch::channel(false).0,
            default_downloads: downloads.into(),
        })
    }

    pub fn id(&self) -> PeerId {
        self.id
    }

    pub fn identity(&self) -> &Identity {
        &self.me
    }

    pub fn dir(&self) -> &Path {
        self.store.dir()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn net(&self) -> NetState {
        self.net.borrow().clone()
    }

    pub fn set_net(&self, s: NetState) {
        if self.net.send_replace(s.clone()) != s {
            if matches!(s, NetState::Online | NetState::Publishing) {
                for d in self.state().dials.values_mut() {
                    d.next = None;
                    d.failures = 0;
                }
                self.wake.notify_one();
            }
            self.emit(Event::Net { net: s });
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn emit_message(&self, m: &Message) {
        self.emit(Event::Message { message: Box::new(m.clone()) });
    }

    fn save_peer(&self, st: &State, id: &PeerId) -> Result<()> {
        match st.peers.get(id) {
            Some(p) => self.store.put(&format!("peer/{id}"), p),
            None => self.store.del(&format!("peer/{id}")),
        }
    }

    fn save_group(&self, st: &State, id: &Uid) -> Result<()> {
        match st.groups.get(id) {
            Some(g) => self.store.put(&format!("group/{id}"), g),
            None => Ok(()),
        }
    }

    fn save_prefs(&self, st: &State, chat: &Chat) -> Result<()> {
        match chat {
            Chat::Peer(p) => self.save_peer(st, p),
            Chat::Group(g) => self.save_group(st, g),
        }
    }

    fn save_message(&self, m: &Message) -> Result<()> {
        self.store.put(&format!("msg/{}", m.id), m)
    }

    // ---- views ----

    pub fn snapshot(&self) -> Snapshot {
        let st = self.state();
        let last = |c: &Chat| st.messages.get(c).and_then(|m| m.values().next_back()).cloned();
        let mut chats: Vec<ChatView> = st
            .peers
            .values()
            .map(|p| {
                let chat = Chat::Peer(p.id);
                ChatView {
                    chat,
                    title: st.name_of(&p.id),
                    name: p.name.clone(),
                    relation: Some(p.relation),
                    online: p.relation == Relation::Contact && st.links.contains_key(&p.id),
                    verified: p.verified,
                    note: p.note.clone(),
                    last_seen: p.last_seen,
                    prefs: p.prefs.clone(),
                    last: last(&chat),
                    members: vec![],
                    owner: None,
                    joined: true,
                    closed: false,
                }
            })
            .collect();
        chats.extend(st.groups.values().filter(|g| !g.hidden).map(|g| {
            let chat = Chat::Group(g.id);
            let members = g.members.iter().map(|m| Member { id: m.id, name: if m.id == self.id { m.name.clone() } else { st.name_of(&m.id) } });
            ChatView {
                chat,
                title: g.name.clone(),
                name: g.name.clone(),
                relation: None,
                online: g.members.iter().any(|m| st.links.contains_key(&m.id)),
                verified: false,
                note: String::new(),
                last_seen: None,
                prefs: g.prefs.clone(),
                last: last(&chat),
                members: members.collect(),
                owner: Some(g.owner),
                joined: g.joined,
                closed: g.closed,
            }
        }));
        chats.sort_by_key(|c| std::cmp::Reverse(c.last.as_ref().map(|m| m.seq).unwrap_or(0)));
        Snapshot {
            me: self.id,
            invite: Invite { id: self.id, pass: st.settings.pass.clone() }.to_string(),
            downloads: self.download_dir(&st),
            settings: st.settings.clone(),
            chats,
        }
    }

    pub fn messages(&self, chat: &Chat, before: Option<u64>, limit: usize) -> Vec<Message> {
        let st = self.state();
        let Some(all) = st.messages.get(chat) else { return vec![] };
        let mut out: Vec<_> = all.range(..before.unwrap_or(u64::MAX)).rev().take(limit).map(|(_, m)| m.clone()).collect();
        out.reverse();
        out
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<Message> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        let st = self.state();
        let hit = |m: &&Message| m.text.to_lowercase().contains(&q) || m.file.as_ref().is_some_and(|f| f.name.to_lowercase().contains(&q));
        let mut out: Vec<Message> = st.messages.values().flat_map(|m| m.values()).filter(hit).cloned().collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.seq));
        out.truncate(limit);
        out
    }

    pub fn safety_code(&self, peer: &PeerId) -> String {
        id::safety_code(&self.id, peer)
    }

    // ---- settings ----

    pub fn settings(&self) -> Settings {
        self.state().settings.clone()
    }

    pub fn update_settings(&self, mut new: Settings) -> Result<()> {
        new.name = clean_name(&new.name);
        ensure!(!new.name.is_empty(), "the name is empty");
        let mut st = self.state();
        new.pass = st.settings.pass.clone();
        let renamed = new.name != st.settings.name;
        st.settings = new;
        self.store.put("settings", &st.settings)?;
        if renamed {
            let name = st.settings.name.clone();
            for p in st.peers.values().filter(|p| p.relation == Relation::Contact).map(|p| p.id).collect::<Vec<_>>() {
                self.queue(&mut st, p, Op::Rename { name: name.clone() })?;
            }
        }
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    /// Old invites stop working. Existing contacts are not affected.
    pub fn renew_invite(&self) -> Result<String> {
        let mut st = self.state();
        st.settings.pass = Invite::new_pass();
        self.store.put("settings", &st.settings)?;
        self.emit(Event::Chats);
        Ok(Invite { id: self.id, pass: st.settings.pass.clone() }.to_string())
    }

    pub fn change_password(&self, old: &str, new: &str) -> Result<()> {
        self.store.change_password(old, new)
    }

    pub fn backup(&self, to: &Path) -> Result<()> {
        self.store.backup(to)
    }

    pub fn wipe(&self) -> Result<()> {
        self.close();
        self.store.wipe()
    }

    fn download_dir(&self, st: &State) -> PathBuf {
        st.settings.downloads.clone().unwrap_or_else(|| self.default_downloads.clone())
    }

    // ---- contacts ----

    pub fn add_contact(&self, invite: &str, alias: &str, note: &str) -> Result<PeerId> {
        let invite: Invite = invite.parse()?;
        self.request(invite.id, invite.pass, alias, note)?;
        Ok(invite.id)
    }

    /// Members of a common group may ask without an invite.
    pub fn add_member(&self, peer: PeerId, note: &str) -> Result<()> {
        ensure!(self.state().shares_group(&peer), "you have no common group");
        self.request(peer, String::new(), "", note)
    }

    fn request(&self, id: PeerId, pass: String, alias: &str, note: &str) -> Result<()> {
        ensure!(id != self.id, "this is your own invite");
        let mut st = self.state();
        match st.relation(&id) {
            Some(Relation::Contact) => bail!("this contact is already in the list"),
            Some(Relation::Incoming) => {
                drop(st);
                return self.accept_contact(&id);
            }
            _ => {}
        }
        let old = st.peers.remove(&id);
        st.peers.insert(
            id,
            Peer {
                id,
                name: old.map(|p| p.name).unwrap_or_default(),
                alias: clean_name(alias),
                relation: Relation::Outgoing,
                pass,
                note: clip(note.trim(), MAX_NOTE),
                verified: false,
                last_seen: None,
                prefs: Prefs::default(),
            },
        );
        self.save_peer(&st, &id)?;
        self.redial(&mut st, &id);
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn accept_contact(&self, id: &PeerId) -> Result<()> {
        let mut st = self.state();
        let p = st.peers.get_mut(id).filter(|p| p.relation == Relation::Incoming).context("there is no such request")?;
        p.relation = Relation::Contact;
        p.note.clear();
        p.prefs.unread = 0;
        self.save_peer(&st, id)?;
        self.redial(&mut st, id);
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn remove_contact(&self, id: &PeerId, block: bool) -> Result<()> {
        let mut st = self.state();
        self.clear(&mut st, &Chat::Peer(*id))?;
        for (_, q) in st.outbox.remove(id).unwrap_or_default() {
            self.store.del(&out_key(&q))?;
        }
        match st.peers.get_mut(id) {
            Some(p) if block => {
                p.relation = Relation::Blocked;
                p.prefs = Prefs::default();
            }
            _ => drop(st.peers.remove(id)),
        }
        self.save_peer(&st, id)?;
        self.redial(&mut st, id);
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn set_alias(&self, id: &PeerId, alias: &str) -> Result<()> {
        self.edit_peer(id, |p| p.alias = clean_name(alias))
    }

    pub fn set_verified(&self, id: &PeerId, verified: bool) -> Result<()> {
        self.edit_peer(id, |p| p.verified = verified)
    }

    fn edit_peer(&self, id: &PeerId, f: impl FnOnce(&mut Peer)) -> Result<()> {
        let mut st = self.state();
        f(st.peers.get_mut(id).context("no such contact")?);
        self.save_peer(&st, id)?;
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn set_muted(&self, chat: &Chat, muted: bool) -> Result<()> {
        self.edit_prefs(chat, |p| p.muted = muted)
    }

    pub fn set_ttl(&self, chat: &Chat, ttl: u32) -> Result<()> {
        self.edit_prefs(chat, |p| p.ttl = ttl.min(MAX_TTL))
    }

    pub fn mark_unread(&self, chat: &Chat) -> Result<()> {
        self.edit_prefs(chat, |p| p.unread = p.unread.max(1))
    }

    fn edit_prefs(&self, chat: &Chat, f: impl FnOnce(&mut Prefs)) -> Result<()> {
        let mut st = self.state();
        f(st.prefs_mut(chat).context("no such chat")?);
        self.save_prefs(&st, chat)?;
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    // ---- groups ----

    pub fn create_group(&self, name: &str, members: &[PeerId]) -> Result<Uid> {
        let name = clean_name(name);
        ensure!(!name.is_empty(), "the name is empty");
        let mut st = self.state();
        let mut list = vec![Member { id: self.id, name: st.settings.name.clone() }];
        for m in members {
            ensure!(st.is_contact(m), "only contacts can be invited");
            if !proto::has_member(&list, m) {
                list.push(Member { id: *m, name: st.peers[m].name.clone() });
            }
        }
        ensure!(list.len() <= MAX_MEMBERS, "the group is full");
        let g = Group { id: Uid::new(), name, owner: self.id, members: list, rev: 0, joined: true, closed: false, hidden: false, prefs: Prefs::default() };
        let id = g.id;
        st.groups.insert(id, g);
        self.publish_group(&mut st, &id, &[])?;
        drop(st);
        self.emit(Event::Chats);
        Ok(id)
    }

    pub fn edit_group(&self, id: &Uid, name: &str, members: &[PeerId]) -> Result<()> {
        let mut st = self.state();
        let old = st.groups.get(id).filter(|g| g.owner == self.id && !g.closed).context("only the owner can edit the group")?.clone();
        let mut list = vec![];
        for m in std::iter::once(&self.id).chain(members) {
            if proto::has_member(&list, m) {
                continue;
            }
            match old.members.iter().find(|o| o.id == *m) {
                Some(o) => list.push(o.clone()),
                None => {
                    ensure!(st.is_contact(m), "only contacts can be invited");
                    list.push(Member { id: *m, name: st.peers[m].name.clone() });
                }
            }
        }
        ensure!(list.len() <= MAX_MEMBERS, "the group is full");
        let name = clean_name(name);
        ensure!(!name.is_empty(), "the name is empty");
        let gone: Vec<PeerId> = old.members.iter().map(|m| m.id).filter(|m| !proto::has_member(&list, m)).collect();
        let g = st.groups.get_mut(id).context("no such group")?;
        g.name = name;
        g.members = list;
        self.publish_group(&mut st, id, &gone)?;
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    fn publish_group(&self, st: &mut State, id: &Uid, gone: &[PeerId]) -> Result<()> {
        let g = st.groups.get_mut(id).context("no such group")?;
        g.rev += 1;
        let g = g.clone();
        self.save_group(st, id)?;
        for p in gone {
            self.drop_group_queue(st, p, id)?;
        }
        for p in g.members.iter().map(|m| m.id).chain(gone.iter().copied()).filter(|p| *p != self.id) {
            self.queue(st, p, Op::Group { id: g.id, name: g.name.clone(), members: g.members.clone(), rev: g.rev, closed: g.closed })?;
        }
        self.wake.notify_one();
        Ok(())
    }

    fn drop_group_queue(&self, st: &mut State, peer: &PeerId, group: &Uid) -> Result<()> {
        if let Some(out) = st.outbox.get_mut(peer) {
            for (_, q) in out.extract_if(.., |_, q| matches!(q.op, Op::Message { group: Some(g), .. } if g == *group)) {
                self.store.del(&out_key(&q))?;
            }
        }
        Ok(())
    }

    pub fn join_group(&self, id: &Uid) -> Result<()> {
        let mut st = self.state();
        let g = st.groups.get_mut(id).filter(|g| !g.closed).context("no such group")?;
        g.joined = true;
        self.save_group(&st, id)?;
        drop(st);
        self.wake.notify_one();
        self.emit(Event::Chats);
        Ok(())
    }

    /// The owner closes the group for everyone. The history goes away on this device.
    pub fn leave_group(&self, id: &Uid) -> Result<()> {
        let mut st = self.state();
        let g = st.groups.get_mut(id).context("no such group")?;
        let was_closed = std::mem::replace(&mut g.closed, true);
        g.hidden = true;
        let owner = g.owner;
        let members: Vec<PeerId> = g.members.iter().map(|m| m.id).collect();
        for m in &members {
            self.drop_group_queue(&mut st, m, id)?;
        }
        if owner == self.id && !was_closed {
            self.publish_group(&mut st, id, &[])?;
        } else {
            self.save_group(&st, id)?;
            if !was_closed {
                self.queue(&mut st, owner, Op::Leave { group: *id })?;
            }
        }
        self.clear(&mut st, &Chat::Group(*id))?;
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    // ---- messages ----

    fn recipients(&self, st: &State, chat: &Chat) -> Result<Vec<PeerId>> {
        match chat {
            Chat::Peer(p) => {
                ensure!(st.is_contact(p), "the contact has not accepted the request yet");
                Ok(vec![*p])
            }
            Chat::Group(g) => {
                let g = st.groups.get(g).context("no such group")?;
                ensure!(g.active(), "the group is not available");
                Ok(g.members.iter().map(|m| m.id).filter(|m| *m != self.id).collect())
            }
        }
    }

    pub fn send_text(&self, chat: &Chat, text: &str, reply: Option<Uid>) -> Result<Message> {
        let text = text.trim_end();
        ensure!(!text.trim().is_empty(), "the message is empty");
        self.send(chat, text, reply, None)
    }

    pub async fn send_file(&self, chat: &Chat, path: &Path, text: &str, reply: Option<Uid>) -> Result<Message> {
        self.recipients(&self.state(), chat)?;
        let (p, strip) = (path.to_path_buf(), self.settings().strip_metadata);
        let ready = tokio::task::spawn_blocking(move || files::prepare(&p, strip)).await??;
        let file = FileInfo {
            id: Uid::new(),
            name: ready.name,
            size: ready.size,
            hash: ready.hash,
            state: FileState::Offered,
            path: Some(path.into()),
            stripped: ready.stripped,
            got: 0,
        };
        self.send(chat, text.trim_end(), reply, Some(file))
    }

    fn send(&self, chat: &Chat, text: &str, reply: Option<Uid>, file: Option<FileInfo>) -> Result<Message> {
        ensure!(text.len() <= MAX_TEXT, "the message is too long");
        let mut st = self.state();
        let to = self.recipients(&st, chat)?;
        let ttl = st.prefs_mut(chat).map(|p| p.ttl).unwrap_or(0);
        let now = now_ms();
        let m = Message {
            id: Uid::new(),
            chat: *chat,
            from: None,
            seq: st.next_seq(),
            sent: now,
            received: None,
            text: text.into(),
            reply: reply.filter(|r| st.message(r).is_some_and(|m| m.chat == *chat)),
            file,
            edited: false,
            deleted: false,
            expires: expiry(now, ttl),
            reactions: BTreeMap::new(),
            receipts: to.iter().map(|p| (*p, Receipt::default())).collect(),
        };
        self.save_message(&m)?;
        st.insert(m.clone());
        let op = Op::Message {
            group: match chat {
                Chat::Group(g) => Some(*g),
                Chat::Peer(_) => None,
            },
            id: m.id,
            sent: now,
            text: m.text.clone(),
            reply: m.reply,
            file: m.file.as_ref().map(|f| FileMeta { id: f.id, name: f.name.clone(), size: f.size, hash: f.hash }),
            ttl,
        };
        for p in to {
            self.queue(&mut st, p, op.clone())?;
        }
        drop(st);
        self.emit_message(&m);
        self.emit(Event::Chats);
        Ok(m)
    }

    pub fn edit_message(&self, id: &Uid, text: &str) -> Result<()> {
        let text = text.trim_end();
        ensure!(!text.trim().is_empty(), "the message is empty");
        ensure!(text.len() <= MAX_TEXT, "the message is too long");
        let mut st = self.state();
        let m = st.message_mut(id).filter(|m| m.from.is_none() && !m.deleted).context("this message cannot be edited")?;
        m.text = text.into();
        m.edited = true;
        let m = m.clone();
        self.save_message(&m)?;
        for p in self.recipients(&st, &m.chat)? {
            self.queue(&mut st, p, Op::Edit { id: *id, text: text.into() })?;
        }
        drop(st);
        self.emit_message(&m);
        Ok(())
    }

    /// Deletes our message everywhere. What was not sent yet will never leave this device.
    pub fn delete_message(&self, id: &Uid) -> Result<()> {
        let mut st = self.state();
        let m = st.message(id).filter(|m| m.from.is_none()).context("only your own message can be deleted for everyone")?.clone();
        for p in m.receipts.keys() {
            if let Some(out) = st.outbox.get_mut(p) {
                for (_, q) in out.extract_if(.., |_, q| q.op.message_id() == Some(*id)) {
                    self.store.del(&out_key(&q))?;
                }
            }
            if let Some(f) = &m.file {
                st.serving.remove(&(*p, f.id));
                if let Some(l) = st.links.get(p) {
                    l.send(Packet::FileStop { file: f.id });
                }
            }
            if st.can_talk(&m.chat, p) {
                self.queue(&mut st, *p, Op::Delete { id: *id })?;
            }
        }
        self.tombstone(&mut st, id)
    }

    pub fn forget_message(&self, id: &Uid) -> Result<()> {
        let mut st = self.state();
        self.erase(&mut st, id)?;
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn clear_chat(&self, chat: &Chat) -> Result<()> {
        self.clear(&mut self.state(), chat)?;
        self.emit(Event::Chats);
        Ok(())
    }

    fn clear(&self, st: &mut State, chat: &Chat) -> Result<()> {
        let ids: Vec<Uid> = st.messages.get(chat).map(|m| m.values().map(|m| m.id).collect()).unwrap_or_default();
        for id in ids {
            self.erase(st, &id)?;
        }
        if let Some(p) = st.prefs_mut(chat) {
            p.unread = 0;
            self.save_prefs(st, chat)?;
        }
        Ok(())
    }

    fn erase(&self, st: &mut State, id: &Uid) -> Result<()> {
        let Some((chat, seq)) = st.index.remove(id) else { return Ok(()) };
        let m = st.messages.get_mut(&chat).and_then(|m| m.remove(&seq));
        if let Some(m) = m
            && let Some(f) = &m.file
        {
            st.files.remove(&f.id);
            st.downloads.remove(&f.id);
            drop_part(m.from, f);
        }
        self.store.del(&format!("msg/{id}"))?;
        self.emit(Event::Removed { chat, id: *id });
        Ok(())
    }

    fn tombstone(&self, st: &mut State, id: &Uid) -> Result<()> {
        let Some(m) = st.message_mut(id) else { return Ok(()) };
        m.text.clear();
        m.deleted = true;
        m.reactions.clear();
        m.reply = None;
        let file = m.file.take();
        let m = m.clone();
        if let Some(f) = file {
            st.files.remove(&f.id);
            st.downloads.remove(&f.id);
            drop_part(m.from, &f);
        }
        self.save_message(&m)?;
        self.emit_message(&m);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn react(&self, id: &Uid, emoji: &str) -> Result<()> {
        let mut st = self.state();
        let me = self.id;
        let m = st.message_mut(id).filter(|m| !m.deleted).context("no such message")?;
        set_reaction(m, me, emoji);
        let m = m.clone();
        self.save_message(&m)?;
        for p in self.recipients(&st, &m.chat)? {
            self.queue(&mut st, p, Op::React { id: *id, emoji: clip(emoji, 8) })?;
        }
        drop(st);
        self.emit_message(&m);
        Ok(())
    }

    pub fn mark_read(&self, chat: &Chat) -> Result<()> {
        let mut st = self.state();
        let Some(prefs) = st.prefs_mut(chat) else { return Ok(()) };
        let from = prefs.read_seq;
        let mut ids: BTreeMap<PeerId, Vec<Uid>> = BTreeMap::new();
        let mut last = from;
        if let Some(all) = st.messages.get(chat) {
            for (seq, m) in all.range(from + 1..) {
                last = *seq;
                if let Some(p) = m.from {
                    ids.entry(p).or_default().push(m.id);
                }
            }
        }
        let prefs = st.prefs_mut(chat).context("no such chat")?;
        if last == from && prefs.unread == 0 {
            return Ok(());
        }
        prefs.unread = 0;
        prefs.read_seq = last;
        self.save_prefs(&st, chat)?;
        if st.settings.send_read {
            for (p, ids) in ids {
                if st.can_talk(chat, &p) {
                    for part in ids.chunks(500) {
                        self.queue(&mut st, p, Op::Read { ids: part.to_vec() })?;
                    }
                }
            }
        }
        drop(st);
        self.emit(Event::Chats);
        Ok(())
    }

    pub fn typing(&self, chat: &Chat) {
        let st = self.state();
        if !st.settings.send_typing {
            return;
        }
        let group = match chat {
            Chat::Group(g) => Some(*g),
            Chat::Peer(_) => None,
        };
        for p in self.recipients(&st, chat).unwrap_or_default() {
            if let Some(l) = st.links.get(&p) {
                l.send(Packet::Typing { group });
            }
        }
    }

    // ---- files ----

    pub fn accept_file(&self, id: &Uid) -> Result<()> {
        self.start_download(&mut self.state(), id)
    }

    fn start_download(&self, st: &mut State, id: &Uid) -> Result<()> {
        let dir = self.download_dir(st);
        let m = st.message_mut(id).context("no such message")?;
        let from = m.from.context("this is your own file")?;
        let f = m.file.as_mut().context("the message has no file")?;
        ensure!(!matches!(f.state, FileState::Done | FileState::Active), "the file is already accepted");
        std::fs::create_dir_all(&dir)?;
        let path = files::free_path(&dir, &f.name);
        let file = OpenOptions::new().write(true).create_new(true).open(files::part_path(&path))?;
        f.path = Some(path);
        f.state = FileState::Active;
        f.got = 0;
        let fid = f.id;
        let m = m.clone();
        self.save_message(&m)?;
        st.downloads.insert(fid, Download { file, got: 0, shown: Instant::now() });
        if let Some(l) = st.links.get(&from) {
            l.send(Packet::FileGet { file: fid, offset: 0 });
        }
        self.emit_message(&m);
        Ok(())
    }

    pub fn cancel_file(&self, id: &Uid) -> Result<()> {
        let mut st = self.state();
        let fid = st.message(id).and_then(|m| m.file.as_ref()).context("the message has no file")?.id;
        st.downloads.remove(&fid);
        let m = st.message_mut(id).context("no such message")?;
        let from = m.from;
        let f = m.file.as_mut().context("the message has no file")?;
        if f.state == FileState::Done && from.is_some() {
            return Ok(());
        }
        drop_part(from, f);
        f.state = FileState::Cancelled;
        let m = m.clone();
        self.save_message(&m)?;
        let peers: Vec<PeerId> = m.from.into_iter().chain(m.receipts.keys().copied()).collect();
        for p in peers {
            st.serving.remove(&(p, fid));
            if let Some(l) = st.links.get(&p) {
                l.send(Packet::FileStop { file: fid });
            }
        }
        self.emit_message(&m);
        Ok(())
    }

    pub fn file_path(&self, id: &Uid) -> Result<PathBuf> {
        let st = self.state();
        let m = st.message(id).context("no such message")?;
        let f = m.file.as_ref().context("the message has no file")?;
        ensure!(m.from.is_none() || f.state == FileState::Done, "the file is not here yet");
        f.path.clone().context("the file is not here yet")
    }

    /// Bytes of a small picture for the chat view.
    pub fn preview(&self, id: &Uid) -> Result<Vec<u8>> {
        let path = self.file_path(id)?;
        ensure!(files::is_image(&path.to_string_lossy()), "this is not a picture");
        ensure!(std::fs::metadata(&path)?.len() <= PREVIEW, "the picture is too large");
        Ok(std::fs::read(path)?)
    }

    fn resume_downloads(&self, st: &mut State, peer: &PeerId) {
        let waiting: Vec<(Uid, PathBuf)> = st
            .files
            .values()
            .filter_map(|id| st.message(id))
            .filter(|m| m.from == Some(*peer))
            .filter_map(|m| m.file.as_ref())
            .filter(|f| f.state == FileState::Active)
            .filter_map(|f| Some((f.id, f.path.clone()?)))
            .collect();
        for (fid, path) in waiting {
            let part = files::part_path(&path);
            let Ok(file) = OpenOptions::new().append(true).create(true).open(&part) else { continue };
            let got = file.metadata().map(|m| m.len()).unwrap_or(0);
            st.downloads.insert(fid, Download { file, got, shown: Instant::now() });
            if let Some(l) = st.links.get(peer) {
                l.send(Packet::FileGet { file: fid, offset: got });
            }
        }
    }

    fn on_chunk(self: &Arc<Self>, peer: &PeerId, fid: Uid, offset: u64, data: &[u8]) -> Result<()> {
        let mut st = self.state();
        let Some(m) = st.by_file(&fid).filter(|m| m.from == Some(*peer)) else { return Ok(()) };
        let (mid, chat) = (m.id, m.chat);
        let info = m.file.clone().context("no file")?;
        let Some(mut d) = st.downloads.remove(&fid) else { return Ok(()) };
        drop(st);
        ensure!(offset == d.got && d.got + data.len() as u64 <= info.size, "file data is out of order");
        if let Err(e) = d.file.write_all(data) {
            tracing::warn!("cannot write a file: {e}");
            drop(d);
            return self.finish_download(&mid, false);
        }
        d.got += data.len() as u64;
        let got = d.got;
        let show = d.shown.elapsed() > Duration::from_millis(200);
        if show {
            d.shown = Instant::now();
        }
        let mut st = self.state();
        if let Some(l) = st.links.get(peer) {
            l.send(Packet::FileAck { file: fid, offset: got });
        }
        if got < info.size {
            if st.files.contains_key(&fid) {
                st.downloads.insert(fid, d);
            }
            drop(st);
            if show {
                self.emit(Event::File { chat, id: mid, got, size: info.size });
            }
            return Ok(());
        }
        drop(st);
        let _ = d.file.sync_all();
        drop(d);
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            let Some(path) = info.path else { return };
            let part = files::part_path(&path);
            let ok = files::hash_file(&part).is_ok_and(|(_, h)| h == info.hash) && std::fs::rename(&part, &path).is_ok();
            if ok {
                files::mark_downloaded(&path);
            }
            let _ = me.finish_download(&mid, ok);
        });
        Ok(())
    }

    fn finish_download(&self, id: &Uid, ok: bool) -> Result<()> {
        let mut st = self.state();
        let Some(m) = st.message_mut(id) else { return Ok(()) };
        let from = m.from;
        let Some(f) = m.file.as_mut() else { return Ok(()) };
        if ok {
            f.got = f.size;
        } else {
            drop_part(from, f);
        }
        f.state = if ok { FileState::Done } else { FileState::Failed };
        let m = m.clone();
        self.save_message(&m)?;
        drop(st);
        self.emit_message(&m);
        Ok(())
    }

    async fn serve(self: Arc<Self>, peer: PeerId, fid: Uid, offset: u64) -> Result<()> {
        let (mid, info, bulk, mut acked) = {
            let mut st = self.state();
            let m = st.by_file(&fid).filter(|m| m.from.is_none() && !m.deleted && m.receipts.contains_key(&peer)).context("no such file")?;
            ensure!(st.can_talk(&m.chat, &peer), "not allowed");
            let (mid, info) = (m.id, m.file.clone().context("no file")?);
            let link = st.links.get(&peer).context("offline")?;
            if info.state == FileState::Cancelled {
                link.send(Packet::FileStop { file: fid });
                return Ok(());
            }
            let bulk = link.bulk.clone();
            let (tx, rx) = watch::channel(offset);
            st.serving.insert((peer, fid), tx);
            (mid, info, bulk, rx)
        };
        let path = info.path.clone().context("no path")?;
        let stripped = info.stripped;
        let mut source = match tokio::task::spawn_blocking(move || Source::open(&path, stripped)).await? {
            Ok(s) => s,
            Err(e) => {
                let mut st = self.state();
                st.serving.remove(&(peer, fid));
                if let Some(l) = st.links.get(&peer) {
                    l.send(Packet::FileStop { file: fid });
                }
                return Err(e);
            }
        };
        self.set_sent_state(&mid, FileState::Active)?;
        if offset >= info.size {
            // Nothing is left to send, but the receiver still waits for a reason to verify the file.
            bulk.send(Packet::FileChunk { file: fid, offset, data: vec![] }).await.map_err(|_| anyhow!("offline"))?;
        }
        let (mut at, mut shown) = (offset, Instant::now());
        while at < info.size {
            acked.wait_for(|a| at.saturating_sub(*a) < WINDOW).await?;
            let (back, data) = tokio::task::spawn_blocking(move || {
                let d = source.read_at(at, CHUNK);
                (source, d)
            })
            .await?;
            source = back;
            let data = data?;
            ensure!(!data.is_empty(), "the file became shorter");
            let next = at + data.len() as u64;
            bulk.send(Packet::FileChunk { file: fid, offset: at, data }).await.map_err(|_| anyhow!("offline"))?;
            at = next;
            if shown.elapsed() > Duration::from_millis(200) {
                shown = Instant::now();
                let chat = self.state().message(&mid).map(|m| m.chat);
                if let Some(chat) = chat {
                    self.emit(Event::File { chat, id: mid, got: *acked.borrow(), size: info.size });
                }
            }
        }
        acked.wait_for(|a| *a >= info.size).await?;
        self.state().serving.remove(&(peer, fid));
        self.set_sent_state(&mid, FileState::Done)
    }

    fn set_sent_state(&self, id: &Uid, state: FileState) -> Result<()> {
        let mut st = self.state();
        let Some(m) = st.message_mut(id) else { return Ok(()) };
        let Some(f) = m.file.as_mut().filter(|f| f.state != FileState::Done && f.state != FileState::Cancelled) else { return Ok(()) };
        f.state = state;
        let m = m.clone();
        self.save_message(&m)?;
        drop(st);
        self.emit_message(&m);
        Ok(())
    }

    // ---- delivery ----

    fn queue(&self, st: &mut State, peer: PeerId, op: Op) -> Result<()> {
        let q = Queued { seq: st.next_seq(), peer, id: Uid::new(), op };
        self.store.put(&out_key(&q), &q)?;
        if let Some(l) = st.links.get(&peer) {
            l.send(Packet::Op { id: q.id, op: q.op.clone() });
        } else {
            let d = st.dials.entry(peer).or_default();
            if d.failures > 2 {
                d.failures = 2;
                d.next = None;
            }
            self.wake.notify_one();
        }
        st.outbox.entry(peer).or_default().insert(q.seq, q);
        Ok(())
    }

    fn on_ack(&self, peer: &PeerId, id: &Uid) -> Result<()> {
        let mut st = self.state();
        let Some(out) = st.outbox.get_mut(peer) else { return Ok(()) };
        let Some(seq) = out.iter().find(|(_, q)| q.id == *id).map(|(s, _)| *s) else { return Ok(()) };
        let Some(q) = out.remove(&seq) else { return Ok(()) };
        self.store.del(&out_key(&q))?;
        if let Op::Message { id, .. } = q.op
            && let Some(m) = st.message_mut(&id)
        {
            m.receipts.entry(*peer).or_default().delivered.get_or_insert(now_ms());
            let m = m.clone();
            self.save_message(&m)?;
            drop(st);
            self.emit_message(&m);
        }
        Ok(())
    }

    /// Returns false when the operation cannot be placed yet and has to come again later.
    fn on_op(&self, peer: &PeerId, op: Op) -> Result<bool> {
        let mut st = self.state();
        match op {
            Op::Message { group, id, sent, text, reply, file, ttl } => {
                let chat = group.map(Chat::Group).unwrap_or(Chat::Peer(*peer));
                if !st.can_talk(&chat, peer) {
                    if let Chat::Group(g) = chat
                        && st.groups.get(&g).is_some_and(|g| g.closed)
                    {
                        return Ok(true);
                    }
                    st.starved.insert(*peer);
                    return Ok(false);
                }
                let now = now_ms();
                let late = ttl > 0 && sent.saturating_add(ttl as i64 * 1000) < now;
                if st.index.contains_key(&id) || late || text.len() > MAX_TEXT {
                    return Ok(true);
                }
                let file = file.filter(|f| !st.files.contains_key(&f.id)).map(|f| FileInfo {
                    id: f.id,
                    name: files::safe_name(&f.name),
                    size: f.size,
                    hash: f.hash,
                    state: FileState::Offered,
                    path: None,
                    stripped: false,
                    got: 0,
                });
                if text.trim().is_empty() && file.is_none() {
                    return Ok(true);
                }
                let m = Message {
                    id,
                    chat,
                    from: Some(*peer),
                    seq: st.next_seq(),
                    sent: sent.min(now),
                    received: Some(now),
                    text,
                    reply: reply.filter(|r| st.message(r).is_some_and(|m| m.chat == chat)),
                    file,
                    edited: false,
                    deleted: false,
                    expires: expiry(now, ttl.min(MAX_TTL)),
                    reactions: BTreeMap::new(),
                    receipts: BTreeMap::new(),
                };
                self.save_message(&m)?;
                st.insert(m.clone());
                let prefs = st.prefs_mut(&chat).context("no such chat")?;
                prefs.unread = prefs.unread.saturating_add(1);
                let muted = prefs.muted;
                self.save_prefs(&st, &chat)?;
                self.emit_message(&m);
                if !muted {
                    let who = st.name_of(peer);
                    let title = match chat {
                        Chat::Group(g) => format!("{} · {who}", st.groups[&g].name),
                        Chat::Peer(_) => who,
                    };
                    let body = m.file.as_ref().map(|f| f.name.clone()).filter(|_| m.text.is_empty()).unwrap_or(clip(&m.text, 120));
                    self.emit(Event::Notify { chat, title, text: if st.settings.notify_text { body } else { String::new() } });
                }
                let picture = m.file.as_ref().is_some_and(|f| files::is_image(&f.name) && f.size <= AUTO_IMAGE);
                if picture && st.settings.auto_images && st.is_contact(peer) {
                    self.start_download(&mut st, &id)?;
                }
            }
            Op::Edit { id, text } => {
                if text.len() <= MAX_TEXT
                    && let Some(m) = st.message_mut(&id).filter(|m| m.from == Some(*peer) && !m.deleted)
                {
                    m.text = text;
                    m.edited = true;
                    self.save_message(m)?;
                    self.emit_message(m);
                }
            }
            Op::Delete { id } => {
                if st.message(&id).is_some_and(|m| m.from == Some(*peer)) {
                    self.tombstone(&mut st, &id)?;
                }
                return Ok(true);
            }
            Op::React { id, emoji } => {
                if let Some(chat) = st.message(&id).filter(|m| !m.deleted).map(|m| m.chat)
                    && st.can_talk(&chat, peer)
                    && let Some(m) = st.message_mut(&id)
                {
                    set_reaction(m, *peer, &emoji);
                    self.save_message(m)?;
                    self.emit_message(m);
                }
                return Ok(true);
            }
            Op::Read { ids } => {
                for id in ids.iter().take(500) {
                    if let Some(m) = st.message_mut(id).filter(|m| m.from.is_none())
                        && let Some(r) = m.receipts.get_mut(peer).filter(|r| r.read.is_none())
                    {
                        let now = now_ms();
                        r.read = Some(now);
                        r.delivered.get_or_insert(now);
                        self.save_message(m)?;
                        self.emit_message(m);
                    }
                }
                return Ok(true);
            }
            Op::Rename { name } => {
                if let Some(p) = st.peers.get_mut(peer) {
                    p.name = clean_name(&name);
                    self.save_peer(&st, peer)?;
                }
            }
            Op::Group { id, name, members, rev, closed } => {
                let mut list: Vec<Member> = vec![];
                for m in members.iter().take(MAX_MEMBERS) {
                    if !proto::has_member(&list, &m.id) {
                        list.push(Member { id: m.id, name: clean_name(&m.name) });
                    }
                }
                let inside = proto::has_member(&list, &self.id);
                match st.groups.get_mut(&id) {
                    Some(g) => {
                        if g.owner != *peer || rev <= g.rev {
                            return Ok(true);
                        }
                        g.rev = rev;
                        g.name = clean_name(&name);
                        let gone: Vec<PeerId> = g.members.iter().map(|m| m.id).filter(|m| !proto::has_member(&list, m)).collect();
                        if inside {
                            g.members = list;
                            // Left on this side for good; removed by the owner may come back.
                            if !g.hidden {
                                g.closed = closed;
                            }
                        } else {
                            g.closed = true;
                        }
                        for p in gone {
                            self.drop_group_queue(&mut st, &p, &id)?;
                        }
                    }
                    None => {
                        if !st.is_contact(peer) {
                            return Ok(false);
                        }
                        if !inside || closed || !proto::has_member(&list, peer) {
                            return Ok(true);
                        }
                        let g = Group { id, name: clean_name(&name), owner: *peer, members: list, rev, joined: false, closed: false, hidden: false, prefs: Prefs { unread: 1, ..Default::default() } };
                        self.emit(Event::Notify { chat: Chat::Group(id), title: g.name.clone(), text: String::new() });
                        st.groups.insert(id, g);
                    }
                }
                self.save_group(&st, &id)?;
                for p in std::mem::take(&mut st.starved) {
                    if let Some(l) = st.links.get(&p) {
                        l.kill.notify_one();
                    }
                }
                self.wake.notify_one();
            }
            Op::Leave { group } => {
                if let Some(g) = st.groups.get_mut(&group).filter(|g| g.owner == self.id && !g.closed && g.has(peer)) {
                    g.members.retain(|m| m.id != *peer);
                    self.drop_group_queue(&mut st, peer, &group)?;
                    self.publish_group(&mut st, &group, &[])?;
                }
            }
        }
        drop(st);
        self.emit(Event::Chats);
        Ok(true)
    }

    // ---- connections ----

    pub fn attach(self: &Arc<Self>, net: Arc<dyn Transport>) {
        tokio::spawn(self.clone().accept_loop(net.clone()));
        tokio::spawn(self.clone().dial_loop(net));
        tokio::spawn(self.clone().sweep_loop());
    }

    pub fn close(&self) {
        self.closed.send_replace(true);
        for l in self.state().links.values() {
            l.kill.notify_one();
        }
        self.set_net(NetState::Off);
    }

    async fn until_closed(&self) {
        let _ = self.closed.subscribe().wait_for(|c| *c).await;
    }

    /// Network waits end at once when the profile is closed, otherwise they would keep the keys in memory.
    async fn while_open<T>(&self, limit: Duration, what: &'static str, f: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            _ = self.until_closed() => bail!("the profile is closed"),
            r = timeout(limit, f) => r.context(what)?,
        }
    }

    async fn accept_loop(self: Arc<Self>, net: Arc<dyn Transport>) {
        let slots = Arc::new(Semaphore::new(64));
        loop {
            let stream = tokio::select! {
                _ = self.until_closed() => return,
                s = net.accept() => s,
            };
            let Some(stream) = stream else { return };
            let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
            let me = self.clone();
            tokio::spawn(async move {
                let (r, w) = split(stream);
                match me.while_open(HANDSHAKE, "timed out", crypto::respond(&me.me, r, w)).await {
                    Ok(s) => {
                        let peer = s.peer;
                        if let Err(e) = me.clone().run(s, false, Some(slot)).await {
                            tracing::debug!(?peer, "incoming link ended: {e:#}");
                        }
                    }
                    Err(e) => tracing::debug!("incoming handshake failed: {e:#}"),
                }
            });
        }
    }

    async fn dial_loop(self: Arc<Self>, net: Arc<dyn Transport>) {
        let slots = Arc::new(Semaphore::new(8));
        loop {
            if matches!(self.net(), NetState::Online | NetState::Publishing) {
                for peer in self.due() {
                    let Ok(slot) = slots.clone().try_acquire_owned() else { break };
                    self.state().dials.entry(peer).or_default().busy = true;
                    let (me, net) = (self.clone(), net.clone());
                    tokio::spawn(async move {
                        let r = me.clone().dial(net, peer, slot).await;
                        if let Err(e) = &r {
                            tracing::debug!(?peer, "outgoing link ended: {e:#}");
                        }
                        let mut st = me.state();
                        let d = st.dials.entry(peer).or_default();
                        d.busy = false;
                        d.failures = if r.is_ok() { 0 } else { d.failures.saturating_add(1) };
                        d.next = Some(Instant::now() + backoff(d.failures));
                    });
                }
            }
            tokio::select! {
                _ = self.until_closed() => return,
                _ = self.wake.notified() => sleep(Duration::from_millis(20)).await,
                _ = sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    fn due(&self) -> Vec<PeerId> {
        let st = self.state();
        let now = Instant::now();
        let mut want: HashSet<PeerId> =
            st.peers.values().filter(|p| matches!(p.relation, Relation::Contact | Relation::Outgoing)).map(|p| p.id).collect();
        want.extend(st.groups.values().filter(|g| g.active()).flat_map(|g| &g.members).map(|m| m.id));
        // Someone may still have to learn that we left or closed the group.
        want.extend(st.outbox.iter().filter(|(_, q)| !q.is_empty()).map(|(p, _)| *p));
        want.into_iter()
            .filter(|p| *p != self.id && st.relation(p) != Some(Relation::Blocked) && !st.links.contains_key(p))
            .filter(|p| st.dials.get(p).is_none_or(|d| !d.busy && d.next.is_none_or(|t| t <= now)))
            .collect()
    }

    fn redial(&self, st: &mut State, peer: &PeerId) {
        if let Some(l) = st.links.get(peer) {
            l.kill.notify_one();
        }
        let d = st.dials.entry(*peer).or_default();
        d.failures = 0;
        d.next = None;
        self.wake.notify_one();
    }

    async fn dial(self: Arc<Self>, net: Arc<dyn Transport>, peer: PeerId, slot: tokio::sync::OwnedSemaphorePermit) -> Result<()> {
        let stream: BoxStream = self.while_open(DIAL, "timed out", net.dial(&peer)).await?;
        let (r, w) = split(stream);
        let s = self.while_open(HANDSHAKE, "handshake timed out", crypto::initiate(&self.me, peer, r, w)).await?;
        self.run(s, true, Some(slot)).await
    }

    fn hello(&self, peer: &PeerId) -> Hello {
        let st = self.state();
        let relation = st.relation(peer);
        let known = matches!(relation, Some(Relation::Contact | Relation::Outgoing));
        let ask = st.peers.get(peer).filter(|p| p.relation == Relation::Outgoing);
        Hello {
            known,
            name: if known || st.shares_group(peer) { st.settings.name.clone() } else { String::new() },
            pass: ask.map(|p| p.pass.clone()).unwrap_or_default(),
            note: ask.map(|p| p.note.clone()).unwrap_or_default(),
        }
    }

    fn judge(&self, peer: &PeerId, h: &Hello) -> Result<Verdict> {
        let mut st = self.state();
        let shared = st.shares_group(peer);
        let name = clean_name(&h.name);
        let fallback = if shared { Verdict::Accept } else { Verdict::Refuse };
        match st.relation(peer) {
            Some(Relation::Blocked) => return Ok(Verdict::Silent),
            Some(relation @ (Relation::Contact | Relation::Outgoing)) => {
                if !h.known {
                    return Ok(fallback);
                }
                let p = st.peers.get_mut(peer).context("no such contact")?;
                p.relation = Relation::Contact;
                p.last_seen = Some(now_ms());
                if !name.is_empty() {
                    p.name = name;
                }
                if relation == Relation::Outgoing {
                    p.note.clear();
                    p.pass.clear();
                    let title = st.name_of(peer);
                    self.emit(Event::Notify { chat: Chat::Peer(*peer), title, text: String::new() });
                }
                self.save_peer(&st, peer)?;
                return Ok(Verdict::Accept);
            }
            Some(Relation::Incoming) if !h.known => return Ok(fallback),
            None if !h.known => return Ok(if shared { Verdict::Accept } else { Verdict::Silent }),
            None if !shared && h.pass != st.settings.pass => return Ok(Verdict::Silent),
            None if st.peers.values().filter(|p| p.relation == Relation::Incoming).count() >= MAX_REQUESTS => return Ok(Verdict::Silent),
            _ => {}
        }
        let fresh = !st.peers.contains_key(peer);
        let p = st.peers.entry(*peer).or_insert_with(|| Peer {
            id: *peer,
            name: String::new(),
            alias: String::new(),
            relation: Relation::Incoming,
            pass: String::new(),
            note: String::new(),
            verified: false,
            last_seen: None,
            prefs: Prefs { unread: 1, ..Default::default() },
        });
        p.name = name;
        p.note = clip(h.note.trim(), MAX_NOTE);
        self.save_peer(&st, peer)?;
        if fresh {
            self.emit(Event::Notify { chat: Chat::Peer(*peer), title: st.name_of(peer), text: String::new() });
        }
        self.emit(Event::Chats);
        Ok(fallback)
    }

    async fn run<R, W>(self: Arc<Self>, s: crypto::Session<R, W>, outgoing: bool, slot: Option<tokio::sync::OwnedSemaphorePermit>) -> Result<()>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let crypto::Session { peer, mut reader, mut writer } = s;
        let hello = |h: Hello| proto::encode(&Packet::Hello(h));
        if outgoing {
            self.while_open(HANDSHAKE, "the peer stopped reading", writer.send(&hello(self.hello(&peer))?)).await?;
        }
        let first = self.while_open(HANDSHAKE, "no hello", reader.recv()).await?;
        let Packet::Hello(theirs) = proto::decode(&first)? else { bail!("hello expected") };
        let verdict = self.judge(&peer, &theirs)?;
        if matches!(verdict, Verdict::Silent) {
            bail!("refused silently");
        }
        if !outgoing {
            self.while_open(HANDSHAKE, "the peer stopped reading", writer.send(&hello(self.hello(&peer))?)).await?;
        }
        if matches!(verdict, Verdict::Refuse) {
            bail!("not a contact");
        }
        drop(slot);

        let (ctrl, mut ctrl_rx) = mpsc::unbounded_channel();
        let (bulk, mut bulk_rx) = mpsc::channel(4);
        let kill = Arc::new(Notify::new());
        let queued = Arc::new(AtomicUsize::new(0));
        let generation = {
            let mut st = self.state();
            let initiator = if outgoing { self.id } else { peer };
            if let Some(old) = st.links.get(&peer) {
                let crossed = old.initiator != initiator && old.since.elapsed() < SETTLED;
                if crossed && old.initiator < initiator {
                    return Ok(());
                }
                old.kill.notify_one();
            }
            let generation = st.next_seq();
            let link = Link { initiator, generation, since: Instant::now(), ctrl, queued: queued.clone(), bulk, kill: kill.clone() };
            for q in st.outbox.get(&peer).into_iter().flat_map(|o| o.values()) {
                link.send(Packet::Op { id: q.id, op: q.op.clone() });
            }
            st.links.insert(peer, link);
            self.resume_downloads(&mut st, &peer);
            generation
        };
        self.emit(Event::Chats);

        let count = queued.clone();
        let write = async move {
            loop {
                let ping = Duration::from_millis(20_000 + u64::from(u16::from_be_bytes(crate::random())) / 3);
                let packet = tokio::select! {
                    biased;
                    p = ctrl_rx.recv() => {
                        count.fetch_sub(1, Ordering::Relaxed);
                        p
                    }
                    p = bulk_rx.recv() => p,
                    _ = sleep(ping) => Some(Packet::Ping),
                };
                let Some(packet) = packet else { return Ok(()) };
                timeout(SILENCE, writer.send(&proto::encode(&packet)?)).await.context("the peer stopped reading")??;
            }
        };
        let me = self.clone();
        let read = async move {
            loop {
                let raw = timeout(SILENCE, reader.recv()).await.context("the peer went silent")??;
                ensure!(queued.load(Ordering::Relaxed) < MAX_QUEUED, "too many answers are waiting");
                match proto::decode(&raw) {
                    Ok(p) => me.on_packet(&peer, p)?,
                    Err(e) => tracing::debug!("unknown packet: {e}"),
                }
            }
        };
        let result: Result<()> = tokio::select! {
            r = write => r,
            r = read => r,
            _ = kill.notified() => Ok(()),
            _ = self.until_closed() => Ok(()),
        };

        {
            let mut st = self.state();
            if st.links.get(&peer).is_some_and(|l| l.generation == generation) {
                st.links.remove(&peer);
                st.serving.retain(|(p, _), _| *p != peer);
                if let Some(p) = st.peers.get_mut(&peer) {
                    p.last_seen = Some(now_ms());
                    self.save_peer(&st, &peer)?;
                }
                let d = st.dials.entry(peer).or_default();
                d.failures = 0;
                d.next = Some(Instant::now() + backoff(0));
            }
        }
        self.emit(Event::Chats);
        if let Err(e) = result {
            tracing::debug!(?peer, "link lost: {e:#}");
        }
        Ok(())
    }

    fn on_packet(self: &Arc<Self>, peer: &PeerId, p: Packet) -> Result<()> {
        match p {
            Packet::Hello(_) | Packet::Ping => {}
            Packet::Typing { group } => {
                let chat = group.map(Chat::Group).unwrap_or(Chat::Peer(*peer));
                if self.state().can_talk(&chat, peer) {
                    self.emit(Event::Typing { chat, from: *peer });
                }
            }
            Packet::Op { id, op } => {
                if self.on_op(peer, op)?
                    && let Some(l) = self.state().links.get(peer)
                {
                    l.send(Packet::Ack { id });
                }
            }
            Packet::Ack { id } => self.on_ack(peer, &id)?,
            Packet::FileGet { file, offset } => {
                let (me, peer) = (self.clone(), *peer);
                tokio::spawn(async move {
                    if let Err(e) = me.serve(peer, file, offset).await {
                        tracing::debug!("file transfer stopped: {e:#}");
                    }
                });
            }
            Packet::FileChunk { file, offset, data } => self.on_chunk(peer, file, offset, &data)?,
            Packet::FileAck { file, offset } => {
                if let Some(tx) = self.state().serving.get(&(*peer, file)) {
                    tx.send_if_modified(|a| std::mem::replace(a, offset.max(*a)) < offset);
                }
            }
            Packet::FileStop { file } => {
                let mut st = self.state();
                st.serving.remove(&(*peer, file));
                let ours = st.by_file(&file).filter(|m| m.from == Some(*peer)).map(|m| m.id);
                if let Some(id) = ours {
                    st.downloads.remove(&file);
                    if let Some(m) = st.message_mut(&id)
                        && let Some(f) = m.file.as_mut().filter(|f| f.state != FileState::Done)
                    {
                        drop_part(Some(*peer), f);
                        f.state = FileState::Cancelled;
                        self.save_message(m)?;
                        self.emit_message(m);
                    }
                }
            }
        }
        Ok(())
    }

    async fn sweep_loop(self: Arc<Self>) {
        loop {
            self.sweep();
            tokio::select! {
                _ = self.until_closed() => return,
                _ = sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    fn sweep(&self) {
        let now = now_ms();
        let mut st = self.state();
        let old: VecDeque<Uid> =
            st.messages.values().flat_map(|m| m.values()).filter(|m| m.expires.is_some_and(|e| e <= now)).map(|m| m.id).collect();
        if old.is_empty() {
            return;
        }
        for id in old {
            if let Err(e) = self.erase(&mut st, &id) {
                tracing::warn!("cannot erase a message: {e}");
            }
        }
        drop(st);
        self.emit(Event::Chats);
    }
}

fn out_key(q: &Queued) -> String {
    format!("out/{}/{}", q.peer, q.id)
}

fn expiry(now: i64, ttl: u32) -> Option<i64> {
    (ttl > 0).then(|| now + i64::from(ttl) * 1000)
}

/// Only for files we receive: on the sender side the path is the user's own file.
fn drop_part(from: Option<PeerId>, f: &FileInfo) {
    if from.is_some()
        && f.state == FileState::Active
        && let Some(p) = &f.path
    {
        let _ = std::fs::remove_file(files::part_path(p));
    }
}

fn set_reaction(m: &mut Message, who: PeerId, emoji: &str) {
    let emoji = clip(emoji.trim(), 8);
    if emoji.is_empty() {
        m.reactions.remove(&who);
    } else {
        m.reactions.insert(who, emoji);
    }
}

fn backoff(failures: u32) -> Duration {
    let base = 5u64 << failures.min(6);
    let jitter = u64::from(crate::random::<1>()[0]) * base / 512;
    Duration::from_secs(base + jitter)
}
