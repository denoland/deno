// `WebSocket.close()` must not wait forever for a pending write when the
// peer stops reading.
import { exitIfStuck, LARGE_MESSAGE, listenStuckServer } from "./stuck_peer.ts";

exitIfStuck();
const { port, conn } = listenStuckServer();
const ws = new WebSocket(`ws://127.0.0.1:${port}`);
ws.onopen = () => {
  ws.send(LARGE_MESSAGE);
  ws.close();
};
ws.onclose = (e) => {
  console.log("close", e.code, e.wasClean, ws.readyState);
};
await conn;
