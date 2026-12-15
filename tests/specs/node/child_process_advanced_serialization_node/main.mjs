import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import process from "node:process";
import { fileURLToPath } from "node:url";

const scriptPath = fileURLToPath(import.meta.url);
const mode = process.argv[2];

function makePayload() {
  return {
    count: 21,
    bigint: 10n,
    map: new Map([["key", { value: 1 }]]),
    set: new Set([1, 2, 3]),
    date: new Date("2026-12-14T16:00:00.000Z"),
    regexp: /deno-ipc/gi,
    bytes: new Uint8Array([1, 2, 3, 4]),
    error: new Error("ipc-error"),
  };
}

function assertPayload(payload) {
  assert.equal(payload.count, 21);
  assert.equal(payload.bigint, 10n);
  assert.ok(payload.map instanceof Map);
  assert.deepEqual(payload.map, new Map([["key", { value: 1 }]]));
  assert.ok(payload.set instanceof Set);
  assert.deepEqual(payload.set, new Set([1, 2, 3]));
  assert.ok(payload.date instanceof Date);
  assert.equal(payload.date.toISOString(), "2026-12-14T16:00:00.000Z");
  assert.ok(payload.regexp instanceof RegExp);
  assert.equal(payload.regexp.source, "deno-ipc");
  assert.equal(payload.regexp.flags, "gi");
  assert.ok(payload.bytes instanceof Uint8Array);
  assert.deepEqual(payload.bytes, new Uint8Array([1, 2, 3, 4]));
  assert.ok(payload.error instanceof Error);
  assert.equal(payload.error.message, "ipc-error");
}

function assertReply(reply) {
  assert.deepEqual(reply, { ok: true, twice: 42 });
}

function exerciseChild(command, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      stdio: ["inherit", "inherit", "inherit", "ipc"],
      serialization: "advanced",
    });
    let receivedReply = false;
    let replyError;
    const timeout = setTimeout(() => {
      child.kill();
      reject(new Error(`timed out waiting for ${command} child`));
    }, 10_000);

    child.on("message", (message) => {
      try {
        assertReply(message);
        receivedReply = true;
      } catch (error) {
        replyError = error;
      }
    });
    child.on("error", (error) => {
      clearTimeout(timeout);
      reject(error);
    });
    child.on("close", (code, signal) => {
      clearTimeout(timeout);
      if (replyError) {
        reject(replyError);
      } else if (code !== 0) {
        reject(
          new Error(
            `${command} child exited with ${
              code === null ? signal : `code ${code}`
            }`,
          ),
        );
      } else if (!receivedReply) {
        reject(new Error(`did not receive a reply from ${command} child`));
      } else {
        resolve();
      }
    });
    child.send(makePayload(), (error) => {
      if (error) {
        clearTimeout(timeout);
        reject(error);
      }
    });
  });
}

function runNodeParent() {
  return new Promise((resolve, reject) => {
    const child = spawn(
      "node",
      [scriptPath, "node-parent-run", Deno.execPath()],
      { stdio: "inherit" },
    );
    const timeout = setTimeout(() => {
      child.kill();
      reject(new Error("timed out waiting for Node.js parent"));
    }, 15_000);

    child.on("error", (error) => {
      clearTimeout(timeout);
      reject(error);
    });
    child.on("close", (code, signal) => {
      clearTimeout(timeout);
      if (code === 0) {
        resolve();
      } else {
        reject(
          new Error(
            `Node.js parent exited with ${
              code === null ? signal : `code ${code}`
            }`,
          ),
        );
      }
    });
  });
}

if (mode === "child") {
  process.on("message", (message) => {
    try {
      assertPayload(message);
    } catch (error) {
      console.error(error);
      process.exitCode = 1;
      process.disconnect();
      return;
    }

    process.send({ ok: true, twice: message.count * 2 }, (error) => {
      if (error) {
        console.error(error);
        process.exitCode = 1;
      }
      process.disconnect();
    });
  });
} else if (mode === "deno-parent") {
  await exerciseChild("node", [scriptPath, "child"]);
  console.log("ok");
} else if (mode === "node-parent") {
  await runNodeParent();
  console.log("ok");
} else if (mode === "node-parent-run") {
  const denoPath = process.argv[3];
  assert.ok(denoPath, "expected Deno executable path");
  await exerciseChild(denoPath, [
    "run",
    "--allow-all",
    scriptPath,
    "child",
  ]);
} else {
  throw new Error(`unknown mode: ${mode}`);
}
