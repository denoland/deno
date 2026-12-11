#!/usr/bin/env -S deno run --allow-read --allow-write --allow-net --allow-env --config=tests/config/deno.json
// Copyright 2018-2026 the Deno authors. MIT license.

// Installs the jsr CLI used by the publish and pack tests into
// third_party/prebuilt. The binaries are vendored in denoland/deno_third_party
// (see the commit pinned in tools/util.js).
import { getPrebuilt } from "./util.js";

await getPrebuilt(Deno.build.arch === "aarch64" ? "jsr-aarch64" : "jsr-x64");
