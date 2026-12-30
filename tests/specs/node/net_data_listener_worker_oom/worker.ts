import net from "node:net";

const server = net.createServer((socket) => {
  socket.on("data", () => {
    // Allocate memory until the heap limit is reached.
    const arrays = [];
    while (true) {
      arrays.push(new Array(1024 * 1024).fill(0));
    }
  });
});

server.listen(0, "127.0.0.1", () => {
  const { port } = server.address() as net.AddressInfo;
  const client = net.connect(port, "127.0.0.1", () => client.write("x"));
  client.on("error", () => {});
});
