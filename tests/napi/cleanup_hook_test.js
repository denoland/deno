// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-console

import { assertEquals, loadTestLibrary } from "./common.js";

const properties = loadTestLibrary();

if (import.meta.main) {
  if (Deno.args[0] === "async_destroy") {
    properties.installAsyncDestroyCleanupHook();
    console.log("installed async destroy cleanup hook");
  } else {
    properties.installCleanupHook();
    console.log("installed cleanup hook");
  }
} else {
  Deno.test("napi cleanup hook", async () => {
    const { stdout, stderr, code } = await new Deno.Command(Deno.execPath(), {
      args: [
        "run",
        "--config",
        Deno.realPathSync("../config/deno.json"),
        "--no-lock",
        "-A",
        "--unstable-ffi",
        import.meta.url,
      ],
    }).output();

    assertEquals(new TextDecoder().decode(stderr), "");
    assertEquals(code, 0);

    const stdoutText = new TextDecoder().decode(stdout);
    const stdoutLines = stdoutText.split("\n");
    assertEquals(stdoutLines.length, 4);
    assertEquals(stdoutLines[0], "installed cleanup hook");
    assertEquals(stdoutLines[1], "cleanup(18)");
    assertEquals(stdoutLines[2], "cleanup(42)");
  });

  Deno.test("napi cleanup hook can destroy an async context", async () => {
    const { stdout, stderr, code } = await new Deno.Command(Deno.execPath(), {
      args: [
        "run",
        "--config",
        Deno.realPathSync("../config/deno.json"),
        "--no-lock",
        "-A",
        "--unstable-ffi",
        import.meta.url,
        "async_destroy",
      ],
    }).output();

    assertEquals(new TextDecoder().decode(stderr), "");
    assertEquals(code, 0);

    const stdoutLines = new TextDecoder().decode(stdout).split("\n");
    assertEquals(stdoutLines.length, 3);
    assertEquals(stdoutLines[0], "installed async destroy cleanup hook");
    assertEquals(stdoutLines[1], "cleanup_async_destroy(0)");
  });
}
