// Copyright 2018-2026 the Deno authors. MIT license.

import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer, get } from "node:http";

const serverState = Promise.withResolvers();
const server = createServer((_request, response) => {
  try {
    response.cork();
    response.cork();
    response.writeHead(200);
    response.uncork();
    const beforeEnd = response.writableCorked;
    response.once("finish", () => {
      response.end((error) => {
        serverState.resolve({ beforeEnd, afterEnd, errorCode: error?.code });
      });
    });
    response.end("ok");
    const afterEnd = response.writableCorked;
  } catch (error) {
    serverState.reject(error);
  }
});

try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const body = new Promise((resolve, reject) => {
    get(
      { host: "127.0.0.1", port: server.address().port, agent: false },
      (res) => {
        const parts = [];
        res.setEncoding("utf8");
        res.on("data", (chunk) => parts.push(chunk));
        res.once("end", () => resolve(parts.join("")));
        res.once("error", reject);
      },
    ).once("error", reject);
  });
  const [state, text] = await Promise.all([serverState.promise, body]);
  assert.equal(text, "ok");
  assert.deepEqual(state, {
    beforeEnd: 1,
    afterEnd: 0,
    errorCode: "ERR_STREAM_ALREADY_FINISHED",
  });
  console.log("response end state matches Node");
} finally {
  server.closeAllConnections();
  server.close();
}
