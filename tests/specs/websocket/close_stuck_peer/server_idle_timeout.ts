// With `idleTimeout`, a socket whose peer stops reading must close, even if
// the ping and the close frame wait behind a pending write.
import {
  connectStuckClient,
  exitIfStuck,
  LARGE_MESSAGE,
} from "./stuck_peer.ts";

exitIfStuck();
const server = Deno.serve({
  hostname: "127.0.0.1",
  port: 0,
  onListen: () => {},
  handler: (req) => {
    const { socket, response } = Deno.upgradeWebSocket(req, {
      idleTimeout: 1,
    });
    socket.onopen = () => {
      socket.send(LARGE_MESSAGE);
    };
    socket.onclose = (e) => {
      console.log("close", e.code, e.wasClean, socket.readyState);
      server.shutdown();
    };
    return response;
  },
});
await connectStuckClient(server.addr.port);
await server.finished;
console.log("server finished");
