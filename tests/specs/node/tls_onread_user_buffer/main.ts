// Regression test: `tls.connect({ onread: { buffer } })` must stay memory-safe
// and deliver data correctly when the user buffer's ArrayBuffer is resizable,
// shrunk, or detached after registration.
//
// The TLS read path copies decrypted data straight into the user buffer's
// backing store (`do_emit_read_through_user_buffer`). The native side pins the
// store (detach) and re-derives the writable window from the live store on
// every chunk (resize), so a shrunk buffer yields smaller chunks and a detached
// one never writes into freed memory.

import tls from "node:tls";
import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";

const cert = readFileSync(
  new URL("../../../testdata/tls/localhost.crt", import.meta.url),
);
const key = readFileSync(
  new URL("../../../testdata/tls/localhost.key", import.meta.url),
);

const PAYLOAD = Buffer.from("0123456789abcdefghijklmnopqrstuvwxyz".repeat(64));

// Connects with `buffer` as the onread buffer, runs `afterConnect`, then has
// the server send PAYLOAD. Resolves with the bytes seen through the callback.
function run(
  buffer: Uint8Array,
  afterConnect: () => void,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const received: number[] = [];
    const server = tls.createServer({ key, cert }, (sock) => {
      sock.on("data", () => {
        sock.end(PAYLOAD);
      });
      sock.on("error", () => {});
    });
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address() as { port: number };
      const client = tls.connect({
        host: "127.0.0.1",
        port,
        rejectUnauthorized: false,
        onread: {
          buffer,
          callback(nread: number, buf: Uint8Array) {
            if (nread > buf.byteLength && buf.byteLength !== 0) {
              reject(new Error(`read ${nread} > view ${buf.byteLength}`));
              return false;
            }
            received.push(...buf.subarray(0, nread));
            return true;
          },
        },
      });
      client.on("error", () => {});
      client.on("secureConnect", () => {
        afterConnect();
        client.write("go"); // make the server send AFTER sabotage
      });
      const timer = setTimeout(() => reject(new Error("timed out")), 10000);
      client.on("close", () => {
        clearTimeout(timer);
        server.close(() => resolve(String.fromCharCode(...received)));
      });
    });
  });
}

const expected = PAYLOAD.toString();

// 1. Resizable buffer left untouched: every byte lands in the buffer.
const untouched = new ArrayBuffer(4096, { maxByteLength: 8192 });
console.log(
  "untouched:",
  (await run(new Uint8Array(untouched), () => {})) === expected,
);

// 2. Resizable buffer shrunk after registration: smaller chunks, no data loss.
const shrunk = new ArrayBuffer(4096, { maxByteLength: 8192 });
console.log(
  "shrunk:",
  (await run(new Uint8Array(shrunk), () => shrunk.resize(7))) === expected,
);

// 3. Detached after registration: must not write through a stale pointer.
const detachBuf = new Uint8Array(4096);
await run(detachBuf, () => {
  structuredClone(detachBuf.buffer, { transfer: [detachBuf.buffer] });
});
console.log("detach: ok");
