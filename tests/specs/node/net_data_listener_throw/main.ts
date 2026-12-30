// Regression test for https://github.com/denoland/deno/issues/37400
//
// The client keeps writing, so more data is already readable when the 'data'
// listener throws. The reads that follow in the same event loop tick must not
// replace the error it threw, be it with `null` or with a later error.

import net from "node:net";
import { Buffer } from "node:buffer";

let calls = 0;

const server = net.createServer((socket) => {
  socket.on("data", () => {
    throw new Error(`data listener call ${++calls}`);
  });
});

server.listen(0, "127.0.0.1", () => {
  const { port } = server.address() as net.AddressInfo;
  const client = net.connect(port, "127.0.0.1", () => {
    const chunk = Buffer.alloc(64 * 1024);
    const pump = () => {
      while (client.write(chunk));
    };
    client.on("drain", pump);
    pump();
  });
  client.on("error", () => {});
});
