// Like Node.js, a loader hook can serve source under any `node:` URL, but the
// module is ordinary user code: it must not be able to import `ext:` modules.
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
        source: 'export * as ops from "ext:core/ops";',
        shortCircuit: true,
      }
      : next(u, c),
});
const { ops } = await import("probe:ops");
console.log(Object.keys(ops).length);
