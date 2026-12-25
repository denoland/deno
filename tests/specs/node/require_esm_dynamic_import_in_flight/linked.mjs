import { startInFlightImport } from "./in_flight_import.mjs";

const finishImport = await startInFlightImport();

// This import is statically analyzable, so its modules are already in the
// module graph and loading them doesn't wait for the in-flight import.
await import("./linked_entry.mjs");

console.log(await finishImport());
