// Copyright 2018-2026 the Deno authors. All rights reserved. MIT license.

import { decodeBase64 } from "@std/encoding/base64";
import { assertEquals } from "@std/assert";

const cert = Deno.readTextFileSync("../../../testdata/tls/localhost.crt");
const certHash = await crypto.subtle.digest(
  "SHA-256",
  decodeBase64(cert.split("\n").slice(1, -2).join("")),
);

Deno.test("WebTransport", async () => {
  const server = new Deno.QuicEndpoint({
    hostname: "localhost",
    port: 0,
  });
  const listener = server.listen({
    cert,
    key: Deno.readTextFileSync("../../../testdata/tls/localhost.key"),
    alpnProtocols: ["h3"],
  });

  (async () => {
    for await (const incoming of listener) {
      const conn = await incoming.accept();
      const wt = await Deno.upgradeWebTransport(conn);

      assertEquals(wt.url, `https://localhost:${server.addr.port}/path`);

      wt.ready.then(() => {
        (async () => {
          for await (const bidi of wt.incomingBidirectionalStreams) {
            bidi.readable.pipeTo(bidi.writable).catch(() => {});
          }
        })();

        (async () => {
          for await (const stream of wt.incomingUnidirectionalStreams) {
            const out = await wt.createUnidirectionalStream();
            stream.pipeTo(out).catch(() => {});
          }
        })();

        wt.datagrams.readable.pipeTo(wt.datagrams.writable);
      });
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

  await client.ready.then(async () => {
    const bi = await client.createBidirectionalStream();

    {
      const writer = bi.writable.getWriter();
      await writer.write(new Uint8Array([1, 0, 1, 0]));
      writer.releaseLock();
    }

    {
      const reader = bi.readable.getReader();
      assertEquals(await reader.read(), {
        value: new Uint8Array([1, 0, 1, 0]),
        done: false,
      });
      reader.releaseLock();
    }

    {
      const uni = await client.createUnidirectionalStream();
      const writer = uni.getWriter();
      await writer.write(new Uint8Array([0, 2, 0, 2]));
      writer.releaseLock();
    }

    {
      const uni =
        (await client.incomingUnidirectionalStreams.getReader().read()).value;
      const reader = uni!.getReader();
      assertEquals(await reader.read(), {
        value: new Uint8Array([0, 2, 0, 2]),
        done: false,
      });
      reader.releaseLock();
    }

    await client.datagrams.writable.getWriter().write(
      new Uint8Array([3, 0, 3, 0]),
    );
    assertEquals(await client.datagrams.readable.getReader().read(), {
      value: new Uint8Array([3, 0, 3, 0]),
      done: false,
    });

    client.close();
    server.close();
  });
});

Deno.test("WebTransport ignores overridden URL toString", async () => {
  const server = new Deno.QuicEndpoint({
    hostname: "localhost",
    port: 0,
  });
  const listener = server.listen({
    cert,
    key: Deno.readTextFileSync("../../../testdata/tls/localhost.key"),
    alpnProtocols: ["h3"],
  });
  const expectedUrl = `https://localhost:${server.addr.port}/path`;

  const serverDone = (async () => {
    for await (const incoming of listener) {
      const conn = await incoming.accept();
      const wt = await Deno.upgradeWebTransport(conn);
      await wt.ready;
      assertEquals(wt.url, expectedUrl);
      return;
    }
  })();

  const originalToString = URL.prototype.toString;
  URL.prototype.toString = () => "not a url";
  try {
    const client = new WebTransport(expectedUrl, {
      serverCertificateHashes: [{
        algorithm: "sha-256",
        value: certHash,
      }],
    });
    await client.ready;
    client.close();
    await serverDone;
  } finally {
    URL.prototype.toString = originalToString;
    server.close();
  }
});

Deno.test("WebTransport uses primordial Promise.withResolvers", async () => {
  const server = new Deno.QuicEndpoint({
    hostname: "localhost",
    port: 0,
  });
  const listener = server.listen({
    cert,
    key: Deno.readTextFileSync("../../../testdata/tls/localhost.key"),
    alpnProtocols: ["h3"],
  });
  const expectedUrl = `https://localhost:${server.addr.port}/path`;

  const serverDone = (async () => {
    for await (const incoming of listener) {
      const conn = await incoming.accept();
      const wt = await Deno.upgradeWebTransport(conn);
      await wt.ready;
      return;
    }
  })();

  const originalWithResolvers = Promise.withResolvers;
  let globalCalls = 0;

  try {
    Promise.withResolvers = () => {
      globalCalls++;
      throw new Error("mutable global Promise.withResolvers was called");
    };

    const client = new WebTransport(expectedUrl, {
      serverCertificateHashes: [{
        algorithm: "sha-256",
        value: certHash,
      }],
    });
    const reader = client.datagrams.readable.getReader();
    const pendingRead = reader.read();
    pendingRead.catch(() => {});

    Promise.withResolvers = originalWithResolvers;

    await client.ready;
    client.close();
    await client.closed.catch(() => {});
    await pendingRead;
    await serverDone;

    assertEquals(globalCalls, 0);
  } finally {
    Promise.withResolvers = originalWithResolvers;
    server.close();
  }
});
