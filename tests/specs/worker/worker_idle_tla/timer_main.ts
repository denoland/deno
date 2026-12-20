const worker = new Worker(new URL("./timer_worker.ts", import.meta.url).href, {
  type: "module",
});
worker.onmessage = () => {};
