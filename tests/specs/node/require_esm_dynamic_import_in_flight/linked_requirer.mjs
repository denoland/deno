import { createRequire } from "node:module";

// `linked_entry.mjs` imports `esm.mjs` after this module, so it is linked but
// not evaluated yet. Requiring it must not wait for the in-flight import.
console.log(createRequire(import.meta.url)("./esm.mjs").value);
