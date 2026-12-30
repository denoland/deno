// Reaching the heap limit terminates the worker without an exception having
// been reported. When that happens inside a 'data' listener, it still has to
// stop the worker's event loop, so that the worker is reported as out of
// memory.

import { Worker } from "node:worker_threads";

const worker = new Worker(new URL("./worker.ts", import.meta.url), {
  resourceLimits: {
    maxOldGenerationSizeMb: 64,
  },
});

worker.on("error", (err: Error & { code?: string }) => {
  console.log("error code:", err.code);
});

worker.on("exit", (code) => {
  console.log("exit:", code);
});
