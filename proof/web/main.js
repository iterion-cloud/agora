import init, { Device } from "/pkg/proof_min.js";
const t0 = performance.now();
await init();
window.ready = performance.now() - t0;
const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
const bin = (s) => Uint8Array.from(s.match(/../g), (x) => parseInt(x, 16));
let d;
window.api = {
  start: (n) => { d = new Device(n); return hex(d.key_package()); },
  create: () => d.create(),
  add: (k) => hex(d.add(bin(k))),
  join: (w) => d.join(bin(w)),
  write: (t) => hex(d.write(t)),
  read: (m) => d.read(bin(m)),
  time: (n) => { const t = performance.now(); for (let i = 0; i < n; i++) d.write("x".repeat(200)); return (performance.now() - t) / n; },
};
