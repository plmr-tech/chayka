const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const root = document.getElementById("root");
const PAGE = 60;
const EMOJI = ["👍", "❤️", "😂", "😮", "😢", "🔥"];

const S = { snap: null, net: { state: "off" }, chat: null, msgs: [], more: false, reply: null, edit: null, drafts: {}, typing: {}, progress: {}, query: "", hits: null, version: "" };
const photos = new Map();
let ui = {};

// ---- helpers ----

const call = (cmd, args = {}) => invoke("call", { request: { cmd, ...args } });
const run = (p) => Promise.resolve(p).catch((e) => { toast(String(e), true); throw e; });
const act = (cmd, args) => run(call(cmd, args));
const quiet = (p) => p.catch(() => {});

function h(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (k in e && k !== "list") e[k] = v;
    else e.setAttribute(k, v);
  }
  e.append(...kids.flat(Infinity).filter((k) => k != null && k !== false));
  return e;
}

const PATHS = {
  plus: "M12 5v14M5 12h14", gear: "M12 15.2a3.2 3.2 0 1 0 0-6.4 3.2 3.2 0 0 0 0 6.4ZM19 12a7 7 0 0 0-.1-1.3l2-1.5-2-3.4-2.3 1a7 7 0 0 0-2.3-1.3L14 3h-4l-.3 2.5a7 7 0 0 0-2.3 1.3l-2.3-1-2 3.4 2 1.5a7 7 0 0 0 0 2.6l-2 1.5 2 3.4 2.3-1a7 7 0 0 0 2.3 1.3L10 21h4l.3-2.5a7 7 0 0 0 2.3-1.3l2.3 1 2-3.4-2-1.5A7 7 0 0 0 19 12Z",
  lock: "M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3", clip: "M20 11.5l-8 8a5 5 0 0 1-7-7l8.500-8.500a3.300 3.300 0 0 1 4.700 4.700L9.700 17.200a1.700 1.700 0 0 1-2.400-2.400l7.700-7.700",
  send: "M12 19V5M6 11l6-6 6 6", x: "M6 6l12 12M18 6L6 18", dots: "M5 12h.01M12 12h.01M19 12h.01", file: "M7 3h7l4 4v14H7zM14 3v4h4", more: "M12 11v6M12 7.500h.01M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18Z",
};
function icon(name) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("aria-hidden", "true");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", PATHS[name]);
  if (name === "dots") s.setAttribute("stroke-width", "3");
  s.append(p);
  return s;
}
const iconBtn = (name, label, onclick, cls = "") => h("button", { type: "button", class: `icon ${cls}`, title: label, "aria-label": label, onclick }, icon(name));
const btn = (label, onclick, cls = "") => h("button", { type: "button", class: `btn ${cls}`, onclick }, label);
const field = (label, input, note) => h("label", { class: "field" }, h("span", {}, label), input, note && h("small", { class: "soft small" }, note));

function toast(text, bad) {
  const e = h("div", { class: `toast ${bad ? "bad" : ""}` }, text);
  document.getElementById("toasts").append(e);
  setTimeout(() => e.remove(), bad ? 5000 : 2200);
}
async function copy(text) {
  await navigator.clipboard.writeText(text);
  toast("Copied");
}

const LOCALE = "en-GB";
const time = (ms) => new Date(ms).toLocaleTimeString(LOCALE, { hour: "2-digit", minute: "2-digit" });
const stamp = (ms) => new Date(ms).toLocaleString(LOCALE, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", second: "2-digit" });
function day(ms) {
  const d = new Date(ms), today = new Date(), y = new Date();
  y.setDate(y.getDate() - 1);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === y.toDateString()) return "Yesterday";
  return d.toLocaleDateString(LOCALE, { day: "numeric", month: "long", year: d.getFullYear() === today.getFullYear() ? undefined : "numeric" });
}
const short = (ms) => (new Date(ms).toDateString() === new Date().toDateString() ? time(ms) : new Date(ms).toLocaleDateString(LOCALE, { day: "numeric", month: "short" }));
function size(n) {
  const u = ["B", "KB", "MB", "GB"];
  let i = 0;
  while (n >= 1000 && i < 3) { n /= 1000; i++; }
  return `${n.toLocaleString(LOCALE, { maximumFractionDigits: i ? 1 : 0 })} ${u[i]}`;
}

const isGroup = (c) => c.startsWith("g:");
const view = (chat) => S.snap?.chats.find((c) => c.chat === chat);
const when = (m) => m.received ?? m.sent;
function nameOf(id, chat) {
  if (!id || id === S.snap.me) return "You";
  return view(id)?.title ?? view(chat)?.members.find((m) => m.id === id)?.name ?? id.slice(0, 8);
}
function avatar(title, id, online) {
  let n = 0;
  for (const c of id) n = (n * 31 + c.charCodeAt(0)) >>> 0;
  const letter = [...(title || "?").trim()][0]?.toUpperCase() ?? "?";
  return h("div", { class: `avatar t${n % 6} ${isGroup(id) ? "group" : ""} ${online ? "on" : ""}`, "aria-hidden": "true" }, letter);
}
const isPhoto = (name) => /\.(jpe?g|png|webp|gif)$/i.test(name);

