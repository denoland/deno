// Regression test: internal ops that `removeImportedOps()` strips from the
// user-visible `Deno.core.ops` must stay hidden, even after the lazy fast-call
// op upgrade runs. The upgrade is triggered by a denied permission-checked call
// and by loading a residual ext module (`node:net`); neither may re-expose an
// internal op such as `op_readable_stream_resource_close`.
// deno-lint-ignore no-explicit-any
const core = (Deno as any)[(Deno as any).internal].core;
const hidden = "op_readable_stream_resource_close";

function assert(cond: boolean, msg: string) {
  if (!cond) {
    console.log("FAIL:", msg);
    Deno.exit(1);
  }
}

assert(core.ops[hidden] === undefined, "hidden op should start undefined");

// Trigger the deferred fast-call op upgrade via a denied call ...
try {
  new Deno.Command("id", { args: [] });
} catch { /* NotCapable under --no-prompt */ }
// ... and via a residual ext-module load.
try {
  await import("node:net");
} catch { /* ignore */ }

assert(core.ops[hidden] === undefined, "hidden op must not be re-exposed");

console.log("ok");
