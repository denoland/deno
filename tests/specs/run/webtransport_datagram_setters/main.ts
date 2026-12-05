// Copyright 2018-2026 the Deno authors. All rights reserved. MIT license.

// Regression test: setting the datagram max age and high-water mark
// properties to NaN must throw a RangeError. Previously the check referenced
// the undefined `NumberIsNaN` primordial, which threw a ReferenceError.
//
// Likewise, a BYOB read from the datagram readable stream must succeed.
// Previously it referenced the undefined `TypedArrayPrototypeGetLength`
// primordial, which threw a ReferenceError.

import { assertEquals, assertThrows } from "@std/assert";
import { decodeBase64 } from "@std/encoding/base64";

const cert = Deno.readTextFileSync("../../../testdata/tls/localhost.crt");
const key = Deno.readTextFileSync("../../../testdata/tls/localhost.key");
const certHash = await crypto.subtle.digest(
  "SHA-256",
  decodeBase64(cert.split("\n").slice(1, -2).join("")),
);

Deno.test("datagram setters reject NaN with RangeError", async () => {
  const server = new Deno.QuicEndpoint({
    hostname: "localhost",
    port: 0,
  });
  const listener = server.listen({
    cert,
    key,
    alpnProtocols: ["h3"],
  });

  (async () => {
    for await (const incoming of listener) {
      const conn = await incoming.accept();
      await Deno.upgradeWebTransport(conn);
    }
  })();

  const client = new WebTransport(
    `https://localhost:${server.addr.port}/path`,
    {
      serverCertificateHashes: [{
        algorithm: "sha-256",
        value: certHash,
      }],
    },
  );
  await client.ready;

  const datagrams = client.datagrams;
  assertThrows(
    () => {
      datagrams.incomingMaxAge = NaN;
    },
    RangeError,
    "incomingMaxAge cannot be negative",
  );
  assertThrows(
    () => {
      datagrams.outgoingMaxAge = NaN;
    },
    RangeError,
    "outgoingMaxAge cannot be negative",
  );
  assertThrows(
    () => {
      datagrams.incomingHighWaterMark = NaN;
    },
    RangeError,
    "incomingHighWaterMark cannot be negative",
  );
  assertThrows(
    () => {
      datagrams.outgoingHighWaterMark = NaN;
    },
    RangeError,
    "outgoingHighWaterMark cannot be negative",
  );

  client.close();
  server.close();
});

Deno.test("datagram readable supports BYOB reads", async () => {
  const server = new Deno.QuicEndpoint({
    hostname: "localhost",
    port: 0,
  });
  const listener = server.listen({
    cert,
    key,
    alpnProtocols: ["h3"],
  });

  let done = false;
  const serverDone = (async () => {
    for await (const incoming of listener) {
      const conn = await incoming.accept();
      const wt = await Deno.upgradeWebTransport(conn);
      await wt.ready;
      const writer = wt.datagrams.writable.getWriter();
      // Datagrams are unreliable, so keep sending until the client has read.
      while (!done) {
        await writer.write(new Uint8Array([1, 2, 3]));
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
      break;
    }
  })();

  const client = new WebTransport(
    `https://localhost:${server.addr.port}/path`,
    {
      serverCertificateHashes: [{
        algorithm: "sha-256",
        value: certHash,
      }],
    },
  );
  await client.ready;

  const reader = client.datagrams.readable.getReader({ mode: "byob" });
  const { value } = await reader.read(new Uint8Array(16));
  assertEquals(Array.from(value!), [1, 2, 3]);

  done = true;
  await serverDone;
  client.close();
  server.close();
});
