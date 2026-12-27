// Same as `dynamic.mjs`, but the masquerading module is reached through a
// static import from a user module.
import { registerHooks } from "node:module";
registerHooks({
  resolve: (s, c, next) =>
    s === "probe:ops"
      ? { url: "node:probe-ops", shortCircuit: true }
      : next(s, c),
  load: (u, c, next) =>
    u === "node:probe-ops"
      ? {
        format: "module",
        source:
          'import * as ops from "ext:core/ops"; export default Object.keys(ops).length;',
        shortCircuit: true,
      }
      : next(u, c),
});
try {
  const m = await import("./static_inner.mjs");
  console.log("ext:core/ops was imported:", m.default);
} catch (e) {
  console.log(e.message);
}
