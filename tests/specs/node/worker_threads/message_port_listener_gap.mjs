import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";

const { port1, port2 } = new MessageChannel();
try {
  const { promise: ready, resolve: acknowledge } = Promise.withResolvers();
  port2.on("message", acknowledge);
  port1.postMessage("ready");
  await ready;
  // Let the receive loop begin waiting on an empty port.
  await delay(20);
  port2.off("message", acknowledge);
  port1.postMessage(1);
  port1.postMessage(2);
  await delay(20);

  assert.deepEqual(receiveMessageOnPort(port2), { message: 1 });
  const seen = [];
  const { promise: finished, resolve } = Promise.withResolvers();
  port2.on("message", (value) => {
    seen.push(value);
    if (value === 3) resolve();
  });
  port1.postMessage(3);
  await finished;
  assert.deepEqual(seen, [2, 3]);
  assert.equal(receiveMessageOnPort(port2), undefined);
} finally {
  port1.close();
  port2.close();
}

// Transfer during an outstanding wait. The receiving port owns queued data,
// including messages that were available before the transfer.
const channel = new MessageChannel();
const carrier = new MessageChannel();
try {
  const listener = () => {};
  channel.port2.on("message", listener);
  await delay(20);
  channel.port2.off("message", listener);
  channel.port1.postMessage("first");
  await delay(20);
  channel.port1.postMessage("second");
  carrier.port1.postMessage(channel.port2, [channel.port2]);
  const moved = receiveMessageOnPort(carrier.port2).message;
  try {
    assert.deepEqual(receiveMessageOnPort(moved), { message: "first" });
    assert.deepEqual(receiveMessageOnPort(moved), { message: "second" });
  } finally {
    moved.close();
  }
} finally {
  channel.port1.close();
  channel.port2.close();
  carrier.port1.close();
  carrier.port2.close();
}
