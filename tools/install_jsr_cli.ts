#!/usr/bin/env -S deno run --allow-read --allow-write --allow-net
// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-console

const VERSION = "0.16.1";
const CHECKSUMS: Record<string, string> = {
  "aarch64-apple-darwin":
    "d7abf3b3094bc16dd4e0abd312e8335761d7976634d6529c996d2f4b8b497bb5",
  "aarch64-pc-windows-msvc":
    "9c9542fb5aad0963973af3504412702c08b8622df0fd881dcf43f37eeac4a9eb",
  "aarch64-unknown-linux-gnu":
    "91c38ca2a4700029b8e16d497b7d0b05a124a5c50368b46668bccd1c9d287886",
  "aarch64-unknown-linux-musl":
    "5ae8a3c227dee15df66a3cfc9b8464cb0617435e75864be09dad92670d2bd156",
  "x86_64-apple-darwin":
    "892aa367a4001bdb0144652941b8753d1e208711eb78b918dd14433b79ae0d78",
  "x86_64-pc-windows-msvc":
    "7916db976a57840a94bd8a071e1c77adb7965c1b9c338ffc866ef422bfb3e574",
  "x86_64-unknown-linux-gnu":
    "e04a13e271d1aa26f04597433cf60ac2ab868cb1fb79c921d85225643ef63d82",
  "x86_64-unknown-linux-musl":
    "2f255bc1c0ee745c78899382a96265c19ac7f02b756b1fd6babdbe0c99278326",
};

const target = Deno.build.target;
const checksum = CHECKSUMS[target];
if (!checksum) {
  throw new Error(`No jsr CLI build for ${target}`);
}

const dir = new URL("../target/jsr-cli/", import.meta.url);
const binName = Deno.build.os === "windows" ? "jsr.exe" : "jsr";
const binPath = new URL(binName, dir);
const versionPath = new URL("version", dir);

try {
  if (Deno.readTextFileSync(versionPath) === VERSION) {
    Deno.exit(0);
  }
} catch {
  // not installed yet
}

const url =
  `https://github.com/jsr-io/cli/releases/download/v${VERSION}/jsr-${target}.zip`;
console.error(`Downloading ${url}`);
const response = await fetch(url);
if (!response.ok) {
  throw new Error(`Failed downloading ${url}: ${response.status}`);
}
const zip = new Uint8Array(await response.arrayBuffer());

const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", zip));
const actual = Array.from(digest, (b) => b.toString(16).padStart(2, "0"))
  .join("");
if (actual !== checksum) {
  throw new Error(`Checksum mismatch for ${url}: ${actual}`);
}

Deno.mkdirSync(dir, { recursive: true });
Deno.writeFileSync(binPath, await extract(zip, binName), { mode: 0o755 });
Deno.writeTextFileSync(versionPath, VERSION);
console.error(`Installed jsr ${VERSION} to ${binPath.pathname}`);

async function extract(
  zip: Uint8Array<ArrayBuffer>,
  name: string,
): Promise<Uint8Array> {
  const view = new DataView(zip.buffer, zip.byteOffset, zip.byteLength);
  let eocd = zip.length - 22;
  while (eocd >= 0 && view.getUint32(eocd, true) !== 0x06054b50) {
    eocd--;
  }
  if (eocd < 0) {
    throw new Error("Invalid zip file");
  }
  const count = view.getUint16(eocd + 10, true);
  let offset = view.getUint32(eocd + 16, true);
  for (let i = 0; i < count; i++) {
    const method = view.getUint16(offset + 10, true);
    const compressedSize = view.getUint32(offset + 20, true);
    const nameLength = view.getUint16(offset + 28, true);
    const extraLength = view.getUint16(offset + 30, true);
    const commentLength = view.getUint16(offset + 32, true);
    const localOffset = view.getUint32(offset + 42, true);
    const entryName = new TextDecoder().decode(
      zip.subarray(offset + 46, offset + 46 + nameLength),
    );
    offset += 46 + nameLength + extraLength + commentLength;
    if (entryName !== name) {
      continue;
    }
    const dataStart = localOffset + 30 +
      view.getUint16(localOffset + 26, true) +
      view.getUint16(localOffset + 28, true);
    const data = zip.subarray(dataStart, dataStart + compressedSize);
    if (method === 0) {
      return data;
    }
    if (method !== 8) {
      throw new Error(`Unsupported zip compression method ${method}`);
    }
    const stream = new Blob([data]).stream().pipeThrough(
      new DecompressionStream("deflate-raw"),
    );
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }
  throw new Error(`${name} not found in zip file`);
}