function theme(name) {
  const dark = name === "dark" || (name !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => theme(S.snap?.settings.theme));

// ---- dialogs ----

function dialog(content, cls = "") {
  const d = h("dialog", { class: cls }, content);
  d.addEventListener("close", () => d.remove());
  d.addEventListener("mousedown", (e) => e.target === d && d.close());
  document.body.append(d);
  d.showModal();
  return d;
}
function sheet(title, ...kids) {
  const body = h("div", { class: "sheet" }, h("header", {}, h("h2", {}, title), iconBtn("x", "Close", () => d.close())), ...kids);
  const d = dialog(body);
  return d;
}
function confirm(title, text, yes, extra) {
  return new Promise((done) => {
    let ok = false;
    const d = sheet(title, h("p", { class: "soft selectable" }, text), extra, h("div", { class: "pair" }, btn("Cancel", () => d.close()), btn(yes, () => { ok = true; d.close(); }, "primary")));
    d.addEventListener("close", () => done(ok));
  });
}
function menu(at, items) {
  document.querySelector(".menu")?.remove();
  const m = h("div", { class: "menu", role: "menu" }, items.filter(Boolean).map((i) => i instanceof Node ? i : h("button", { type: "button", role: "menuitem", class: i.danger ? "danger" : "", onclick: () => { m.remove(); i.run(); } }, i.label)));
  document.body.append(m);
  const r = at.getBoundingClientRect();
  m.style.left = `${Math.max(8, Math.min(r.left, innerWidth - m.offsetWidth - 8))}px`;
  m.style.top = `${r.bottom + m.offsetHeight + 8 > innerHeight ? Math.max(8, r.top - m.offsetHeight - 4) : r.bottom + 4}px`;
  const close = (e) => {
    if (e.type === "keydown" ? e.key !== "Escape" : m.contains(e.target)) return;
    m.remove();
    removeEventListener("mousedown", close, true);
    removeEventListener("keydown", close, true);
  };
  addEventListener("mousedown", close, true);
  addEventListener("keydown", close, true);
  m.querySelector("button")?.focus();
  return m;
}

// ---- gate ----

function maskingChoice(current, bridges) {
  const area = h("textarea", { rows: 4, value: bridges || "", spellcheck: false, placeholder: "webtunnel 192.0.2.1:443 … url=https://…" });
  const own = h("div", {}, field("Bridge lines", area, "Get WebTunnel and obfs4 bridges at bridges.torproject.org."));
  const options = [
    ["direct", "Directly to Tor", "Fastest. Your provider sees that you use Tor."],
    ["snowflake", "Snowflake", "Looks like a video call. For places where Tor is blocked."],
    ["obfs4", "obfs4", "Looks like random noise. Uses public bridges."],
    ["custom", "My own bridges", "obfs4, WebTunnel or Snowflake lines, one per line."],
  ];
  let value = current;
  const sync = () => { own.hidden = value !== "custom"; };
  const group = `m${Math.random()}`;
  const node = h("fieldset", { class: "choices" }, options.map(([v, a, b]) => h("label", { class: "choice" }, h("input", { type: "radio", name: group, checked: v === current, onchange: () => { value = v; sync(); } }), h("b", {}, a), h("small", {}, b))), own);
  sync();
  return { node, get: () => ({ masking: value, bridges: area.value }) };
}

function busy(button, label, job) {
  const old = button.textContent;
  button.disabled = true;
  button.textContent = label;
  return job().finally(() => { button.disabled = false; button.textContent = old; });
}

const password = (props) => h("input", { type: "password", autocomplete: "off", required: true, ...props });


function gate(exists, note) {
  S.snap = null;
  S.chat = null;
  exists ? unlock(note) : create();
}

function create() {
  const name = h("input", { required: true, maxLength: 64, autofocus: true });
  const p1 = password(), p2 = password();
  const mask = maskingChoice("direct", "");
  const go = h("button", { class: "btn primary" }, "Create a profile");
  const form = h("form", {
    onsubmit: (e) => {
      e.preventDefault();
      if (p1.value !== p2.value) return toast("The passwords do not match", true);
      quiet(busy(go, "Creating…", async () => { await act("create", { name: name.value, password: p1.value, ...mask.get() }); await enter(); }));
    },
  },
    h("header", {}, h("h1", { class: "logo" }, "Chayka"), h("p", { class: "soft" }, "No servers. No phone number. Your address is a key.")),
    field("Your name", name), h("div", { class: "pair" }, field("Password", p1), field("Repeat the password", p2)),
    h("p", { class: "soft small" }, "At least 8 characters. It cannot be recovered."),
    h("div", { class: "field" }, h("span", {}, "How to reach the network"), mask.node), go,
    h("p", { class: "center" }, h("button", { type: "button", class: "link", onclick: restore }, "Restore from a backup")));
  root.replaceChildren(h("main", { class: "gate" }, form));
  name.focus();
}

function restore() {
  const p = password();
  const go = h("button", { class: "btn primary" }, "Choose a file");
  root.replaceChildren(h("main", { class: "gate" }, h("form", {
    onsubmit: (e) => { e.preventDefault(); quiet(busy(go, "Opening…", async () => { if (await act("restore", { password: p.value })) gate(true, "Restored. Enter the password."); })); },
  }, h("header", {}, h("h1", { class: "logo" }, "Chayka"), h("p", { class: "soft" }, "Restore from a backup")), field("Enter the password of the backup", p), go, h("p", { class: "center" }, h("button", { type: "button", class: "link", onclick: create }, "Back")))));
  p.focus();
}

function unlock(note) {
  const p = password();
  const go = h("button", { class: "btn primary" }, "Unlock");
  root.replaceChildren(h("main", { class: "gate" }, h("form", {
    onsubmit: (e) => { e.preventDefault(); quiet(busy(go, "Opening…", async () => { await act("open", { password: p.value }); await enter(); }).catch(() => { p.select(); })); },
  }, h("header", {}, h("h1", { class: "logo" }, "Chayka"), h("p", { class: "soft" }, (note || "Messages without a middleman"))), field("Password", p), go)));
  p.focus();
}

async function lock() {
  document.querySelectorAll("dialog, .menu").forEach((d) => d.remove());
  S.drafts = {};
  S.msgs = [];
  photos.forEach((u) => URL.revokeObjectURL(u));
  photos.clear();
  await quiet(call("lock"));
  gate(true);
}

// ---- shell ----

async function enter() {
  const s = await call("status");
  S.version = s.version;
  S.net = s.net || S.net;
  Object.assign(S, { chat: null, msgs: [], reply: null, edit: null, drafts: {}, typing: {}, progress: {}, query: "", hits: null });
  await refresh();
  shell();
}

async function refresh() {
  S.snap = await call("snapshot");
  theme(S.snap.settings.theme);
}

function shell() {
  ui = {};
  ui.list = h("div", { class: "list" });
  ui.foot = h("footer", {});
  ui.talk = h("main", { class: "talk" });
  const search = h("input", { type: "search", placeholder: "Search", "aria-label": "Search", value: S.query, oninput: debounce(async () => {
    S.query = search.value.trim();
    S.hits = S.query ? await call("search", { query: S.query }) : null;
    drawList();
  }, 150) });
  const add = iconBtn("plus", "New", () => menu(add, [{ label: "Add a contact", run: addContact }, { label: "New group", run: () => groupSheet() }, { label: "My invite", run: myInvite }]));
  root.replaceChildren(h("div", { class: "shell" }, h("aside", { class: "side" }, h("header", {}, h("span", { class: "logo" }, "Chayka"), add), h("div", { class: "search" }, search), ui.list, ui.foot), ui.talk));
  drawList();
  drawFoot();
  drawTalk();
}

function netText() {
  const n = S.net;
  return { off: ["Offline", ""], starting: ["Connecting", ""], publishing: ["Publishing the address", ""], online: ["Online", "ok"], failed: ["No connection", "bad"] }[n.state] || ["Offline", ""];
}
function drawFoot() {
  const [text, cls] = netText();
  const pct = S.net.state === "starting" && S.net.percent ? ` ${S.net.percent}%` : "";
  ui.foot.replaceChildren(
    h("button", { type: "button", class: "grow", title: S.net.error ? S.net.error : "", onclick: () => settings("Network") }, h("div", { class: "me clip" }, S.snap.settings.name), h("div", { class: "net" }, h("i", { class: `dot ${cls}` }), h("span", { class: "clip" }, text + pct))),
    iconBtn("gear", "Settings", () => settings("Profile")), iconBtn("lock", "Lock", lock));
}

function preview(c) {
  if (c.relation === "incoming") return "Wants to add you";
  if (c.relation === "outgoing") return "Waiting for an answer";
  if (c.relation === "blocked") return "Blocked";
  if (!c.joined) return "Invitation to the group";
  if (S.typing[c.chat]) return "typing…";
  const m = c.last;
  if (!m) return c.closed ? "The group is closed" : "No messages yet";
  const who = !m.from ? `You: ` : isGroup(c.chat) ? `${nameOf(m.from, c.chat)}: ` : "";
  return who + (m.deleted ? "Message deleted" : m.text || m.file?.name || "File");
}

function drawList() {
  if (!ui.list || !S.snap) return;
  const q = S.query.toLowerCase();
  const chats = S.snap.chats.filter((c) => !q || c.title.toLowerCase().includes(q));
  const item = (c, line, ms, onclick, end) => h("button", { type: "button", class: `item ${c.chat === S.chat && !q ? "on" : ""}`, onclick }, avatar(c.title, c.chat, c.online), h("div", { class: "grow" }, h("div", { class: "name clip" }, c.title), h("div", { class: "line clip" }, line)), h("div", { class: "end" }, ms ? h("span", {}, short(ms)) : null, end));
  const rows = chats.map((c) => item(c, preview(c), c.last && when(c.last), () => open(c.chat), c.prefs.unread ? h("span", { class: `badge ${c.prefs.muted ? "quiet" : ""}` }, c.prefs.unread > 99 ? "99+" : c.prefs.unread) : null));
  for (const m of S.hits || []) {
    const c = view(m.chat);
    if (c) rows.push(item(c, m.text || m.file?.name, when(m), () => open(m.chat, m.id)));
  }
  if (!rows.length) rows.push(h("div", { class: "empty" }, h("p", { class: "soft" }, (q ? "Nothing found" : "No contacts yet"))));
  const top = ui.list.scrollTop;
  ui.list.replaceChildren(...rows);
  ui.list.scrollTop = top;
}

// ---- conversation ----

async function open(chat, target) {
  if (ui.input && S.chat && !S.edit) S.drafts[S.chat] = ui.input.value;
  Object.assign(S, { chat, reply: null, edit: null });
  let limit = PAGE;
  let page = await run(call("messages", { chat, before: null, limit }));
  while (target && page.length === limit && !page.some((m) => m.id === target)) {
    const older = await run(call("messages", { chat, before: page[0].seq, limit: 500 }));
    page = older.concat(page);
    limit = page.length;
    if (older.length < 500) break;
  }
  S.msgs = page;
  S.more = page.length >= PAGE;
  drawList();
  drawTalk();
  if (target) jump(target);
  markRead();
}

function markRead() {
  const c = view(S.chat);
  if (c && document.hasFocus() && c.relation !== "incoming" && c.joined) quiet(call("read", { chat: S.chat }));
}

function status(c) {
  if (isGroup(c.chat)) return `${c.members.length} member${c.members.length === 1 ? "" : "s"}`;
  if (S.typing[c.chat]) return "typing…";
  if (c.relation !== "contact") return preview(c);
  const seen = !c.online && c.last_seen ? `, last seen ${short(c.last_seen)}` : "";
  return (c.online ? "online" : "offline") + seen + (c.verified ? ` · verified` : "");
}

function drawTalk() {
  const c = view(S.chat);
  if (!c) {
    S.chat = null;
    ui.stream = ui.input = ui.sub = null;
    ui.talk.replaceChildren();
    ui.talk.className = "empty";
    ui.talk.append(h("span", { class: "logo" }, "Chayka"), h("p", { class: "soft" }, "Send your invite to a friend, or paste theirs."), h("div", { class: "pair" }, btn("My invite", myInvite), btn("Add a contact", addContact, "primary")));
    return;
  }
  ui.talk.className = "talk";
  ui.sub = h("div", { class: "soft small clip" }, status(c));
  ui.title = h("div", { class: "name clip" }, c.title);
  ui.stream = h("div", { class: "stream", onscroll: loadMore });
  ui.bottom = h("div", {});
  ui.talk.replaceChildren(h("header", {}, h("button", { type: "button", class: "who", onclick: details }, avatar(c.title, c.chat, c.online), h("div", { class: "grow" }, ui.title, ui.sub)), iconBtn("more", "Details", details)), ui.stream, ui.bottom);
  drawBottom();
  drawStream(true);
}

const mode = (c) => `${c.chat} ${c.relation} ${c.joined} ${c.closed}`;

function drawBottom() {
  const c = view(S.chat);
  ui.mode = mode(c);
  ui.input = null;
  const ask = (text, ...b) => ui.bottom.replaceChildren(h("div", { class: "ask" }, h("p", { class: "soft" }, text), c.note && c.relation === "incoming" && h("p", { class: "selectable" }, `«${c.note}»`), b.length ? h("div", { class: "pair" }, b) : null));
  if (c.relation === "incoming") return ask("This person knows your invite and wants to talk.", btn("Decline", () => decline(c)), btn("Accept", () => quiet(act("accept", { peer: c.chat })), "primary"));
  if (c.relation === "outgoing") return ask("The contact sees your request when both of you are online.");
  if (c.relation === "blocked") return ask("Blocked", btn("Remove", () => quiet(act("remove", { peer: c.chat, block: false }))), btn("Details", details));
  if (c.closed) return ask("You can no longer write here.", btn("Delete", () => quiet(act("group_leave", { id: c.chat.slice(2) }))), btn("Details", details));
  if (!c.joined) return ask("Members of the group will see your address.", btn("Decline", () => quiet(act("group_leave", { id: c.chat.slice(2) }))), btn("Join", () => quiet(act("group_join", { id: c.chat.slice(2) })), "primary"));

  ui.context = h("div", {});
  ui.typing = h("div", { class: "typing" });
  let told = 0;
  ui.input = h("textarea", {
    rows: 1, placeholder: "Message", "aria-label": "Message", value: S.drafts[S.chat] || "", spellcheck: true,
    oninput: () => { fit(); if (ui.input.value && !S.edit && Date.now() - told > 4000) { told = Date.now(); quiet(call("typing", { chat: S.chat })); } },
    onkeydown: (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
      if (e.key === "Escape") setContext({});
      if (e.key === "ArrowUp" && !ui.input.value) { const m = S.msgs.findLast((m) => !m.from && !m.deleted && m.text); if (m) { e.preventDefault(); setContext({ edit: m }); } }
    },
    onpaste: paste,
  });
  ui.bottom.replaceChildren(h("div", { class: "composer" }, ui.typing, ui.context, h("div", { class: "bar" }, iconBtn("clip", "Attach files", attach), ui.input, iconBtn("send", "Send", send, "send"))));
  setContext({ reply: S.reply, edit: S.edit });
  drawTyping();
}

function fit() {
  ui.input.style.height = "auto";
  ui.input.style.height = `${Math.min(ui.input.scrollHeight + 2, 168)}px`;
  ui.input.style.overflowY = ui.input.scrollHeight > 166 ? "auto" : "hidden";
}

function setContext({ reply = null, edit = null }) {
  if (!ui.input) return;
  if (S.edit && !edit) ui.input.value = S.drafts[S.chat] || "";
  if (edit && !S.edit) S.drafts[S.chat] = ui.input.value;
  S.reply = reply;
  if (edit && S.edit?.id !== edit.id) ui.input.value = edit.text;
  S.edit = edit;
  const m = edit || reply;
  ui.context.replaceChildren(...(m ? [h("div", { class: "context" }, h("b", {}, edit ? "Editing" : nameOf(m.from, m.chat)), h("span", { class: "soft clip grow" }, m.text || m.file?.name || ""), iconBtn("x", "Cancel", () => setContext({})))] : []));
  fit();
  ui.input.focus();
}

async function send() {
  const text = ui.input.value;
  if (!text.trim()) return;
  const { chat, reply, edit } = S;
  if (edit) {
    await quiet(act("edit", { id: edit.id, text }).then(() => setContext({})));
    return;
  }
  ui.input.value = "";
  S.drafts[chat] = "";
  setContext({});
  await quiet(act("send", { chat, text, reply: reply?.id ?? null }).catch((e) => { if (S.chat === chat) ui.input.value = text; throw e; }));
}

function takeText() {
  const v = { chat: S.chat, text: S.edit ? "" : ui.input.value, reply: S.reply?.id ?? null };
  return v;
}
function spent() {
  if (!S.edit) { ui.input.value = ""; S.drafts[S.chat] = ""; }
  setContext({});
}
async function attach() {
  if (await quiet(act("pick_files", takeText()))) spent();
}
async function sendPaths(paths) {
  let v = takeText();
  for (const path of paths) {
    await quiet(act("send_file", { ...v, path }));
    v = { ...v, text: "", reply: null };
  }
  spent();
}
async function paste(e) {
  const item = [...e.clipboardData.items].find((i) => i.type.startsWith("image/"));
  if (!item || e.clipboardData.getData("text")) return;
  e.preventDefault();
  const bitmap = await createImageBitmap(item.getAsFile());
  const canvas = h("canvas", { width: bitmap.width, height: bitmap.height });
  canvas.getContext("2d").drawImage(bitmap, 0, 0);
  const base64 = canvas.toDataURL("image/png").split(",")[1];
  await quiet(act("send_image", { ...takeText(), base64 }).then(spent));
}

function drawStream(bottom) {
  if (!ui.stream) return;
  const stick = bottom || ui.stream.scrollHeight - ui.stream.scrollTop - ui.stream.clientHeight < 80;
  const top = ui.stream.scrollTop;
  const rows = [];
  let prev = null;
  for (const m of S.msgs) {
    const d = day(when(m));
    if (!prev || day(when(prev)) !== d) { rows.push(h("div", { class: "day" }, d)); prev = null; }
    rows.push(bubble(m, prev));
    prev = m;
  }
  ui.stream.replaceChildren(...rows);
  ui.stream.scrollTop = stick ? ui.stream.scrollHeight : top;
}

function replaceBubble(m) {
  const i = S.msgs.findIndex((x) => x.id === m.id);
  const old = document.getElementById(`m${m.id}`);
  if (i < 0 || !old) return;
  const prev = S.msgs[i - 1];
  const stick = ui.stream.scrollHeight - ui.stream.scrollTop - ui.stream.clientHeight < 80;
  old.replaceWith(bubble(m, prev && day(when(prev)) === day(when(m)) ? prev : null));
  if (stick) ui.stream.scrollTop = ui.stream.scrollHeight;
}

async function loadMore() {
  if (!S.more || ui.stream.scrollTop > 200 || S.loading) return;
  S.loading = true;
  const chat = S.chat;
  const older = await call("messages", { chat, before: S.msgs[0]?.seq ?? null, limit: PAGE }).catch(() => []);
  S.loading = false;
  if (chat !== S.chat) return;
  S.more = older.length === PAGE;
  if (!older.length) return;
  S.msgs = older.concat(S.msgs);
  const { scrollHeight, scrollTop } = ui.stream;
  drawStream();
  ui.stream.scrollTop = scrollTop + ui.stream.scrollHeight - scrollHeight;
}

function delivery(m) {
  const r = Object.values(m.receipts);
  if (!r.length) return "";
  const n = (k) => r.filter((x) => x[k]).length;
  const of = (label, k) => (r.length > 1 && k < r.length ? `${label} ${k}/${r.length}` : label);
  if (n("read")) return of("read", n("read"));
  if (n("delivered")) return of("delivered", n("delivered"));
  return "queued";
}
function times(m) {
  const lines = [`Sent: ${stamp(m.sent)}`];
  if (m.received) lines.push(`Received: ${stamp(m.received)}`);
  for (const [p, r] of Object.entries(m.receipts)) {
    const who = isGroup(m.chat) ? `${nameOf(p, m.chat)} · ` : "";
    if (r.delivered) lines.push(`${who}Delivered: ${stamp(r.delivered)}`);
    if (r.read) lines.push(`${who}Read: ${stamp(r.read)}`);
  }
  return lines.join("\n");
}

function linked(text) {
  const out = [];
  let at = 0;
  for (const m of text.matchAll(/https?:\/\/[^\s<>"«»]+[^\s<>"«».,;:!?)\]}']/g)) {
    out.push(text.slice(at, m.index), h("a", { role: "link", tabIndex: 0, onclick: () => openLink(m[0]), onkeydown: (e) => e.key === "Enter" && openLink(m[0]) }, m[0]));
    at = m.index + m[0].length;
  }
  out.push(text.slice(at));
  return out;
}
async function openLink(url) {
  if (await confirm("Open the link?", "The browser opens it outside Tor. The site will see your IP address.", "Open", h("div", { class: "code" }, url))) quiet(act("open_link", { url }));
}

