// Regression test: `net.connect({ onread: { buffer } })` must deliver the
// received bytes through `buffer` when it is backed by a resizable
// ArrayBuffer, including one that JS shrinks after registration.
//
// The native side re-derives the writable window from the live backing store
// on every read, so a shrunk buffer yields smaller reads (never an
// out-of-bounds write) and no data is dropped.

import net from "node:net";
import { Buffer } from "node:buffer";

const PAYLOAD = Buffer.from("0123456789abcdefghijklmnopqrstuvwxyz".repeat(4));

function run(
  rab: ArrayBuffer,
  afterConnect: () => void,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const received: number[] = [];
    const server = net.createServer((sock) => {
      // Send only once the client has (possibly) shrunk its buffer.
      sock.on("data", () => {
        sock.write(PAYLOAD);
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
          buffer: new Uint8Array(rab),
          callback(nread: number, buf: Uint8Array) {
            if (nread > buf.byteLength) {
              reject(new Error(`read ${nread} > view ${buf.byteLength}`));
              return false;
            }
            received.push(...buf.subarray(0, nread));
            return true;
          },
        },
      });
      client.on("error", reject);
      client.on("connect", () => {
        afterConnect();
        client.write("go");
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

// 1. Resizable buffer left untouched.
const untouched = new ArrayBuffer(4096, { maxByteLength: 8192 });
console.log("untouched:", (await run(untouched, () => {})) === expected);

// 2. Resizable buffer shrunk below the payload size after registration.
const shrunk = new ArrayBuffer(4096, { maxByteLength: 8192 });
console.log(
  "shrunk:",
  (await run(shrunk, () => shrunk.resize(7))) === expected,
);
