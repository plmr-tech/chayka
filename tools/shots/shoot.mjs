// node tools/shots/shoot.mjs <path to puppeteer-core> <path to Chrome> [output folder]
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [lib, chrome, out = "docs/img"] = process.argv.slice(2);
const puppeteer = (await import(pathToFileURL(path.join(lib, "lib/puppeteer/puppeteer-core.js")))).default;
const ui = path.resolve("ui"), types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2" };
const csp = JSON.parse(fs.readFileSync("app/tauri.conf.json", "utf8")).app.security.csp;
const server = http.createServer((q, r) => {
  const f = path.join(ui, q.url === "/" ? "index.html" : decodeURIComponent(q.url));
  if (!f.startsWith(ui) || !fs.existsSync(f)) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": types[path.extname(f)] ?? "text/plain", "content-security-policy": csp }).end(fs.readFileSync(f));
}).listen(0, "127.0.0.1");
await new Promise((d) => server.once("listening", d));
const browser = await puppeteer.launch({ executablePath: chrome, headless: true });
const mock = fs.readFileSync("tools/shots/mock.js", "utf8");
const problems = [];

async function shot(name, opts, act = async () => {}) {
  const page = await browser.newPage();
  page.on("pageerror", (e) => problems.push(`${name}: ${e.message}`));
  page.on("console", (m) => ["error", "warn"].includes(m.type()) && !m.text().includes("favicon") && !m.text().includes("404") && problems.push(`${name}: ${m.text()}`));
  const { w = 1080, h = 720, ...m } = opts;
  await page.setViewport({ width: w, height: h, deviceScaleFactor: 2 });
  await page.evaluateOnNewDocument(`window.MOCK=${JSON.stringify({ exists: true, open: true, theme: "light", ...m })};${mock}`);
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.waitForSelector(".gate, .shell");
  await page.evaluate(() => document.fonts.ready);
  await act(page);
  await new Promise((d) => setTimeout(d, 250));
  const wide = await page.evaluate(() => [...document.querySelectorAll("*")].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflowX === "visible" && e.clientWidth && !e.classList.contains("msg") && getComputedStyle(e).display !== "inline").map((e) => `${e.tagName}.${e.className}`));
  if (wide.length) problems.push(`${name}: overflow ${[...new Set(wide)].join(", ")}`);
  if (await page.evaluate(() => /\[object|undefined|NaN/.test(document.body.innerText))) problems.push(`${name}: broken text`);
  await page.screenshot({ path: path.join(out, `${name}.png`) });
  await page.close();
}
const pick = (n) => async (p) => { await p.evaluate((n) => document.querySelectorAll(".item")[n].click(), n); await p.waitForSelector(".talk > header"); };
const tab = (k) => async (p) => { await p.evaluate(() => document.querySelector(".side footer .icon").click()); await p.waitForSelector(".tabs nav button"); await p.evaluate((k) => document.querySelector(`[data-tab=${k}]`).click(), k); };

await Promise.all([
  shot("chat-light", {}, pick(0)),
  shot("chat-dark", { theme: "dark" }, pick(0)),
  shot("create", { exists: false, open: false, h: 900 }),
  shot("unlock", { open: false }),
  shot("network", {}, tab("Network")),
  shot("network-dark", { theme: "dark" }, tab("Network")),
  shot("privacy", {}, tab("Privacy")),
  shot("profile", {}, tab("Profile")),
  shot("data", {}, tab("Data")),
  shot("details", {}, async (p) => { await pick(0)(p); await p.click(".who"); await p.waitForSelector("dialog"); }),
  shot("group", { w: 780, h: 540 }, pick(1)),
  shot("request", {}, pick(2)),
  shot("file", {}, async (p) => { await pick(4)(p); await p.waitForFunction(() => document.querySelector("img.photo")?.naturalWidth > 0, { timeout: 5000 }); }),
  shot("empty", {}),
  shot("send", {}, async (p) => {
    await pick(0)(p);
    await p.type(".composer textarea", "Typed <b>text</b> stays text");
    await p.keyboard.press("Enter");
    await p.waitForFunction(() => [...document.querySelectorAll(".text")].some((e) => e.textContent.includes("<b>text</b>")));
    if (await p.evaluate(() => document.querySelector(".composer textarea").value)) problems.push("send: the input was not cleared");
    if (!(await p.evaluate(() => window.calls.some((c) => c.cmd === "send" && c.text.includes("<b>"))))) problems.push("send: nothing was sent");
    await p.evaluate(() => document.querySelector(".msg:last-child .tools button").click());
  }),
]);
await browser.close();
server.close();
console.log(problems.length ? problems.join("\n") : "no problems");
process.exit(problems.length ? 1 : 0);
