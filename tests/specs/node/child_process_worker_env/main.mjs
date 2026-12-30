import { Worker } from "node:worker_threads";

process.env.WHO = "main";

// Each worker starts a child with no `env` option and reports the value of
// `WHO` in the worker and in the child.
const code = `
const { execFile } = require("node:child_process");
const { parentPort } = require("node:worker_threads");
execFile(
  process.execPath,
  ["eval", "console.log(Deno.env.get('WHO'), Deno.env.get('SET_IN_WORKER'))"],
  (err, out) => {
    if (err) throw err;
    parentPort.postMessage({ worker: process.env.WHO, child: out.trim() });
  },
);
`;

function run(label, prefix, options) {
  return new Promise((resolve) => {
    new Worker(prefix + code, { eval: true, ...options }).on(
      "message",
      (m) => {
        console.log(`${label}: worker ${m.worker}, child ${m.child}`);
        resolve();
      },
    );
  });
}

// A worker given its own env.
await run("env option", "", { env: { ...process.env, WHO: "worker" } });
// A worker that sets a variable in its own process.env.
await run("set in worker", `process.env.SET_IN_WORKER = "yes";`, {});
