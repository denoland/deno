// Copyright 2018-2026 the Deno authors. MIT license.

import { strictEqual } from "node:assert/strict";
import net from "node:net";
import { setImmediate } from "node:timers/promises";
import tls from "node:tls";

declare const gc: () => void;

async function collect() {
  for (let i = 0; i < 10; i++) {
    await setImmediate();
    gc();
  }
}

// Reserve and immediately release an ephemeral port so connect() gets ECONNREFUSED.
const port = await new Promise<number>((resolve, reject) => {
  const srv = net.createServer();
  srv.on("error", reject);
  srv.listen(0, "127.0.0.1", () => {
    const addr = srv.address();
    if (!addr || typeof addr === "string") {
      reject(new Error("expected TCP address"));
      return;
    }
    const p = addr.port;
    srv.close(() => resolve(p));
  });
});

// 1. Refused TLS connections (ECONNREFUSED before start()).
async function testRefusedConnections() {
  const refs: WeakRef<object>[] = [];
  for (let i = 0; i < 20; i++) {
    await new Promise<void>((resolve) => {
      const socket = tls.connect({ port, host: "127.0.0.1" });
      refs.push(new WeakRef(socket));
      // deno-lint-ignore no-explicit-any
      const handle = (socket as any)._handle;
      if (handle) {
        refs.push(new WeakRef(handle));
      }
      socket.on("error", () => {});
      socket.on("close", () => resolve());
    });
  }
  return refs;
}

const refusedRefs = await testRefusedConnections();
await collect();
strictEqual(
  refusedRefs.filter((r) => r.deref() !== undefined).length,
  0,
  "refused TLSSocket / TLSWrap instances were retained after GC",
);

// 2. Immediate destroy() before TCP connect completes.
async function testImmediateDestroy() {
  const refs: WeakRef<object>[] = [];
  for (let i = 0; i < 20; i++) {
    await new Promise<void>((resolve) => {
      const socket = tls.connect({ port, host: "127.0.0.1" });
      refs.push(new WeakRef(socket));
      // deno-lint-ignore no-explicit-any
      const handle = (socket as any)._handle;
      if (handle) {
        refs.push(new WeakRef(handle));
      }
      socket.on("error", () => {});
      socket.on("close", () => resolve());
      socket.destroy();
    });
  }
  return refs;
}

const destroyedRefs = await testImmediateDestroy();
await collect();
strictEqual(
  destroyedRefs.filter((r) => r.deref() !== undefined).length,
  0,
  "destroyed TLSSocket / TLSWrap instances were retained after GC",
);

// 3. Refused TLS connections with onread.buffer (UserBuffer retention).
async function testRefusedWithUserBuffer() {
  const refs: WeakRef<object>[] = [];
  for (let i = 0; i < 10; i++) {
    await new Promise<void>((resolve) => {
      const buf = new Uint8Array(1024);
      const socket = tls.connect({
        port,
        host: "127.0.0.1",
        onread: {
          buffer: buf,
          callback() {
            return true;
          },
        },
      });
      refs.push(new WeakRef(socket), new WeakRef(buf));
      socket.on("error", () => {});
      socket.on("close", () => resolve());
    });
  }
  return refs;
}

const userBufRefs = await testRefusedWithUserBuffer();
await collect();
strictEqual(
  userBufRefs.filter((r) => r.deref() !== undefined).length,
  0,
  "refused TLSSocket / user buffer instances were retained after GC",
);
