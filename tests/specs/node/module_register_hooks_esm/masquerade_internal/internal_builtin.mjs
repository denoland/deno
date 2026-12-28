// A resolve hook can't hand out runtime-internal modules that aren't part of
// Node's API; the default resolver rejects those too.
import { registerHooks } from "node:module";
registerHooks({
  resolve: (s, c, next) =>
    s === "probe"
      ? { url: "node:_http_proxy", shortCircuit: true }
      : next(s, c),
});
try {
  await import("probe");
  console.log("node:_http_proxy was imported");
} catch (e) {
  console.log(e.message);
}
