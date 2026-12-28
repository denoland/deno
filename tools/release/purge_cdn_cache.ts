#!/usr/bin/env -S deno run -A --lock=tools/deno.lock.json
// Copyright 2018-2026 the Deno authors. MIT license.
// deno-lint-ignore-file no-console

// Purges the Cloudflare edge cache for mutable files on dl.deno.land.
//
// The `*-latest.txt` files live at a stable URL but change on every release,
// and the edge caches them for 4 hours. If anything requests one between the
// previous release and the new upload, the edge pins the old version and
// `deno upgrade` keeps handing out the previous release until the TTL expires.
//
// dl.deno.land is a CNAME to dl.deno-cdn.net, so the cache lives in the
// deno-cdn.net zone; CLOUDFLARE_ZONE_ID must be that zone. A purge sent to
// any other zone still reports success but evicts nothing, so after purging
// this re-fetches every URL and fails unless the edge serves the uploaded
// file from a cache entry that is newer than the purge.
//
// Usage: purge_cdn_cache.ts <file>...
//
// Each <file> must also exist in the working directory with the contents
// that were just uploaded.

const BASE_URL = "https://dl.deno.land";

// `deno upgrade` appends `?lsp` when the check comes from the LSP
// (see cli/tools/upgrade.rs). Cloudflare's cache key includes the query
// string, so that variant is a separate entry and needs its own purge.
const LSP_QUERY = "?lsp";

const files = Deno.args;
if (files.length === 0) {
  console.error("Usage: purge_cdn_cache.ts <file>...");
  Deno.exit(1);
}

const zoneId = Deno.env.get("CLOUDFLARE_ZONE_ID");
const apiToken = Deno.env.get("CLOUDFLARE_API_TOKEN");
if (!zoneId || !apiToken) {
  throw new Error(
    "CLOUDFLARE_ZONE_ID and CLOUDFLARE_API_TOKEN must both be set.",
  );
}

// How long to keep re-checking after the purge, since it takes a few seconds
// to reach every data center.
const VERIFY_ATTEMPTS = 12;
const VERIFY_INTERVAL_MS = 5_000;

const entries = files.flatMap((file) => {
  const expected = Deno.readTextFileSync(file);
  const url = `${BASE_URL}/${file}`;
  const urls = file.endsWith("-latest.txt") ? [url, url + LSP_QUERY] : [url];
  return urls.map((url) => ({ url, expected }));
});
const urls = entries.map((entry) => entry.url);

// Make sure this data center has every URL cached before purging, otherwise
// a purge that did nothing would be indistinguishable from one that worked.
// The pause makes those entries clearly older than the purge, beyond the
// slack allowed in checkPurged.
for (const url of urls) {
  await (await fetch(url)).body?.cancel();
}
await new Promise((resolve) => setTimeout(resolve, 10_000));

const purgedAt = Date.now();
console.error("Purging:");
for (const url of urls) {
  console.error("  " + url);
}

const response = await fetch(
  `https://api.cloudflare.com/client/v4/zones/${zoneId}/purge_cache`,
  {
    method: "POST",
    headers: {
      "Authorization": `Bearer ${apiToken}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ files: urls }),
  },
);

const body = await response.text();
if (!response.ok) {
  throw new Error(`Purge failed (HTTP ${response.status}): ${body}`);
}

// Cloudflare reports failures in the body with a 200 status, so the status
// code alone is not enough to tell whether the purge actually happened.
const result = JSON.parse(body);
if (!result.success) {
  throw new Error(`Purge failed: ${body}`);
}

console.error("Purged", urls.length, "URL(s). Verifying...");

for (let attempt = 1;; attempt++) {
  const problems = [];
  for (const { url, expected } of entries) {
    const problem = await checkPurged(url, expected);
    if (problem != null) {
      problems.push(`  ${url}: ${problem}`);
    }
  }
  if (problems.length === 0) {
    break;
  }
  if (attempt === VERIFY_ATTEMPTS) {
    throw new Error(
      "The edge still serves stale content after purging. Is " +
        "CLOUDFLARE_ZONE_ID the zone dl.deno.land is served from?\n" +
        problems.join("\n"),
    );
  }
  console.error(`Not purged yet (attempt ${attempt}):\n${problems.join("\n")}`);
  await new Promise((resolve) => setTimeout(resolve, VERIFY_INTERVAL_MS));
}

console.error("Verified", urls.length, "URL(s).");

async function checkPurged(url: string, expected: string) {
  const response = await fetch(url);
  const body = await response.text();
  if (!response.ok) {
    return `HTTP ${response.status}`;
  }
  if (body !== expected) {
    return `serves ${JSON.stringify(body.slice(0, 40))}, expected ` +
      JSON.stringify(expected.slice(0, 40));
  }
  // A cache entry older than the purge means the purge did not evict it,
  // even if its contents happen to be current.
  const age = Number(response.headers.get("age") ?? 0);
  const secondsSincePurge = (Date.now() - purgedAt) / 1000;
  if (age > secondsSincePurge + 5) {
    return `cached ${age}s ago, before the purge`;
  }
  return undefined;
}
