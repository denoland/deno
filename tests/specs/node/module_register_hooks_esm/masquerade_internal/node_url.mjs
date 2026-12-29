// Node.js compatibility: a resolve hook may return any `node:` URL. If a load
// hook serves its source, it's an ordinary module; otherwise loading it fails
// as an unknown builtin.
import { registerHooks } from "node:module";
registerHooks({
  resolve: (s, c, next) =>
    s.startsWith("probe:")
      ? { url: "node:" + s.slice("probe:".length), shortCircuit: true }
      : next(s, c),
  load: (u, c, next) =>
    u === "node:custom"
      ? {
        format: "module",
        source: 'export const marker = "custom source";',
        shortCircuit: true,
      }
      : next(u, c),
});
console.log((await import("probe:custom")).marker);
try {
  await import("probe:missing");
} catch (e) {
  console.log(e.message);
}
