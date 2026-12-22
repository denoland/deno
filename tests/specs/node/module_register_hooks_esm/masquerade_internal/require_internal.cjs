// Registering hooks must not make `node:internal/*` modules requirable; Node.js
// rejects them with or without hooks. A resolve hook that returns such a URL
// itself gets its own load hook's source, or fails like a missing file.
const { registerHooks } = require("node:module");
registerHooks({
  resolve: (s, c, next) =>
    s === "probe"
      ? { url: "node:internal/util", shortCircuit: true }
      : next(s, c),
  load: (u, c, next) => next(u, c),
});
for (const specifier of ["node:internal/util", "probe"]) {
  try {
    require(specifier);
    console.log(specifier, "was required");
  } catch (e) {
    console.log(specifier, e.code);
  }
}