function bubble(m, prev) {
  const mine = !m.from;
  const first = !prev || prev.from !== m.from || when(m) - when(prev) > 300000;
  const quoted = m.reply && S.msgs.find((x) => x.id === m.reply);
  const body = m.deleted ? h("div", { class: "gone" }, "Message deleted") : [
    m.reply && h("button", { type: "button", class: "quote", onclick: () => (quoted ? jump(m.reply) : open(m.chat, m.reply)) }, h("b", {}, quoted ? nameOf(quoted.from, m.chat) : "…"), quoted && h("span", { class: "clip" }, quoted.deleted ? "Message deleted" : quoted.text || quoted.file?.name)),
    m.file && fileCard(m),
    m.text && h("div", { class: "text" }, linked(m.text)),
  ];
  const meta = h("div", { class: "meta", title: times(m) }, m.edited && h("span", {}, "edited"), h("span", {}, time(when(m))), mine && !m.deleted && h("span", {}, delivery(m)));
  const marks = {};
  for (const [p, e] of Object.entries(m.reactions)) (marks[e] ??= []).push(p);
  const tools = iconBtn("dots", "Actions", () => messageMenu(tools, m));
  return h("div", { class: `msg ${mine ? "mine" : ""} ${first ? "first" : ""}`, id: `m${m.id}`, oncontextmenu: (e) => { if (!String(getSelection())) { e.preventDefault(); messageMenu(tools, m); } } },
    h("div", { class: "bubble" }, first && !mine && isGroup(m.chat) && h("div", { class: "author" }, nameOf(m.from, m.chat)), body, meta),
    Object.keys(marks).length ? h("div", { class: "reacts" }, Object.entries(marks).map(([e, who]) => h("button", { type: "button", class: who.includes(S.snap.me) ? "own" : "", title: who.map((p) => nameOf(p, m.chat)).join(", "), onclick: () => react(m, e) }, who.length > 1 ? `${e} ${who.length}` : e))) : null,
    h("div", { class: "tools" }, tools));
}

