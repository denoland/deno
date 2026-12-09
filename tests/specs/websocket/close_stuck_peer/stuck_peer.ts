// Helpers for a WebSocket peer that completes the handshake and then stops
// reading. The TCP send buffer of the other side then fills up, and each
// write on that side stays pending.

const enc = new TextEncoder();
const dec = new TextDecoder();
const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

// A large message fills the TCP send buffer of the sender.
export const LARGE_MESSAGE = new Uint8Array(64 * 1024 * 1024);

// Stop the process if it does not exit in time. The timer does not keep the
// process alive.
export function exitIfStuck(seconds = 10) {
  const timer = setTimeout(() => {
    console.log("process is stuck");
    Deno.exit(1);
  }, seconds * 1000);
  Deno.unrefTimer(timer);
}

// Listen for one WebSocket client. Complete the handshake, then never read.
export function listenStuckServer() {
  const listener = Deno.listen({ hostname: "127.0.0.1", port: 0 });
  const { port } = listener.addr as Deno.NetAddr;
  const conn = (async () => {
    const conn = await listener.accept();
    listener.close();
    const buf = new Uint8Array(4096);
    const n = (await conn.read(buf))!;
    const key = dec.decode(buf.subarray(0, n))
      .match(/sec-websocket-key: (.*)\r\n/i)![1].trim();
    const digest = await crypto.subtle.digest("SHA-1", enc.encode(key + GUID));
    const accept = btoa(String.fromCharCode(...new Uint8Array(digest)));
    await conn.write(enc.encode(
      "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n" +
        "Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + "\r\n\r\n",
    ));
    return conn;
  })();
  return { port, conn };
}

// Connect to a WebSocket server. Complete the handshake, then never read.
export async function connectStuckClient(port: number) {
  const conn = await Deno.connect({ hostname: "127.0.0.1", port });
  await conn.write(enc.encode(
    "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n" +
      "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n" +
      "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
  ));
  const buf = new Uint8Array(4096);
  let response = "";
  while (!response.includes("\r\n\r\n")) {
    const n = await conn.read(buf);
    if (n === null) throw new Error("connection closed during handshake");
    response += dec.decode(buf.subarray(0, n));
  }
  if (!response.startsWith("HTTP/1.1 101")) {
    throw new Error("unexpected handshake response: " + response);
  }
  return conn;
}
