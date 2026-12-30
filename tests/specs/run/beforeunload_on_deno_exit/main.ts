globalThis.addEventListener("beforeunload", () => console.log("beforeunload"));
globalThis.addEventListener("unload", () => console.log("unload"));
setTimeout(() => {
  Deno.exit();
}, 1000);
setTimeout(() => {}, 5000);