const react = (m, e) => quiet(act("react", { id: m.id, emoji: m.reactions[S.snap.me] === e ? "" : e }));

function messageMenu(at, m) {
  const live = !m.deleted && ui.input;
  const el = menu(at, [
    live && h("div", { class: "emoji" }, EMOJI.map((e) => h("button", { type: "button", onclick: () => { el.remove(); react(m, e); } }, e))),
    live && { label: "Reply", run: () => setContext({ reply: m }) },
    m.text && { label: "Copy", run: () => copy(m.text) },
    live && !m.from && m.text && { label: "Edit", run: () => setContext({ edit: m }) },
    !m.from && !m.deleted && { label: "Delete for everyone", danger: true, run: async () => { if (await confirm("Delete the message?", "The other side will be asked to delete it too.", "Delete")) quiet(act("delete", { id: m.id })); } },
    { label: "Delete for me", danger: true, run: () => quiet(act("forget", { id: m.id })) },
  ]);
}

function jump(id) {
  const e = document.getElementById(`m${id}`);
  if (!e) return;
  e.scrollIntoView({ block: "center" });
  e.animate?.([{ opacity: .3 }, { opacity: 1 }], 700);
}

function fileCard(m) {
  const f = m.file, mine = !m.from;
  const p = S.progress[m.id];
  const label = { offered: mine ? "Offered" : null, active: p ? null : "Waiting for the other side", done: mine ? "File sent" : null, cancelled: "Cancelled", failed: "The file is damaged" }[f.state];
  const b = (label, cmd) => h("button", { type: "button", onclick: () => quiet(act(cmd, { id: m.id })) }, label);
  const acts = [];
  if (!mine && f.state !== "active" && f.state !== "done") acts.push(b("Download", "file_accept"));
  if (f.state === "active" || (mine && f.state === "offered")) acts.push(b("Cancel", "file_cancel"));
  if (mine ? f.state !== "cancelled" : f.state === "done") acts.push(b("Show in folder", "file_reveal"));
  const sizes = p && f.state === "active" ? `${size(p.got)} / ${size(f.size)}` : size(f.size);
  const card = h("div", { class: "file" }, h("div", { class: "mark" }, icon("file")), h("div", { class: "grow" }, h("div", { class: "name" }, f.name), h("div", { class: "small" }, sizes + (label ? ` · ${label}` : ""))), f.state === "active" && h("progress", { max: Math.max(f.size, 1), value: p?.got || 0 }), acts.length ? h("div", { class: "acts" }, acts) : null);
  const here = mine ? f.state !== "cancelled" : f.state === "done";
  if (!isPhoto(f.name) || !here) return card;
  const img = h("img", { class: "photo", alt: f.name, onclick: () => dialog(h("img", { src: img.src, alt: f.name }), "photo-view") });
  photo(m.id).then((url) => { img.src = url; }, () => img.remove());
  img.onload = () => { if (ui.stream && ui.stream.scrollHeight - ui.stream.scrollTop - ui.stream.clientHeight < 420) ui.stream.scrollTop = ui.stream.scrollHeight; };
  return [img, card];
}
async function photo(id) {
  if (!photos.has(id)) photos.set(id, URL.createObjectURL(new Blob([await invoke("preview", { id })])));
  return photos.get(id);
}

