// Copyright 2018-2027 the Deno authors. MIT license.

import { strictEqual, throws } from "node:assert/strict";
import { Duplex } from "node:stream";
import { setImmediate } from "node:timers/promises";
import { TLSSocket } from "node:tls";

declare const gc: () => void;

// Obtain the native constructor without opening a network connection.
const socket = new TLSSocket(
  new Duplex({
    read() {},
    write(_chunk, _encoding, callback) {
      callback();
    },
  }),
);
// deno-lint-ignore no-explicit-any
const TLSWrap = (socket as any)._handle.constructor;
socket.destroy();
await setImmediate();

const pipe = Deno.args[0] === "pipe";
// deno-lint-ignore no-explicit-any
const binding = (process as any).binding(pipe ? "pipe_wrap" : "tcp_wrap");
const Transport = pipe ? binding.Pipe : binding.TCP;
const wrap = new TLSWrap(0, 0);
strictEqual(wrap.initClientTls("localhost", { rejectUnauthorized: false }), 0);
wrap.setHandle(wrap);

const attach = (handle: object) =>
  pipe ? wrap.attachPipe(handle) : wrap.attach(handle);
throws(() => attach({}), TypeError);

async function collect() {
  for (let i = 0; i < 10; i++) {
    await setImmediate();
    gc();
  }
}

function attachClosedTransport() {
  const handle = new Transport(0);
  const weak = new WeakRef(handle);
  strictEqual(attach(handle), 0);
  handle.close();
  return weak;
}

const weak = attachClosedTransport();
await collect();
strictEqual(weak.deref() !== undefined, true, "attached handle was collected");

// Exercise encrypted output after close and GC, as in the original UAF.
strictEqual(wrap.start(), 0);
wrap.destroySsl();

// Reattaching must retain the new transport and release the previous one.
const replacement = attachClosedTransport();
await collect();
strictEqual(weak.deref(), undefined, "replaced handle was retained");
strictEqual(replacement.deref() !== undefined, true);

// Switching to JS-backed I/O must also release the native transport.
strictEqual(wrap.attachJsStream(), 0);
await collect();
strictEqual(replacement.deref(), undefined, "detached handle was retained");

// A transport -> TLS -> transport cycle must not become a permanent GC root.
function attachCycle() {
  const tls = new TLSWrap(0, 0);
  const handle = new Transport(0);
  strictEqual(pipe ? tls.attachPipe(handle) : tls.attach(handle), 0);
  handle.owner = tls;
  handle.close();
  return [new WeakRef(tls), new WeakRef(handle)];
}
const cycle = attachCycle();
await collect();
for (const ref of cycle) {
  strictEqual(ref.deref(), undefined, "attachment cycle was retained");
}
