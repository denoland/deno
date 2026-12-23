// Test for https://github.com/denoland/deno/issues/37309
// A started port whose peer closed must not be held by a later ref().
const { port1, port2 } = new MessageChannel();
port1.onmessage = () => {};
port2.close();
setTimeout(() => {
  port1.ref();
  setTimeout(() => {
    console.log("hung");
    Deno.exit(1);
  }, 1000).unref();
}, 100);