function drawTyping() {
  if (!ui.input) return;
  const w = S.typing[S.chat];
  ui.typing.textContent = w ? `${nameOf(w.from, S.chat)} typing…` : "";
}

// ---- contacts and groups ----

function addContact() {
  const invite = h("textarea", { rows: 3, required: true, spellcheck: false, placeholder: "chayka:…" });
  const alias = h("input", { maxLength: 64, placeholder: "Optional" });
  const note = h("input", { maxLength: 500, placeholder: "Optional" });
  const go = h("button", { class: "btn primary" }, "Send a request");
  const d = sheet("Add a contact", h("form", { class: "sheet-form choices", onsubmit: async (e) => {
    e.preventDefault();
    await quiet(act("add", { invite: invite.value, alias: alias.value, note: note.value }).then(async (id) => { d.close(); await refresh(); await open(id); }));
  } }, field("Invite", invite), field("Name for yourself", alias), field("Introduce yourself", note), go));
  invite.focus();
}

async function qr(text) {
  const { width, dark } = await call("qr", { text });
  const c = h("canvas", { class: "qr", width, height: width, role: "img", "aria-label": "QR" });
  const g = c.getContext("2d");
  g.fillStyle = "#fff";
  g.fillRect(0, 0, width, width);
  g.fillStyle = "#000";
  dark.forEach((on, i) => on && g.fillRect(i % width, Math.floor(i / width), 1, 1));
  return c;
}

