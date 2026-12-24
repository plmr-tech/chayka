//! The only door between the interface and the core.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, anyhow, ensure};
use chayka_core::{
    Engine, PeerId,
    engine::Event,
    model::{Chat, Masking, Settings, Uid},
    now_ms,
    store::{self, Store},
    tor::{self, Tor},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State, UserAttentionType, ipc::Response};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::broadcast::error::RecvError;

struct Session {
    engine: Arc<Engine>,
    tor: Option<Arc<Tor>>,
}

pub struct App {
    handle: AppHandle,
    dir: PathBuf,
    session: Mutex<Option<Session>>,
    opening: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Create { name: String, password: String, masking: Masking, bridges: String },
    Open { password: String },
    Restore { password: String },
    Lock,
    Wipe { password: String },
    Snapshot,
    Messages { chat: Chat, before: Option<u64>, limit: usize },
    Search { query: String },
    Send { chat: Chat, text: String, reply: Option<Uid> },
    PickFiles { chat: Chat, text: String, reply: Option<Uid> },
    SendFile { chat: Chat, path: PathBuf, text: String, reply: Option<Uid> },
    SendImage { chat: Chat, base64: String, text: String, reply: Option<Uid> },
    Edit { id: Uid, text: String },
    Delete { id: Uid },
    Forget { id: Uid },
    React { id: Uid, emoji: String },
    Read { chat: Chat },
    Unread { chat: Chat },
    Typing { chat: Chat },
    Mute { chat: Chat, muted: bool },
    Ttl { chat: Chat, seconds: u32 },
    Clear { chat: Chat },
    Add { invite: String, alias: String, note: String },
    AddMember { peer: PeerId, note: String },
    Accept { peer: PeerId },
    Remove { peer: PeerId, block: bool },
    Alias { peer: PeerId, alias: String },
    Verify { peer: PeerId, verified: bool },
    SafetyCode { peer: PeerId },
    GroupCreate { name: String, members: Vec<PeerId> },
    GroupEdit { id: Uid, name: String, members: Vec<PeerId> },
    GroupJoin { id: Uid },
    GroupLeave { id: Uid },
    FileAccept { id: Uid },
    FileCancel { id: Uid },
    FileReveal { id: Uid },
    OpenLink { url: String },
    Settings { settings: Box<Settings> },
    PickDownloads,
    Masking { masking: Masking, bridges: String },
    RenewInvite,
    Password { old: String, new: String },
    Backup,
    Qr { text: String },
}

impl App {
    pub fn new(handle: &AppHandle, dir: PathBuf) -> Self {
        Self { handle: handle.clone(), dir, session: Mutex::new(None), opening: tokio::sync::Mutex::new(()) }
    }

    fn session(&self) -> MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn engine(&self) -> Result<Arc<Engine>> {
        Ok(self.session().as_ref().context("the profile is locked")?.engine.clone())
    }

    pub fn close_to_tray(&self) -> bool {
        self.engine().is_ok_and(|e| e.settings().close_to_tray)
    }

    fn profile(&self) -> PathBuf {
        self.dir.join("profile")
    }

    fn downloads(&self) -> PathBuf {
        self.handle.path().download_dir().unwrap_or_else(|_| self.dir.join("downloads")).join("Chayka")
    }

