// Copyright 2018-2026 the Deno authors. All rights reserved. MIT license.

// Regression test: setting the datagram max age and high-water mark
// properties to NaN must throw a RangeError. Previously the check referenced
// the undefined `NumberIsNaN` primordial, which threw a ReferenceError.

import { assertThrows } from "@std/assert";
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
