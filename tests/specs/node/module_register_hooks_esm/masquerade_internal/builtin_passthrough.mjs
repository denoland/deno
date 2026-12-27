// Hooks can still map specifiers to public builtins.
import { registerHooks } from "node:module";
registerHooks({
  resolve: (s, c, next) =>
    s === "my-fs" ? { url: "node:fs", shortCircuit: true } : next(s, c),
  load: (u, c, next) => next(u, c),
});
const fs = await import("my-fs");
console.log(typeof fs.readFileSync);
const http = await import("node:http");
console.log(typeof http.createServer);
