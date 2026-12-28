// Regression test: the node:net `onread` user buffer must stay memory-safe when
// its ArrayBuffer is detached or resized after registration.
//
// With `onread: { buffer, callback }`, libuv reads incoming data directly into
// `buffer`'s backing store. Retaining only the `Uint8Array` view does not stop
// `structuredClone(ab, { transfer: [ab] })` from freeing that store, nor a
// resizable store from shrinking, after which libuv keeps reading into
// freed/out-of-range memory — a use-after-free write. The native side pins the
// backing store (detach) and re-derives the writable window from the live store
// on every read (resize). Either way the process must survive a read that
// arrives after the buffer has been sabotaged. See `net_onread_resizable_buffer`
// for data-integrity checks on resizable buffers.

import net from "node:net";
import { Buffer } from "node:buffer";

const PAYLOAD = 256 * 1024;

function run(
  makeBuf: () => Uint8Array,
  sabotage: () => void,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const server = net.createServer((sock) => {
      // Send the payload only once the client has sabotaged its buffer.
      sock.on("data", () => {
        sock.write(Buffer.alloc(PAYLOAD, 0x41));
        sock.end();
      });
      sock.on("error", () => {});
    });
    server.listen(0, () => {
      const { port } = server.address() as net.AddressInfo;
      const client = net.connect({
        port,
        host: "127.0.0.1",
        onread: {
          buffer: makeBuf(),
          // Don't touch `buf`: after sabotage it may be detached/resized.
          callback: () => true,
        },
      });
      client.on("error", () => {});
      client.on("connect", () => {
        sabotage();
        client.write("go"); // make the server send AFTER sabotage
      });
      client.on("close", () => server.close(() => resolve()));
      const timer = setTimeout(() => reject(new Error("timed out")), 10000);
      client.on("close", () => clearTimeout(timer));
    });
  });
}

// 1. Detach the onread buffer's ArrayBuffer after connect.
const detachBuf = new Uint8Array(PAYLOAD);
await run(() => detachBuf, () => {
  try {
    structuredClone(detachBuf.buffer, { transfer: [detachBuf.buffer] });
  } catch {
    // already neutered
  }
});
console.log("detach: ok");

// 2. Resizable-ArrayBuffer-backed onread buffer, resized after connect.
const rab = new ArrayBuffer(PAYLOAD, { maxByteLength: PAYLOAD });
const resizableBuf = new Uint8Array(rab);
await run(() => resizableBuf, () => rab.resize(1024));
console.log("resizable: ok");

console.log("done");
