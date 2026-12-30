let resolve!: () => void;
const pending = new Promise<void>((r) => {
  resolve = r;
});
self.onmessage = () => resolve();
await pending;
console.log("worker-tla-resolved");
self.close();
