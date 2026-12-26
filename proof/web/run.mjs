import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { brotliCompressSync, gzipSync } from "node:zlib";
const require = createRequire(process.env.PLAYWRIGHT_FROM);
const { chromium, webkit } = require("playwright-core");
const here = new URL(".", import.meta.url).pathname;
const type = { js: "text/javascript", wasm: "application/wasm", html: "text/html" };
const csp = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'";
const server = createServer((q, r) => {
  const p = q.url === "/" ? "/index.html" : q.url;
  try {
    const b = readFileSync(here + "." + p);
    r.writeHead(200, { "content-type": type[p.split(".").pop()], "content-security-policy": csp });
    r.end(b);
  } catch { r.writeHead(404).end(); }
}).listen(0, "127.0.0.1");
await new Promise((ok) => server.on("listening", ok));
const url = `http://127.0.0.1:${server.address().port}/`;
const wasm = readFileSync(here + "pkg/proof_min_bg.wasm");
console.log(`wasm ${wasm.length} B, gzip ${gzipSync(wasm, { level: 9 }).length} B, brotli ${brotliCompressSync(wasm).length} B`);

const pages = {};
const browsers = [];
for (const [name, kind] of Object.entries({ chromium, webkit })) {
  const b = await kind.launch();
  browsers.push(b);
  const p = await b.newPage();
  p.on("pageerror", (e) => console.log(name, "error", e.message));
  await p.goto(url);
  await p.waitForFunction(() => window.api);
  pages[name] = p;
  console.log(`${name} ${b.version()}: module ready in ${(await p.evaluate(() => window.ready)).toFixed(0)} ms`);
}
const call = (p, f, a) => p.evaluate(([f, a]) => window.api[f](a), [f, a]);
const check = (what, got, want) => {
  console.log(`${got === want ? "ok  " : "FAIL"} ${what}: ${got}`);
  if (got !== want) process.exitCode = 1;
};
{ // browser to browser
  const { chromium: a, webkit: b } = pages;
  await call(a, "start", "a");
  await call(a, "create");
  await call(b, "join", await call(a, "add", await call(b, "start", "b")));
  check("chromium to webkit", await call(b, "read", await call(a, "write", "ping é")), "ping é");
  check("webkit to chromium", await call(a, "read", await call(b, "write", "pong")), "pong");
  for (const [n, p] of Object.entries(pages)) console.log(`${n}: ${(await call(p, "time", 20)).toFixed(1)} ms to write a note`);
}
for (const [name, p] of Object.entries(pages)) { // browser to native
  const kp = await call(p, "start", name);
  const child = spawn(process.env.NATIVE);
  const out = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const line = async () => (await out.next()).value;
  child.stdin.write(kp + "\n");
  await call(p, "join", await line());
  check(`native to ${name}`, await call(p, "read", await line()), "from native");
  child.stdin.write((await call(p, "write", `from ${name}`)) + "\n");
  check(`${name} to native`, await line(), `from ${name}`);
}
for (const b of browsers) await b.close();
server.close();
