// Same attack as `dynamic.mjs`, through the older `module.register()` API.
// NOTE: `register()` is currently a no-op in Deno, so the import below fails
// before the hooks are ever consulted. This guards against the hooks being
// able to reach `ext:` modules once `register()` is implemented.
import { register } from "node:module";
register("./register_hooks.mjs", import.meta.url);
try {
  const m = await import("probe:ops");
  console.log("ext:core/ops was imported:", m.default);
} catch {
  console.log("blocked");
}