async function invitePart() {
  const box = h("div", { class: "choices" });
  const draw = async () => box.replaceChildren(await qr(S.snap.invite), h("p", { class: "soft center small" }, "Give this only to people you want to talk to."), h("div", { class: "code" }, S.snap.invite), h("div", { class: "pair" }, btn("Replace", async () => {
    if (await confirm("Replace the invite?", "The old invite will stop working. Contacts will stay.", "Replace")) { await act("renew_invite"); await refresh(); await draw(); }
  }), btn("Copy the invite", () => copy(S.snap.invite), "primary")));
  await draw();
  return box;
}
const myInvite = async () => sheet("My invite", await invitePart());

function groupSheet(g) {
  const name = h("input", { required: true, maxLength: 64, value: g?.title || "" });
  const inside = new Set(g?.members.map((m) => m.id));
  const people = new Map(S.snap.chats.filter((c) => c.relation === "contact").map((c) => [c.chat, c.title]));
  g?.members.forEach((m) => m.id !== S.snap.me && !people.has(m.id) && people.set(m.id, m.name));
  const boxes = [...people].map(([id, title]) => ({ id, box: h("input", { type: "checkbox", checked: inside.has(id) }), title }));
  const d = sheet(g ? "Edit" : "New group", h("form", { class: "choices", onsubmit: async (e) => {
    e.preventDefault();
    const members = boxes.filter((b) => b.box.checked).map((b) => b.id);
    await quiet(act(g ? "group_edit" : "group_create", { id: g?.chat.slice(2), name: name.value, members }).then(async (id) => { d.close(); await refresh(); if (!g) await open(id); }));
  } }, field("Group name", name), h("h3", {}, "Members"), boxes.length ? h("div", { class: "people" }, boxes.map((b) => h("label", {}, avatar(b.title, b.id), h("span", { class: "clip" }, b.title), b.box))) : h("p", { class: "soft" }, "Add contacts first."), h("button", { class: "btn primary" }, (g ? "Save" : "Create"))));
  name.focus();
}

