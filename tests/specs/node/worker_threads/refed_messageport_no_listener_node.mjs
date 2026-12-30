// Test for https://github.com/denoland/deno/issues/37309
// The unref'd timer can only fire if the ref()ed, listener-less port held
// the event loop open.
import { MessageChannel } from "node:worker_threads";

const { port1 } = new MessageChannel();
port1.ref();
setTimeout(() => {
  console.log("alive");
  port1.unref();
}, 200).unref();
