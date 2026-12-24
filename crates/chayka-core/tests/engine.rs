use std::{path::Path, sync::Arc, time::Duration};

use chayka_core::{
    Engine, PeerId,
    engine::ChatView,
    model::*,
    net::{BoxStream, Hub, NetState, Transport},
};
use tempfile::TempDir;

struct Node {
    e: Arc<Engine>,
    dir: TempDir,
    files: TempDir,
}

impl Node {
    fn new(name: &str) -> Self {
        let (dir, files) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let e = Engine::create(&dir.path().join("p"), "pw", name, files.path()).unwrap();
        Self { e, dir, files }
    }

    fn on(self, hub: &Hub) -> Self {
        self.join(hub);
        self
    }

    fn join(&self, hub: &Hub) {
        self.e.attach(Arc::new(hub.join(self.id())));
        self.e.set_net(NetState::Online);
    }

    async fn restart(self, hub: &Hub) -> Self {
        let Node { e, dir, files } = self;
        hub.leave(&e.id());
        e.close();
        let weak = Arc::downgrade(&e);
        drop(e);
        until("engine stopped", || weak.strong_count() == 0).await;
        let e = Engine::open(&dir.path().join("p"), "pw", files.path()).unwrap();
        Self { e, dir, files }
    }

    fn id(&self) -> PeerId {
        self.e.id()
    }

    fn chat(&self, c: Chat) -> Option<ChatView> {
        self.e.snapshot().chats.into_iter().find(|v| v.chat == c)
    }

    fn relation(&self, p: PeerId) -> Option<Relation> {
        self.chat(Chat::Peer(p)).and_then(|c| c.relation)
    }

    fn online(&self, p: PeerId) -> bool {
        self.chat(Chat::Peer(p)).is_some_and(|c| c.online)
    }

    fn texts(&self, c: Chat) -> Vec<String> {
        self.e.messages(&c, None, 1000).into_iter().map(|m| m.text).collect()
    }

    fn msg(&self, c: Chat, id: Uid) -> Option<Message> {
        self.e.messages(&c, None, 1000).into_iter().find(|m| m.id == id)
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}");
}

async fn befriend(a: &Node, b: &Node) {
    a.e.add_contact(&b.e.snapshot().invite, "", "hi, it is me").unwrap();
    until("request", || b.relation(a.id()) == Some(Relation::Incoming)).await;
    b.e.accept_contact(&a.id()).unwrap();
    until("contact", || a.online(b.id()) && b.online(a.id())).await;
}

fn write(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn request_needs_a_valid_pass_and_consent() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    let invite = b.e.snapshot().invite;
    b.e.renew_invite().unwrap();
    a.e.add_contact(&invite, "", "spam").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(b.relation(a.id()), None);
    assert!(a.e.send_text(&Chat::Peer(b.id()), "x", None).is_err());

    a.e.add_contact(&b.e.snapshot().invite, "Bobby", "hi, it is me").unwrap();
    until("request", || b.relation(a.id()) == Some(Relation::Incoming)).await;
    let req = b.chat(Chat::Peer(a.id())).unwrap();
    assert_eq!((req.note.as_str(), req.name.as_str()), ("hi, it is me", "Ann"));
    assert_eq!(a.relation(b.id()), Some(Relation::Outgoing));
    assert_eq!(a.chat(Chat::Peer(b.id())).unwrap().name, "", "the name is not shown before consent");
    b.e.accept_contact(&a.id()).unwrap();
    until("contact", || a.online(b.id()) && b.online(a.id())).await;
    assert_eq!(a.chat(Chat::Peer(b.id())).unwrap().title, "Bobby");
    assert_eq!(a.chat(Chat::Peer(b.id())).unwrap().name, "Bob");
}

