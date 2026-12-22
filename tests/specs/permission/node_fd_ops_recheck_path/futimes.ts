import fs from "node:fs";

// a read-only fd doesn't require write permission; the allowed case opens
// with "r+" since Windows doesn't allow setting times via a read-only handle
const fd = fs.openSync("target.txt", Deno.args[0] ?? "r");
const time = new Date(0);

try {
  fs.futimesSync(fd, time, time);
  console.log("futimesSync: ok");
} catch (err) {
  console.log("futimesSync:", (err as Error).message);
}

await new Promise<void>((resolve) => {
  fs.futimes(fd, time, time, (err) => {
    console.log("futimes:", err ? err.message : "ok");
    resolve();
  });
});

console.log(
  "mtime unchanged:",
  Deno.statSync("target.txt").mtime!.getTime() !== 0,
);
fs.closeSync(fd);
