// Starts a dynamic import and keeps the load of its module graph in flight,
// waiting for the response of the server, until the returned function is
// called.
export async function startInFlightImport() {
  const requested = Promise.withResolvers();
  const released = Promise.withResolvers();
  const server = Deno.serve(
    { hostname: "127.0.0.1", port: 0, onListen() {} },
    async () => {
      requested.resolve();
      await released.promise;
      return new Response("export const value = 'remote';", {
        headers: { "content-type": "text/javascript" },
      });
    },
  );
  const pending = import(`http://127.0.0.1:${server.addr.port}/remote.mjs`);
  await requested.promise;

  return async () => {
    released.resolve();
    const { value } = await pending;
    await server.shutdown();
    return value;
  };
}
