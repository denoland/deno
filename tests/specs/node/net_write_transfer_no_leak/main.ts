// Regression test: a queued (async) node:net write must not leak freed heap
// to the peer when the written Buffer's ArrayBuffer is detached right after
// the write is queued.
//
// The write side zero-copies the Buffer's backing store into the pending
// iovec. JS-side `req.buffer = data` retention keeps the view alive but does
// not stop `structuredClone(ab, { transfer: [ab] })` from detaching the
// ArrayBuffer and freeing/reusing the backing store while the write is still
// in flight. The native side must retain the backing store itself so the peer
// receives the original bytes, not reused heap.

import net from "node:net";
import { Buffer } from "node:buffer";

// Large enough that the write does not fully drain synchronously and is
// queued async — the window the detached backing store would have leaked in.
const SIZE = 2 * 1024 * 1024;
const FILL = 0x5a;

const server = net.createServer((sock) => {
  const chunks: Buffer[] = [];
  sock.on("data", (d) => chunks.push(d));
  sock.on("end", () => {
    const all = Buffer.concat(chunks);
    const bad = all.findIndex((b) => b !== FILL);
    sock.end(
      JSON.stringify({ len: all.length, bad, byte: bad >= 0 ? all[bad] : 0 }),
    );
  });
});
await new Promise<void>((r) => server.listen(0, () => r()));
const { port } = server.address() as net.AddressInfo;

const client = net.connect(port, "127.0.0.1");
await new Promise<void>((r) => client.once("connect", () => r()));

const payload = Buffer.alloc(SIZE, FILL);
client.write(payload);
client.end();
// Detach the backing store right after queueing the write, then churn the
// heap to reclaim any freed region.
try {
  structuredClone(payload.buffer, { transfer: [payload.buffer] });
} catch {
  // Already neutered; nothing to do.
}
for (let i = 0; i < 40; i++) new Uint8Array(SIZE / 4).fill(0x11);

const reply = await new Promise<string>((resolve) => {
  const parts: Buffer[] = [];
  client.on("data", (d) => parts.push(d));
  client.on("end", () => resolve(Buffer.concat(parts).toString()));
});
await new Promise<void>((r) => server.close(() => r()));

const res = JSON.parse(reply);
if (res.len !== SIZE) {
  throw new Error(`length ${res.len} != ${SIZE}`);
}
if (res.bad !== -1) {
  throw new Error(`corruption at ${res.bad}: 0x${res.byte.toString(16)}`);
}
console.log("ok");