async function decline(c) {
  menu(ui.bottom.querySelector(".btn"), [{ label: "Decline", run: () => quiet(act("remove", { peer: c.chat, block: false })) }, { label: "Block and decline", danger: true, run: () => quiet(act("remove", { peer: c.chat, block: true })) }]);
}

const toggle = (label, on, change, note) => h("label", { class: "toggle" }, h("span", {}, label), h("input", { type: "checkbox", role: "switch", checked: on, onchange: (e) => change(e.target.checked) }), note && h("small", {}, note));
const select = (options, value, change) => h("select", { onchange: (e) => change(e.target.value) }, options.map(([v, label]) => h("option", { value: v, selected: String(v) === String(value) }, label)));

async function details() {
  const c = view(S.chat);
  if (!c) return;
  const group = isGroup(c.chat), id = c.chat.slice(2);
  const parts = [];
  const later = (p) => quiet(p.then(refresh));
  if (group) {
    parts.push(h("div", { class: "people" }, c.members.map((m) => h("div", {}, avatar(m.name, m.id, view(m.id)?.online), h("span", { class: "clip" }, m.id === S.snap.me ? `${m.name} (You)` : m.name), m.id === c.owner ? h("span", { class: "soft small" }, "owner") : m.id !== S.snap.me && !view(m.id) ? h("button", { type: "button", class: "link small", onclick: (e) => quiet(act("add_member", { peer: m.id, note: "" }).then(() => { e.target.remove(); toast("Request sent"); })) }, "Add") : null))));
    if (c.owner === S.snap.me && !c.closed) parts.push(btn("Edit", () => { d.close(); groupSheet(c); }));
  } else {
    const alias = h("input", { maxLength: 64, value: c.title, onchange: () => later(act("alias", { peer: c.chat, alias: alias.value === c.name ? "" : alias.value })) });
    parts.push(field("Name", alias));
    if (c.relation === "contact") parts.push(h("hr"), h("h3", {}, "Safety code"), h("div", { class: "code big" }, (await call("safety_code", { peer: c.chat })).replace(/((?:\d+ ){3}\d+) /, "$1\n")), toggle("The codes match", c.verified, (v) => later(act("verify", { peer: c.chat, verified: v })), "Compare it by voice or in person. It must be the same on both sides."));
    parts.push(h("hr"), field("Address", h("div", { class: "code" }, c.chat)));
  }
  if (group ? c.joined && !c.closed : c.relation === "contact") {
    parts.push(h("hr"), toggle("Mute", c.prefs.muted, (v) => later(act("mute", { chat: c.chat, muted: v }))),
      field("Disappearing messages", select([[0, "Off"], [300, "5 minutes"], [3600, "1 hour"], [86400, "1 day"], [604800, "1 week"], [2419200, "4 weeks"]], c.prefs.ttl, (v) => later(act("ttl", { chat: c.chat, seconds: Number(v) })))),
      btn("Mark as unread", () => { d.close(); S.chat = null; drawTalk(); drawList(); quiet(act("unread", { chat: c.chat })); }));
  }
  const leave = async (title, cmd, args, text = "The history will be erased. They will not be told.") => { if (await confirm(title, text, "Remove")) { d.close(); await quiet(act(cmd, args)); } };
  parts.push(h("hr"), h("div", { class: "pair" }, btn("Clear the history", async () => { if (await confirm("Clear the history?", "The history on this device will be erased.", "Clear")) { d.close(); quiet(act("clear", { chat: c.chat })); } }, "danger"),
    group ? btn(c.owner === S.snap.me && !c.closed ? "Close the group" : "Leave the group", () => leave(c.owner === S.snap.me ? "Close the group" : "Leave the group", "group_leave", { id }, "The history on this device will be erased."), "danger")
      : btn("Remove the contact", () => leave("Remove the contact?", "remove", { peer: c.chat, block: false }), "danger")));
  if (!group && c.relation !== "blocked") parts.push(btn("Block", () => leave("Block the contact?", "remove", { peer: c.chat, block: true }), "danger"));
  const d = sheet(c.title, ...parts);
}

// ---- settings ----

