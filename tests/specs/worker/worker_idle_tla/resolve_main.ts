const worker = new Worker(
  new URL("./resolve_worker.ts", import.meta.url).href,
  { type: "module" },
);
setTimeout(() => worker.postMessage("go"), 50);
