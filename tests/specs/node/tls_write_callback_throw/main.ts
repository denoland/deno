// Regression test for https://github.com/denoland/deno/issues/37400
//
// Several TLS write completions are delivered in the event loop tick in which
// the first write callback throws. The ones that follow must not replace the
// error it threw, be it with `null` or with a later error.

import tls from "node:tls";
import type { AddressInfo } from "node:net";
import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";

const cert = readFileSync(
  new URL("../../../testdata/tls/localhost.crt", import.meta.url),
);
const key = readFileSync(
  new URL("../../../testdata/tls/localhost.key", import.meta.url),
);

let calls = 0;

const server = tls.createServer({ key, cert }, (socket) => {
  socket.on("error", () => {});
  socket.resume();
});
await new Promise<void>((resolve) => {
  server.listen(0, "127.0.0.1", () => resolve());
});
const { port } = server.address() as AddressInfo;

const clients = await Promise.all(
  Array.from(
    { length: 8 },
    () =>
      new Promise<tls.TLSSocket>((resolve, reject) => {
        const client = tls.connect(
          { port, host: "127.0.0.1", rejectUnauthorized: false },
          () => resolve(client),
        );
        client.on("error", reject);
      }),
  ),
);

for (const client of clients) {
  client.write(Buffer.alloc(1024 * 1024), () => {
    throw new Error(`write callback ${++calls}`);
  });
}