#[tokio::test(flavor = "multi_thread")]
async fn text_edit_react_read_delete() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    let long = "é".repeat(30_000);
    let m = a.e.send_text(&ab, &long, None).unwrap();
    until("text", || b.texts(ba) == [long.clone()]).await;
    until("delivered", || a.msg(ab, m.id).unwrap().receipts[&b.id()].delivered.is_some()).await;
    assert!(a.msg(ab, m.id).unwrap().receipts[&b.id()].read.is_none());
    assert_eq!(b.chat(ba).unwrap().prefs.unread, 1);
    b.e.mark_read(&ba).unwrap();
    until("read", || a.msg(ab, m.id).unwrap().receipts[&b.id()].read.is_some()).await;

    a.e.edit_message(&m.id, "short").unwrap();
    until("edit", || b.texts(ba) == ["short"] && b.msg(ba, m.id).unwrap().edited).await;
    assert!(b.e.edit_message(&m.id, "forged").is_err());
    b.e.react(&m.id, "👍").unwrap();
    until("reaction", || a.msg(ab, m.id).unwrap().reactions.get(&b.id()).is_some_and(|r| r == "👍")).await;
    let r = b.e.send_text(&ba, "answer", Some(m.id)).unwrap();
    until("reply", || a.msg(ab, r.id).is_some_and(|x| x.reply == Some(m.id))).await;
    assert!(b.e.delete_message(&m.id).is_err());
    a.e.delete_message(&m.id).unwrap();
    until("delete", || b.msg(ba, m.id).is_some_and(|m| m.deleted && m.text.is_empty())).await;
    assert_eq!(a.e.search("ANSWER", 10).len(), 1);
    assert_eq!(a.e.search("short", 10).len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_survives_restart_and_can_be_cancelled() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    let b = b.restart(&hub).await;
    until("offline", || !a.online(b.id())).await;
    a.e.send_text(&ab, "one", None).unwrap();
    let two = a.e.send_text(&ab, "two", None).unwrap();
    a.e.send_text(&ab, "three", None).unwrap();
    a.e.delete_message(&two.id).unwrap();
    let a = a.restart(&hub).await;
    a.join(&hub);
    b.join(&hub);
    until("queue", || b.texts(ba) == ["one", "three"]).await;
    until("receipts", || a.e.messages(&ab, None, 9).iter().filter(|m| !m.deleted).all(|m| m.receipts[&b.id()].delivered.is_some())).await;
    let a = a.restart(&hub).await;
    a.join(&hub);
    until("again", || a.online(b.id()) && b.online(a.id())).await;
    a.e.send_text(&ab, "four", None).unwrap();
    until("no duplicates", || b.texts(ba) == ["one", "three", "four"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_messages_both_ways_stay_in_order() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    for i in 0..150 {
        a.e.send_text(&ab, &format!("a{i}"), None).unwrap();
        b.e.send_text(&ba, &format!("b{i}"), None).unwrap();
    }
    let got = |n: &Node, c: Chat, p: char| n.texts(c).into_iter().filter(|t| t.starts_with(p)).collect::<Vec<_>>();
    let want = |p: char| (0..150).map(|i| format!("{p}{i}")).collect::<Vec<_>>();
    until("all", || got(&b, ba, 'a') == want('a') && got(&a, ab, 'b') == want('b')).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn file_transfer_resumes_and_verifies() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    let data: Vec<u8> = (0..24_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let src = write(a.files.path(), "big.bin", &data);
    let m = a.e.send_file(&ab, &src, "", None).await.unwrap();
    until("offer", || b.msg(ba, m.id).is_some()).await;
    assert!(std::fs::read_dir(b.files.path()).unwrap().next().is_none(), "nothing is written without consent");
    b.e.accept_file(&m.id).unwrap();
    let part = b.files.path().join("big.bin.part");
    until("started", || part.metadata().is_ok_and(|m| m.len() > 500_000)).await;
    let b = b.restart(&hub).await;
    let before = part.metadata().unwrap().len();
    assert!(before < data.len() as u64, "the restart has to interrupt the transfer");
    b.join(&hub);
    until("done", || b.msg(ba, m.id).unwrap().file.unwrap().state == FileState::Done).await;
    assert!(std::fs::read(b.files.path().join("big.bin")).unwrap() == data);
    assert!(!part.exists());
    until("sender knows", || a.msg(ab, m.id).unwrap().file.unwrap().state == FileState::Done).await;
    assert!(src.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_and_cancelled_files() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    let empty = write(a.files.path(), "empty.txt", b"");
    let m = a.e.send_file(&ab, &empty, "see file", None).await.unwrap();
    until("offer", || b.msg(ba, m.id).is_some()).await;
    b.e.accept_file(&m.id).unwrap();
    until("empty done", || b.msg(ba, m.id).unwrap().file.unwrap().state == FileState::Done).await;

    let neighbour = write(a.files.path(), "doc.bin.part", b"mine");
    let doc = write(a.files.path(), "doc.bin", &vec![1; 100_000]);
    let m = a.e.send_file(&ab, &doc, "", None).await.unwrap();
    until("offer", || b.msg(ba, m.id).is_some()).await;
    a.e.cancel_file(&m.id).unwrap();
    until("cancelled", || b.msg(ba, m.id).unwrap().file.unwrap().state == FileState::Cancelled).await;
    a.e.delete_message(&m.id).unwrap();
    assert!(doc.exists() && neighbour.exists(), "the sender's files are never touched");
}

#[tokio::test(flavor = "multi_thread")]
async fn group_of_three_with_files_and_removal() {
    let hub = Hub::default();
    let (a, b, c) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub), Node::new("Cid").on(&hub));
    tokio::join!(befriend(&a, &b), befriend(&a, &c));
    let gid = a.e.create_group("Team", &[b.id(), c.id()]).unwrap();
    let g = Chat::Group(gid);
    until("invites", || b.chat(g).is_some() && c.chat(g).is_some()).await;
    assert!(b.e.send_text(&g, "early", None).is_err(), "joining needs consent");
    b.e.join_group(&gid).unwrap();
    c.e.join_group(&gid).unwrap();
    let m = b.e.send_text(&g, "hello all", None).unwrap();
    until("b and c are strangers but talk", || a.texts(g) == ["hello all"] && c.texts(g) == ["hello all"]).await;
    assert_eq!(c.relation(b.id()), None);
    assert_eq!(c.msg(g, m.id).unwrap().from, Some(b.id()));
    let f = write(b.files.path(), "x.txt", b"group file");
    let m = b.e.send_file(&g, &f, "", None).await.unwrap();
    until("offer", || c.msg(g, m.id).is_some()).await;
    c.e.accept_file(&m.id).unwrap();
    until("file", || c.files.path().join("x.txt").exists()).await;

    a.e.edit_group(&gid, "Team 2", &[b.id()]).unwrap();
    until("removed", || c.chat(g).unwrap().closed && b.chat(g).unwrap().members.len() == 2).await;
    assert_eq!(b.chat(g).unwrap().title, "Team 2");
    assert!(b.e.edit_group(&gid, "Mine", &[]).is_err());
    a.e.send_text(&g, "without c", None).unwrap();
    until("b", || b.texts(g).contains(&"without c".into())).await;
    assert!(!c.texts(g).contains(&"without c".into()));

    b.e.leave_group(&gid).unwrap();
    until("left", || a.chat(g).unwrap().members.len() == 1).await;
    assert!(b.chat(g).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn disappearing_block_and_remove() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann").on(&hub), Node::new("Bob").on(&hub));
    befriend(&a, &b).await;
    let (ab, ba) = (Chat::Peer(b.id()), Chat::Peer(a.id()));
    a.e.set_ttl(&ab, 1).unwrap();
    a.e.send_text(&ab, "gone soon", None).unwrap();
    until("arrives", || !b.texts(ba).is_empty()).await;
    until("vanishes", || b.texts(ba).is_empty() && a.texts(ab).is_empty()).await;

    b.e.remove_contact(&a.id(), true).unwrap();
    until("blocked", || !a.online(b.id())).await;
    a.e.set_ttl(&ab, 0).unwrap();
    a.e.send_text(&ab, "can you hear me", None).unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(b.texts(ba).is_empty());
    assert_eq!(b.relation(a.id()), Some(Relation::Blocked));
}

#[tokio::test(flavor = "multi_thread")]
async fn mutual_invites_connect_at_once() {
    let hub = Hub::default();
    let (a, b) = (Node::new("Ann"), Node::new("Bob"));
    a.e.add_contact(&b.e.snapshot().invite, "", "").unwrap();
    b.e.add_contact(&a.e.snapshot().invite, "", "").unwrap();
    a.join(&hub);
    b.join(&hub);
    until("contact", || a.online(b.id()) && b.online(a.id())).await;
    a.e.send_text(&Chat::Peer(b.id()), "hey", None).unwrap();
    until("text", || b.texts(Chat::Peer(a.id())) == ["hey"]).await;
}

/// Dials never finish and incoming streams never say anything.
struct Stuck(tokio::sync::Mutex<Vec<tokio::io::DuplexStream>>, tokio::sync::Mutex<bool>);

#[async_trait::async_trait]
impl Transport for Stuck {
    async fn dial(&self, _: &PeerId) -> anyhow::Result<BoxStream> {
        std::future::pending().await
    }

    async fn accept(&self) -> Option<BoxStream> {
        if std::mem::replace(&mut *self.1.lock().await, true) {
            return std::future::pending().await;
        }
        let (near, far) = tokio::io::duplex(1024);
        self.0.lock().await.push(far);
        Some(Box::new(near))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_lets_go_of_the_profile_while_connections_hang() {
    let (a, b) = (Node::new("Ann"), Node::new("Bob"));
    a.e.attach(Arc::new(Stuck(Default::default(), Default::default())));
    a.e.set_net(NetState::Online);
    a.e.add_contact(&b.e.snapshot().invite, "", "").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let Node { e, dir, files } = a;
    e.close();
    let held = Arc::downgrade(&e);
    drop(e);
    until("the profile is free", || held.strong_count() == 0).await;
    Engine::open(&dir.path().join("p"), "pw", files.path()).unwrap();
}
