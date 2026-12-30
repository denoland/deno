import { createRequire } from "node:module";
import { startInFlightImport } from "./in_flight_import.mjs";

await import("./esm.mjs");
const finishImport = await startInFlightImport();

// The in-flight import can't make progress while `require()` blocks the event
// loop, so requiring the already evaluated module must not wait for it.
console.log(createRequire(import.meta.url)("./esm.mjs").value);

console.log(await finishImport());
