import { describe, it } from "node:test";

describe("registered suite", () => {
  it("inner test", () => {});
});

throw new Error("boom after describe registration");
