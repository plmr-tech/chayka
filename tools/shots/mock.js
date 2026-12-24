// Stands in for the Rust side so that the interface can be opened in a plain browser.
(() => {
  const A = "z7k4q2mzv0", id = (s) => (s + "abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuvwxyz").slice(0, 55) + "d";
  const me = id("chaykame"), mira = id("mira"), leo = id("leo"), nina = id("nina"), stranger = id("stranger"), g = "g:00112233445566778899aabbccddeeff";
  const now = Date.now(), min = 60000;
  let seq = 0;
  const msg = (chat, from, ago, text, x = {}) => ({ id: String(++seq).padStart(32, "0"), chat, from, seq, sent: now - ago * min, received: from ? now - ago * min + 900 : null, text, reply: null, file: null, edited: false, deleted: false, expires: null, reactions: {}, receipts: from ? {} : { [chat]: { delivered: now - ago * min + 1400, read: now - ago * min + 9000 } }, ...x });
  const file = (name, size, state) => ({ id: "f".repeat(32), name, size, hash: [], state, path: null, stripped: false, got: 0 });
  const M = {};
  const push = (m) => ((M[m.chat] ??= []).push(m), m);
  push(msg(mira, mira, 1500, "Did the keys match on your side?"));
  push(msg(mira, null, 1498, "Yes, all eight groups. Marked you as verified."));
  push(msg(mira, mira, 42, "Sending the draft. Location is stripped from the photos now, I checked."));
  const f = push(msg(mira, mira, 41, "", { file: file("draft-chapter-4.pdf", 4812000, "done") }));
  const q = push(msg(mira, null, 38, "Got it. The second table is much clearer.", { reply: f.id, reactions: { [mira]: "❤️" } }));
  push(msg(mira, mira, 6, "Then I will finish the last part tonight: https://example.org/notes"));
  push(msg(mira, null, 2, "Take your time. I will read it on the train tomorrow.", { edited: true, receipts: { [mira]: { delivered: now - 100000, read: null } } }));
  push(msg(g, leo, 90, "Tickets are booked for the 14th."));
  push(msg(g, nina, 70, "Great, I will bring the projector.", { reactions: { [leo]: "👍", [me]: "👍" } }));
  push(msg(leo, null, 300, "Call me when you land", { receipts: { [leo]: { delivered: null, read: null } } }));
  push(msg(nina, nina, 2900, "", { file: file("backup.tar.zst", 734003200, "active") }));
  push(msg(nina, nina, 2890, "From the roof", { file: file("roof.png", 8383, "done") }));
  const prefs = (x) => ({ muted: false, unread: 0, read_seq: 0, ttl: 0, ...x });
  const peer = (chat, title, x = {}) => ({ chat, title, name: title, relation: "contact", online: false, verified: false, note: "", last_seen: now - 300 * min, prefs: prefs(), last: M[chat]?.at(-1) ?? null, members: [], owner: null, joined: true, closed: false, ...x });
  const N = { mira: "Mira", leo: "Leo", nina: "Nina" };
  const settings = { name: "Alex", pass: "", theme: window.MOCK.theme, masking: "snowflake", bridges: "", downloads: null, auto_images: false, send_read: true, send_typing: true, strip_metadata: true, notify_text: false, autolock: 15, close_to_tray: true };
  const chats = [
    peer(mira, N.mira, { online: true, verified: true }),
    { ...peer(g, "Conference"), relation: null, online: true, prefs: prefs({ unread: 2 }), members: [{ id: me, name: settings.name }, { id: leo, name: N.leo }, { id: nina, name: N.nina }], owner: me },
    peer(stranger, "Sam", { relation: "incoming", note: "Hi, we met at the workshop", prefs: prefs({ unread: 1 }) }),
    peer(leo, N.leo), peer(nina, N.nina, { prefs: prefs({ muted: true, unread: 4 }) }),
  ];
  window.calls = [];
  const on = {};
  window.fire = (p) => on.chayka({ payload: p });
  const api = {
    status: () => ({ exists: window.MOCK.exists, open: window.MOCK.open, net: { state: "online" }, version: "0.1.0" }),
    snapshot: () => ({ me, invite: `chayka:${me}-k3m9x2qafw7tn5rb`, settings, downloads: "C:\\Users\\alex\\Downloads\\Chayka", chats }),
    messages: ({ chat, before, limit }) => (M[chat] || []).filter((m) => !before || m.seq < before).slice(-limit),
    search: ({ query }) => Object.values(M).flat().filter((m) => m.text.toLowerCase().includes(query.toLowerCase())),
    safety_code: () => "482913 007251 639904 118273 560042 771396 204418 935067",
    qr: () => { const width = 45, r = (x, y, a, b) => { const d = Math.max(Math.abs(x - a), Math.abs(y - b)); return d < 5 ? (d === 3 || d < 2 ? 1 : 2) : 0; }; return { width, dark: Array.from({ length: width * width }, (_, i) => { const x = i % width, y = (i / width) | 0, k = r(x, y, 3, 3) || r(x, y, 41, 3) || r(x, y, 3, 41); return k ? k === 1 : ((x * 7919 + y * 104729 + x * y * 31) >> 3) % 2 === 0; }) }; },
    send: ({ chat, text, reply }) => { const m = push(msg(chat, null, 0, text, { reply, receipts: { [chat]: { delivered: null, read: null } } })); setTimeout(() => window.fire({ type: "message", message: m })); return m; },
  };
  window.__TAURI__ = { core: { invoke: async (c, { request } = {}) => { if (c === "preview") return new Promise((d) => { const v = Object.assign(document.createElement("canvas"), { width: 480, height: 320 }), x = v.getContext("2d"); x.fillStyle = "#c98a5e"; x.fillRect(0, 0, 480, 320); v.toBlob((b) => d(b.arrayBuffer())); }); window.calls.push(request); return structuredClone(api[request.cmd]?.(request) ?? null); } }, event: { listen: async (n, f) => { on[n] = f; } } };
})();