    fn helper(&self) -> PathBuf {
        let name = if cfg!(windows) { "lyrebird.exe" } else { "lyrebird" };
        let near = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(name)));
        [near, Some(PathBuf::from("/usr/lib/chayka").join(name))].into_iter().flatten().find(|p| p.is_file()).unwrap_or_else(|| name.into())
    }

    fn begin(&self, engine: Arc<Engine>) {
        let mut events = engine.subscribe();
        *self.session() = Some(Session { engine: engine.clone(), tor: None });

        let app = self.handle.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(Event::Notify { chat, title, text }) => notify(&app, &chat, &title, &text),
                    Ok(e) => drop(app.emit("chayka", e)),
                    Err(RecvError::Lagged(_)) => drop(app.emit("chayka", json!({ "type": "resync" }))),
                    Err(RecvError::Closed) => return,
                }
            }
        });

        let (app, helper) = (self.handle.clone(), self.helper());
        tauri::async_runtime::spawn(async move {
            match Tor::start(&engine, &helper).await {
                Ok(tor) => {
                    let state = app.state::<App>();
                    let mut session = state.session();
                    match session.as_mut().filter(|s| Arc::ptr_eq(&s.engine, &engine)) {
                        Some(s) => s.tor = Some(tor),
                        None => drop(tor.stop()),
                    }
                }
                Err(e) => engine.set_net(chayka_core::net::NetState::Failed { error: format!("{e:#}") }),
            }
        });
    }

    /// Returns once every task has let the profile go, so that it can be opened again.
    async fn end(&self) {
        let Some(s) = self.session().take() else { return };
        s.engine.close();
        let stopped = s.tor.as_ref().map(|t| t.stop());
        let engine = Arc::downgrade(&s.engine);
        drop(s);
        for _ in 0..100 {
            if engine.strong_count() == 0 {
                if let Some(f) = stopped
                    && tokio::time::timeout(std::time::Duration::from_secs(5), f).await.is_err()
                {
                    tracing::warn!("Tor is still busy");
                }
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        tracing::warn!("the profile is still busy");
    }

    async fn handle(&self, r: Request) -> Result<Value> {
        let done = || Ok(Value::Null);
        match r {
            Request::Status => {
                let s = self.session();
                json(json!({
                    "exists": Store::exists(&self.profile()),
                    "open": s.is_some(),
                    "net": s.as_ref().map(|s| s.engine.net()),
                    "version": env!("CARGO_PKG_VERSION"),
                    "dir": self.dir,
                }))
            }
            Request::Create { name, password, masking, bridges } => {
                let _one = self.opening.lock().await;
                ensure!(self.session().is_none(), "a profile is already open");
                ensure!(password.chars().count() >= 8, "the password is shorter than 8 characters");
                tor::check_bridges(masking, &bridges)?;
                let (dir, downloads) = (self.profile(), self.downloads());
                let e = blocking(move || {
                    let e = Engine::create(&dir, &password, &name, &downloads)?;
                    e.update_settings(Settings { masking, bridges, ..e.settings() })?;
                    Ok(e)
                })
                .await?;
                self.begin(e);
                done()
            }
            Request::Open { password } => {
                let _one = self.opening.lock().await;
                ensure!(self.session().is_none(), "a profile is already open");
                let (dir, downloads) = (self.profile(), self.downloads());
                let e = blocking(move || Engine::open(&dir, &password, &downloads)).await?;
                self.begin(e);
                done()
            }
            Request::Restore { password } => {
                let Some(from) = self.pick(|d| d.blocking_pick_file()).await? else { return json(false) };
                let dir = self.profile();
                blocking(move || Store::restore(&dir, &from, &password)).await?;
                json(true)
            }
            Request::Lock => {
                self.end().await;
                done()
            }
            Request::Wipe { password } => {
                let e = self.engine()?;
                let pw = password.clone();
                let checked = e.clone();
                blocking(move || checked.change_password(&pw, &pw)).await?;
                e.wipe()?;
                drop(e);
                self.end().await;
                let dir = self.profile();
                blocking(move || {
                    store::remove_files(&dir);
                    Ok(())
                })
                .await?;
                done()
            }
            Request::Snapshot => json(self.engine()?.snapshot()),
            Request::Messages { chat, before, limit } => json(self.engine()?.messages(&chat, before, limit.min(500))),
            Request::Search { query } => json(self.engine()?.search(&query, 100)),
            Request::Send { chat, text, reply } => json(self.engine()?.send_text(&chat, &text, reply)?),
            Request::PickFiles { chat, text, reply } => {
                let e = self.engine()?;
                let files = self.pick(|d| d.blocking_pick_files()).await?.unwrap_or_default();
                for (n, f) in files.iter().enumerate() {
                    let (text, reply) = if n == 0 { (text.as_str(), reply) } else { ("", None) };
                    e.send_file(&chat, f, text, reply).await?;
                }
                json(files.len())
            }
            Request::SendFile { chat, path, text, reply } => json(self.engine()?.send_file(&chat, &path, &text, reply).await?),
            Request::SendImage { chat, base64, text, reply } => {
                let e = self.engine()?;
                let data = data_encoding::BASE64.decode(base64.as_bytes())?;
                ensure!(data.starts_with(b"\x89PNG"), "this is not a picture");
                let dir = e.snapshot().downloads;
                std::fs::create_dir_all(&dir)?;
                let path = chayka_core::files::free_path(&dir, &format!("pasted-{}.png", now_ms()));
                std::fs::write(&path, data)?;
                json(e.send_file(&chat, &path, &text, reply).await?)
            }
            Request::Edit { id, text } => json(self.engine()?.edit_message(&id, &text)?),
            Request::Delete { id } => json(self.engine()?.delete_message(&id)?),
            Request::Forget { id } => json(self.engine()?.forget_message(&id)?),
            Request::React { id, emoji } => json(self.engine()?.react(&id, &emoji)?),
            Request::Read { chat } => json(self.engine()?.mark_read(&chat)?),
            Request::Unread { chat } => json(self.engine()?.mark_unread(&chat)?),
            Request::Typing { chat } => {
                self.engine()?.typing(&chat);
                done()
            }
            Request::Mute { chat, muted } => json(self.engine()?.set_muted(&chat, muted)?),
            Request::Ttl { chat, seconds } => json(self.engine()?.set_ttl(&chat, seconds)?),
            Request::Clear { chat } => json(self.engine()?.clear_chat(&chat)?),
            Request::Add { invite, alias, note } => json(self.engine()?.add_contact(&invite, &alias, &note)?),
            Request::AddMember { peer, note } => json(self.engine()?.add_member(peer, &note)?),
            Request::Accept { peer } => json(self.engine()?.accept_contact(&peer)?),
            Request::Remove { peer, block } => json(self.engine()?.remove_contact(&peer, block)?),
            Request::Alias { peer, alias } => json(self.engine()?.set_alias(&peer, &alias)?),
            Request::Verify { peer, verified } => json(self.engine()?.set_verified(&peer, verified)?),
            Request::SafetyCode { peer } => json(self.engine()?.safety_code(&peer)),
            Request::GroupCreate { name, members } => json(Chat::Group(self.engine()?.create_group(&name, &members)?)),
            Request::GroupEdit { id, name, members } => json(self.engine()?.edit_group(&id, &name, &members)?),
            Request::GroupJoin { id } => json(self.engine()?.join_group(&id)?),
            Request::GroupLeave { id } => json(self.engine()?.leave_group(&id)?),
            Request::FileAccept { id } => json(self.engine()?.accept_file(&id)?),
            Request::FileCancel { id } => json(self.engine()?.cancel_file(&id)?),
            Request::FileReveal { id } => {
                let path = self.engine()?.file_path(&id)?;
                self.handle.opener().reveal_item_in_dir(path)?;
                done()
            }
            Request::OpenLink { url } => {
                ensure!(url.starts_with("https://") || url.starts_with("http://"), "only web links can be opened");
                self.handle.opener().open_url(url, None::<&str>)?;
                done()
            }
            Request::Settings { settings } => {
                let e = self.engine()?;
                // Masking has its own request: it must be tested against Tor before it is saved.
                let old = e.settings();
                e.update_settings(Settings { masking: old.masking, bridges: old.bridges, ..*settings })?;
                done()
            }
            Request::PickDownloads => {
                let e = self.engine()?;
                if let Some(dir) = self.pick(|d| d.blocking_pick_folder()).await? {
                    e.update_settings(Settings { downloads: Some(dir), ..e.settings() })?;
                }
                done()
            }
            Request::Masking { masking, bridges } => {
                tor::check_bridges(masking, &bridges)?;
                let (e, tor) = {
                    let s = self.session();
                    let s = s.as_ref().context("the profile is locked")?;
                    (s.engine.clone(), s.tor.clone())
                };
                match tor {
                    Some(t) => {
                        t.set_masking(masking, &bridges).await?;
                        e.update_settings(Settings { masking, bridges, ..e.settings() })?;
                    }
                    None => {
                        e.update_settings(Settings { masking, bridges, ..e.settings() })?;
                        let (app, helper) = (self.handle.clone(), self.helper());
                        let tor = Tor::start(&e, &helper).await?;
                        if let Some(s) = app.state::<App>().session().as_mut() {
                            s.tor = Some(tor);
                        }
                    }
                }
                done()
            }
            Request::RenewInvite => json(self.engine()?.renew_invite()?),
            Request::Password { old, new } => {
                ensure!(new.chars().count() >= 8, "the password is shorter than 8 characters");
                let e = self.engine()?;
                blocking(move || e.change_password(&old, &new)).await?;
                done()
            }
            Request::Backup => {
                let e = self.engine()?;
                let picked = self.pick(|d| d.set_file_name("profile.chayka").blocking_save_file()).await?;
                let Some(to) = picked else { return json(false) };
                blocking(move || e.backup(&to)).await?;
                json(true)
            }
            Request::Qr { text } => {
                let code = qrcode::QrCode::new(text).map_err(|e| anyhow!("{e}"))?;
                let width = code.width();
                let dark: Vec<bool> = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
                json(json!({ "width": width, "dark": dark }))
            }
        }
    }

    async fn pick<T: Picked>(&self, f: impl FnOnce(tauri_plugin_dialog::FileDialogBuilder<tauri::Wry>) -> Option<T> + Send + 'static) -> Result<Option<T::Path>> {
        let mut dialog = self.handle.dialog().file();
        if let Some(w) = self.handle.get_webview_window("main") {
            dialog = dialog.set_parent(&w);
        }
        blocking(move || f(dialog).map(T::path).transpose()).await
    }
}

trait Picked: Send + 'static {
    type Path: Send + 'static;
    fn path(self) -> Result<Self::Path>;
}

impl Picked for tauri_plugin_dialog::FilePath {
    type Path = PathBuf;
    fn path(self) -> Result<PathBuf> {
        Ok(self.into_path()?)
    }
}

impl Picked for Vec<tauri_plugin_dialog::FilePath> {
    type Path = Vec<PathBuf>;
    fn path(self) -> Result<Vec<PathBuf>> {
        self.into_iter().map(|p| Ok(p.into_path()?)).collect()
    }
}

fn json(v: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f).await?
}

fn notify(app: &AppHandle, chat: &Chat, title: &str, text: &str) {
    let _ = app.emit("chayka", json!({ "type": "notify", "chat": chat }));
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_focused().unwrap_or(false) {
        return;
    }
    let _ = w.request_user_attention(Some(UserAttentionType::Informational));
    let _ = app.notification().builder().title(title).body(if text.is_empty() { "Chayka" } else { text }).show();
}

#[tauri::command]
pub async fn call(app: State<'_, App>, request: Request) -> Result<Value, String> {
    app.handle(request).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn preview(app: State<'_, App>, id: Uid) -> Result<Response, String> {
    let e = app.engine().map_err(|e| e.to_string())?;
    blocking(move || e.preview(&id)).await.map(Response::new).map_err(|e| e.to_string())
}
