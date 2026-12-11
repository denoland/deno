// `socket.close()` on a `Deno.upgradeWebSocket` socket must not wait forever
// for a pending write when the peer stops reading.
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
    const { socket, response } = Deno.upgradeWebSocket(req);
    socket.onopen = () => {
      socket.send(LARGE_MESSAGE);
      socket.close();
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
