// Regression test: a queued (async) node:net write must not leak freed/moved
// heap to the peer when the written Buffer's ArrayBuffer is detached or resized
// right after the write is queued.
//
// The write side zero-copies each Buffer chunk's backing store into the pending
// iovec. JS-side `req.buffer = data` retention keeps the view alive but does not
// stop `structuredClone(ab, { transfer: [ab] })` (detach) or `ab.resize(...)`
// (move) from freeing/relocating the backing store while the write is in
// flight. The native side must pin the backing store (or copy a resizable one)
// so the peer receives the original bytes, not reused heap. This exercises all
// three write paths: single buffer (write_buffer), corked multi-write (writev),
// and a resizable-ArrayBuffer-backed buffer (the copy fallback).

import net from "node:net";
import { Buffer } from "node:buffer";

// Large enough that the write does not fully drain synchronously and is queued
// async — the window the freed/moved backing store would have leaked in.
const SIZE = 2 * 1024 * 1024;

function churnHeap() {
  // Encourage the allocator to reuse any freed region.
  for (let i = 0; i < 40; i++) new Uint8Array(SIZE / 4).fill(0x11);
}

// Runs one case against a fresh connection and returns the server's verdict.
function runCase(
  port: number,
  write: (client: net.Socket) => void,
): Promise<{ len: number; bad: number; byte: number }> {
  return new Promise((resolve, reject) => {
    const client = net.connect(port, "127.0.0.1");
    client.once("error", reject);
    client.once("connect", () => {
      write(client);
      client.end();
      const parts: Buffer[] = [];
      client.on("data", (d) => parts.push(d));
      client.on(
        "end",
        () => resolve(JSON.parse(Buffer.concat(parts).toString())),
      );
    });
  });
}

const server = net.createServer((sock) => {
  const chunks: Buffer[] = [];
  sock.on("data", (d) => chunks.push(d));
  sock.on("end", () => {
    const all = Buffer.concat(chunks);
    // The first byte written is the expected fill for the whole payload.
    const expected = all.length > 0 ? all[0] : 0;
    const bad = all.findIndex((b) => b !== expected);
    sock.end(
      JSON.stringify({ len: all.length, bad, byte: bad >= 0 ? all[bad] : 0 }),
    );
  });
});
await new Promise<void>((r) => server.listen(0, () => r()));
const { port } = server.address() as net.AddressInfo;

function check(name: string, expectedLen: number, res: {
  len: number;
  bad: number;
  byte: number;
}) {
  if (res.len !== expectedLen) {
    throw new Error(`${name}: length ${res.len} != ${expectedLen}`);
  }
  if (res.bad !== -1) {
    throw new Error(
      `${name}: corruption at ${res.bad}: 0x${res.byte.toString(16)}`,
    );
  }
  console.log(`${name}: ok`);
}

// 1. Single buffer (write_buffer): detach the ArrayBuffer right after queueing.
{
  const payload = Buffer.alloc(SIZE, 0x5a);
  const res = await runCase(port, (client) => {
    client.write(payload);
    try {
      structuredClone(payload.buffer, { transfer: [payload.buffer] });
    } catch { /* already neutered */ }
    churnHeap();
  });
  check("write_buffer", SIZE, res);
}

// 2. Corked multi-write (writev): detach every chunk's ArrayBuffer.
{
  const a = Buffer.alloc(SIZE / 2, 0x3c);
  const b = Buffer.alloc(SIZE / 2, 0x3c);
  const res = await runCase(port, (client) => {
    client.cork();
    client.write(a);
    client.write(b);
    client.uncork();
    for (const p of [a, b]) {
      try {
        structuredClone(p.buffer, { transfer: [p.buffer] });
      } catch { /* already neutered */ }
    }
    churnHeap();
  });
  check("writev", SIZE, res);
}

// 3. Resizable-ArrayBuffer-backed buffer: resize (move/shrink) after queueing.
{
  const ab = new ArrayBuffer(SIZE, { maxByteLength: SIZE });
  const payload = Buffer.from(ab);
  payload.fill(0x27);
  const res = await runCase(port, (client) => {
    client.write(payload);
    ab.resize(1024); // relocate/shrink the backing store
    churnHeap();
  });
  check("resizable", SIZE, res);
}

await new Promise<void>((r) => server.close(() => r()));
console.log("done");
