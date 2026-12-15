import http from "node:http";
import net from "node:net";

const bodySize = 4 * 1024 * 1024;
const body = Buffer.alloc(bodySize, 0x61);
const events = new Set();
const chunks = [];

const timeout = setTimeout(() => {
  console.log("timed out waiting for the response");
  process.exit(1);
}, 10_000);

const server = http.createServer((req, res) => {
  req.on("aborted", () => events.add("request aborted"));
  req.on("error", (error) => events.add(`request error ${error.code}`));
  res.on("close", () => {
    events.add(`response finished ${res.writableFinished}`);
  });
  res.writeHead(200, { "content-length": bodySize });
  res.end(body);
});

server.listen(0, "127.0.0.1", () => {
  const { port } = server.address();
  const client = net.connect(port, "127.0.0.1", () => {
    client.end("GET / HTTP/1.1\r\nHost: x\r\n\r\n");
  });
  client.on("data", (chunk) => {
    chunks.push(chunk);
  });
  client.on("close", () => {
    server.close(() => {
      clearTimeout(timeout);
      const response = Buffer.concat(chunks);
      const headerEnd = response.indexOf("\r\n\r\n");
      const responseBody = headerEnd === -1
        ? Buffer.alloc(0)
        : response.subarray(headerEnd + 4);
      console.log(JSON.stringify({
        wholeBody: responseBody.equals(body),
        events: [...events].sort(),
      }));
    });
  });
});
