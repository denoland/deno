// Test for https://github.com/denoland/deno/issues/37309
// The unref'd timer can only fire if the ref()ed, listener-less port held
// the event loop open.
const port = new MessageChannel().port1;
port.ref();
Deno.unrefTimer(setTimeout(() => {
  console.log("alive");
  port.unref();
}, 200));
