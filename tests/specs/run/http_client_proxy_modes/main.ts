// Copyright 2018-2026 the Deno authors. MIT license.

const options = { hostname: "127.0.0.1", port: 0, onListen() {} };
const origin = Deno.serve(options, () => new Response("origin"));
const proxy = Deno.serve(options, () => new Response("proxy"));

try {
  const proxyUrl = `http://127.0.0.1:${proxy.addr.port}`;
  Deno.env.set("ALL_PROXY", proxyUrl);
  Deno.env.set("HTTP_PROXY", proxyUrl);
  Deno.env.set("NO_PROXY", "");

  const url = `http://127.0.0.1:${origin.addr.port}`;
  for (
    const [label, proxy] of [
      ["default", undefined],
      ["inherit", "inherit"],
      ["disable", "disable"],
      ["explicit", { url: proxyUrl }],
    ] as const
  ) {
    using client = Deno.createHttpClient({ proxy });
    const response = await fetch(url, { client });
    console.log(`${label}: ${await response.text()}`);
  }
} finally {
  await Promise.all([origin.shutdown(), proxy.shutdown()]);
}
