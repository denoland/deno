import { test } from "node:test";

test("registered before rejection", () => {});

Promise.reject(new Error("boom rejection after test registration"));
