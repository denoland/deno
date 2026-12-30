// Regression test for https://github.com/denoland/deno/issues/37358

import assert from "node:assert";
import { Worker } from "node:worker_threads";

function run(code, { input = [], stdin } = {}) {
  return new Promise((resolve) => {
    const worker = new Worker(
      `const { parentPort, MessagePort, receiveMessageOnPort } =
         require("node:worker_threads");
       const print = (line) => process.stdout.write(line + "\\n");
       ${code}`,
      { eval: true, stdout: true, stdin: stdin !== undefined },
    );
    const messages = [];
    const errors = [];
    let stdout = "";
    worker.stdout.on("data", (chunk) => stdout += chunk);
    worker.on("message", (message) => messages.push(message));
    worker.on("error", (error) => errors.push(error.message));
    worker.on("exit", (exitCode) => {
      // Let the stdout stream flush.
      setTimeout(() => resolve({ messages, errors, stdout, exitCode }), 50);
    });
    for (const message of input) worker.postMessage(message);
    // `stdin: null` leaves stdin open.
    if (stdin) {
      setTimeout(() => worker.stdin.end(stdin), 200);
    }
  });
}

// event emitter methods
assert.deepStrictEqual(
  await run(
    `
  const post = (...args) => parentPort.postMessage(args.join(" "));
  const a = () => {};
  const b = () => {};
  post("instanceof", parentPort instanceof MessagePort);
  post("start", parentPort.start());
  parentPort.on("message", a);
  parentPort.on("message", a);
  parentPort.once("message", b);
  parentPort.addEventListener("message", () => {}, { once: true });
  post("count", parentPort.listenerCount("message"));
  parentPort.off("message", a);
  post("count after off", parentPort.listenerCount("message"));
  parentPort.on("custom", (...args) => post("on", ...args));
  parentPort.once("custom", (...args) => post("once", ...args));
  post("names", parentPort.eventNames().filter((name) =>
    name === "message" || name === "custom"));
  post("emit", parentPort.emit("custom", 1));
  post("emit", parentPort.emit("custom", 2));
  post("emit unknown", parentPort.emit("unknown"));
  post("removeAll", parentPort.removeAllListeners("custom") === parentPort);
  post("count", parentPort.listenerCount("custom"));
  post("emit removed", parentPort.emit("custom", 3));
  parentPort.removeAllListeners();
  post("count", parentPort.listenerCount("message"));
  post("receive", receiveMessageOnPort(parentPort));
  parentPort.close();
  `,
  ),
  {
    messages: [
      "instanceof true",
      "start ",
      "count 3",
      "count after off 2",
      "names message,custom",
      "on 1",
      "once 1",
      "emit true",
      "on 2",
      "emit true",
      "emit unknown false",
      "removeAll true",
      "count 0",
      "emit removed false",
      "count 0",
      "receive ",
    ],
    errors: [],
    stdout: "",
    exitCode: 0,
  },
);

// the same function can be a parentPort and a globalThis listener
assert.deepStrictEqual(
  await run(
    `
  const listener = () => {};
  parentPort.addEventListener("a", listener);
  globalThis.addEventListener?.("b", listener);
  parentPort.postMessage(parentPort.listenerCount("a"));
  parentPort.postMessage(parentPort.listenerCount("b"));
  `,
  ),
  { messages: [1, 0], errors: [], stdout: "", exitCode: 0 },
);

// postMessage() still throws for uncloneable values after close()
assert.deepStrictEqual(
  await run(
    `
  parentPort.close();
  parentPort.postMessage("dropped");
  try {
    parentPort.postMessage(() => {});
  } catch (error) {
    print(error.name);
  }
  `,
  ),
  { messages: [], errors: [], stdout: "DataCloneError\n", exitCode: 0 },
);

// close() lets the worker exit
assert.deepStrictEqual(
  await run(
    `
  parentPort.on("close", () => print("close event"));
  parentPort.on("message", (message) => {
    parentPort.postMessage("got " + message);
    parentPort.close(() => print("close callback"));
    parentPort.postMessage("dropped");
    print("sync");
  });
  `,
    { input: ["hi"] },
  ),
  {
    messages: ["got hi"],
    errors: [],
    stdout: "sync\nclose event\nclose callback\n",
    exitCode: 0,
  },
);

// close() doesn't stop timers or stdout, ref() doesn't reopen
assert.deepStrictEqual(
  await run(
    `
  parentPort.on("message", () => {});
  parentPort.close();
  setTimeout(() => {
    parentPort.on("message", () => {});
    parentPort.ref();
    print("timer");
  }, 50);
  `,
  ),
  { messages: [], errors: [], stdout: "timer\n", exitCode: 0 },
);

// close() doesn't stop stdin
assert.deepStrictEqual(
  await run(
    `
  parentPort.close();
  process.stdin.on("data", (chunk) => print("stdin " + chunk));
  process.stdin.on("end", () => print("stdin end"));
  `,
    { stdin: "data" },
  ),
  {
    messages: [],
    errors: [],
    stdout: "stdin data\nstdin end\n",
    exitCode: 0,
  },
);

// close() lets the worker exit when stdin is open but not being read
assert.deepStrictEqual(
  await run(
    `
  parentPort.on("message", () => {});
  parentPort.close();
  `,
    { stdin: null },
  ),
  { messages: [], errors: [], stdout: "", exitCode: 0 },
);

// errors in emit() are uncaught
assert.deepStrictEqual(
  await run(
    `
  parentPort.on("custom", () => { throw new Error("boom"); });
  parentPort.emit("custom");
  `,
  ),
  { messages: [], errors: ["boom"], stdout: "", exitCode: 1 },
);

console.log("ok");
