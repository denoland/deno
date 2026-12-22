// Regression test for the ReadableStream response-body "sink" lifetime.
//
// The write side of a streamed response body is a resource addressed by its own
// id, kept independent of the read side because Deno.serve takes the read side
// out of the resource table (auto_close) while the producer keeps writing.
// Two things must hold:
//   1. A multi-chunk body is delivered intact even though the producer writes
//      to the sink after the http layer has taken ownership of the read side.
//   2. Cancelling the response mid-stream closes the sink while the producer is
//      still pulling; writing to the now-closed sink must be a safe no-op.

const enc = new TextEncoder();
const ac = new AbortController();

const server = Deno.serve(
  { port: 0, onListen() {}, signal: ac.signal },
  (req) => {
    if (new URL(req.url).pathname === "/slow") {
      // Endless producer; the client cancels after the first chunk, which
      // closes the sink while `pull` may still be running.
      const rs = new ReadableStream({
        pull(c) {
          c.enqueue(enc.encode("x".repeat(1000)));
        },
      });
      return new Response(rs);
    }
    const rs = new ReadableStream({
      start(c) {
        for (let i = 0; i < 200; i++) {
          c.enqueue(enc.encode(`chunk${i};`));
        }
        c.close();
      },
    });
    return new Response(rs);
  },
);
const port = (server.addr as Deno.NetAddr).port;

// 1. Full body delivered intact.
const full = await (await fetch(`http://127.0.0.1:${port}/`)).text();
let expected = "";
for (let i = 0; i < 200; i++) {
  expected += `chunk${i};`;
}
console.log("full body intact:", full === expected);

// 2. Cancel mid-stream: read one chunk, then cancel. Must not crash.
const resp = await fetch(`http://127.0.0.1:${port}/slow`);
const reader = resp.body!.getReader();
await reader.read();
await reader.cancel();
console.log("cancel mid-stream ok");

ac.abort();
await server.finished;
console.log("done");