async function settings(tab) {
  const save = async (patch) => { await quiet(act("settings", { settings: { ...S.snap.settings, ...patch } }).then(refresh)); drawFoot(); };
  const body = h("div", { class: "sheet" });
  const tabs = {
    Profile: async () => {
      const name = h("input", { maxLength: 64, value: S.snap.settings.name, onchange: () => save({ name: name.value }) });
      return [field("Name", name, "Contacts see this name."), h("hr"), h("h3", {}, "My invite"), await invitePart()];
    },
    Network: async () => {
      const m = maskingChoice(S.snap.settings.masking, S.snap.settings.bridges);
      const go = btn("Apply", () => quiet(busy(go, "Connecting", async () => { await act("masking", m.get()); await refresh(); toast("The way to the network has changed"); })), "primary");
      return [S.net.error && h("div", { class: "code" }, S.net.error), h("h3", {}, "How to reach the network"), m.node, go];
    },
    Privacy: async () => {
      const s = S.snap.settings, a = password(), b = password();
      return [
        toggle("Send read receipts", s.send_read, (v) => save({ send_read: v })), toggle("Show when I am typing", s.send_typing, (v) => save({ send_typing: v })),
        toggle("Remove photo metadata", s.strip_metadata, (v) => save({ strip_metadata: v }), "Place, time and camera are cut out before sending."),
        toggle("Show message text in notifications", s.notify_text, (v) => save({ notify_text: v })), toggle("Accept pictures automatically", s.auto_images, (v) => save({ auto_images: v }), "Only from contacts, up to 5 MB."),
        field("Lock after inactivity", select([[0, "Never"], [5, "5 minutes"], [15, "15 minutes"], [60, "1 hour"]], s.autolock, (v) => save({ autolock: Number(v) })), "You go offline while the profile is locked."), h("hr"), h("h3", {}, "Change the password"),
        h("form", { class: "choices", onsubmit: (e) => { e.preventDefault(); quiet(act("password", { old: a.value, new: b.value }).then(() => { a.value = b.value = ""; toast("The password is changed"); })); } }, h("div", { class: "pair" }, field("Current password", a), field("New password", b)), h("button", { class: "btn" }, "Change the password")),
      ];
    },
    Appearance: async () => {
      const s = S.snap.settings;
      return [field("Theme", select([["auto", "Same as the system"], ["light", "Light"], ["dark", "Dark"]], s.theme, (v) => save({ theme: v }))), toggle("Keep running when the window is closed", s.close_to_tray, (v) => save({ close_to_tray: v }), "Chayka stays in the tray.")];
    },
    Data: async () => [
      h("h3", {}, "Downloads"), h("div", { class: "code" }, S.snap.downloads), btn("Change", () => quiet(act("pick_downloads").then(refresh).then(() => show("Data")))), h("hr"),
      h("h3", {}, "Backup"), h("p", { class: "soft" }, `An encrypted file with your key, contacts and messages. Do not run two copies at once.`), btn("Save a backup", () => quiet(act("backup").then((ok) => ok && toast("The backup is saved")))), h("hr"),
      h("h3", {}, "Erase everything"), h("p", { class: "soft" }, "The key, contacts and messages will be destroyed. Downloaded files stay."), btn("Erase the profile?", wipe, "danger"), h("p", { class: "soft small center" }, `Version ${S.version}`),
    ],
  };
  const nav = h("nav", {}, h("h2", {}, "Settings"), Object.keys(tabs).map((k) => h("button", { type: "button", "data-tab": k, onclick: () => show(k) }, k)));
  async function show(k) {
    nav.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.tab === k));
    body.replaceChildren(h("header", {}, h("h2", {}, k), iconBtn("x", "Close", () => d.close())), ...(await tabs[k]()).filter(Boolean));
    body.scrollTop = 0;
  }
  const d = dialog(h("div", { class: "tabs" }, nav, body), "wide");
  await show(tab);
}

async function wipe() {
  const p = password();
  if (!(await confirm("Erase the profile?", "The key, contacts and messages will be destroyed. Downloaded files stay.", "Erase", field("Password", p)))) return;
  await quiet(act("wipe", { password: p.value }).then(() => { document.querySelectorAll("dialog").forEach((d) => d.remove()); gate(false); }));
}

// ---- events ----

function debounce(f, ms) {
  let id;
  return () => { clearTimeout(id); id = setTimeout(f, ms); };
}

const resync = debounce(async () => {
  if (!S.snap) return;
  try { await refresh(); } catch { return; }
  drawList();
  drawFoot();
  const c = view(S.chat);
  if (!c) return S.chat ? drawTalk() : undefined;
  if (ui.mode !== mode(c)) return drawTalk();
  ui.title.textContent = c.title;
  ui.sub.textContent = status(c);
  ui.talk.querySelector("header .avatar").classList.toggle("on", c.online);
  if (c.prefs.unread) markRead();
}, 60);

const handlers = {
  chats: resync,
  resync: async () => { resync(); if (S.chat) open(S.chat); },
  net: ({ net }) => { S.net = net; if (ui.foot && S.snap) drawFoot(); },
  message: ({ message: m }) => {
    if (m.file && m.file.state !== "active") delete S.progress[m.id];
    if (m.from && S.typing[m.chat]) { delete S.typing[m.chat]; drawTyping(); }
    if (m.chat !== S.chat || !ui.stream) return;
    const i = S.msgs.findIndex((x) => x.id === m.id);
    if (i >= 0) { S.msgs[i] = m; replaceBubble(m); }
    else if (!S.msgs.length || m.seq > S.msgs.at(-1).seq) { S.msgs.push(m); drawStream(!m.from); }
  },
  removed: ({ chat, id }) => { if (chat === S.chat) { S.msgs = S.msgs.filter((m) => m.id !== id); drawStream(); } },
  file: ({ chat, id, got }) => {
    S.progress[id] = { got };
    if (chat !== S.chat) return;
    const m = S.msgs.find((x) => x.id === id);
    if (m) replaceBubble(m);
  },
  typing: ({ chat, from }) => {
    clearTimeout(S.typing[chat]?.timer);
    S.typing[chat] = { from, timer: setTimeout(() => { delete S.typing[chat]; drawTyping(); resync(); }, 6000) };
    drawTyping();
    drawList();
    if (chat === S.chat && !isGroup(chat)) ui.sub.textContent = status(view(chat));
  },
  notify: () => {},
};

let active = Date.now();
for (const e of ["mousemove", "keydown", "mousedown", "wheel"]) addEventListener(e, () => { active = Date.now(); }, { passive: true });
setInterval(() => {
  const limit = S.snap?.settings.autolock;
  if (limit && Date.now() - active > limit * 60000) lock();
}, 5000);
addEventListener("focus", markRead);
addEventListener("keydown", (e) => {
  if (!S.snap || !(e.ctrlKey || e.metaKey)) return;
  if (e.code === "KeyK") { e.preventDefault(); document.querySelector(".search input")?.focus(); }
  if (e.code === "KeyL") { e.preventDefault(); lock(); }
});
addEventListener("dragover", (e) => e.preventDefault());
addEventListener("drop", (e) => e.preventDefault());

function dropping(on) {
  ui.drop?.remove();
  if (on && ui.input) { ui.drop = h("div", { class: "drop" }, "Drop files to send"); ui.talk.append(ui.drop); }
}

(async () => {
  theme("auto");
  await listen("chayka", ({ payload }) => handlers[payload.type]?.(payload));
  await listen("tauri://drag-enter", () => dropping(true));
  await listen("tauri://drag-leave", () => dropping(false));
  await listen("tauri://drag-drop", ({ payload }) => { dropping(false); if (ui.input) sendPaths(payload.paths); });
  const s = await call("status");
  S.version = s.version;
  if (s.open) await enter();
  else gate(s.exists);
})();
