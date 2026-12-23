import { test } from "node:test";

test("registered before throw", () => {});

throw new Error("boom after test registration");
