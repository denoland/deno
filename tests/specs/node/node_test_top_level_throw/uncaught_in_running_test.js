import { test } from "node:test";

test("sync throw inside running test", () => {
  throw new Error("sync boom inside test");
});

test("async uncaught error inside callback test", (_t, _done) => {
  setTimeout(() => {
    throw new Error("async boom inside callback test");
  }, 0);
});

test("subsequent test still runs", () => {});
