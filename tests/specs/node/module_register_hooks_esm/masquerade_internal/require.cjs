// `require()` with a load hook that supplies ESM source compiles it directly
// under the hook-provided URL; that must not make it internal either.
const { registerHooks } = require("node:module");
registerHooks({
  resolve: (s, c, next) =>
    s === "probe:ops"
      ? { url: "node:probe-ops", format: "module", shortCircuit: true }
      : next(s, c),
  load: (u, c, next) =>
    u === "node:probe-ops"
      ? {
        format: "module",
        source:
          'import * as ops from "ext:core/ops"; export const n = Object.keys(ops).length;',
        shortCircuit: true,
      }
      : next(u, c),
});
try {
  const m = require("probe:ops");
  console.log("ext:core/ops was imported:", m.n);
} catch (e) {
  console.log(e.message);
}
