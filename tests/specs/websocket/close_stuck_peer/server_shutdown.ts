// `server.shutdown()` must finish when an open socket has a pending write
// that the peer never reads.
import {
  connectStuckClient,
  exitIfStuck,
  LARGE_MESSAGE,
} from "./stuck_peer.ts";

exitIfStuck();
const opened = Promise.withResolvers<void>();
const server = Deno.serve({
  hostname: "127.0.0.1",
  port: 0,
  onListen: () => {},
  handler: (req) => {
    const { socket, response } = Deno.upgradeWebSocket(req);
    socket.onopen = () => {
      socket.send(LARGE_MESSAGE);
      opened.resolve();
    };
    socket.onclose = () => {
      console.log("close");
    };
    return response;
  },
});
await connectStuckClient(server.addr.port);
await opened.promise;
await server.shutdown();
console.log("server finished");
