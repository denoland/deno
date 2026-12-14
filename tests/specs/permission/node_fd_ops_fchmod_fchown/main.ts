import fs from "node:fs";

// a read-only fd doesn't require write permission
const fd = fs.openSync("target.txt", "r");
const { uid, gid } = Deno.statSync("target.txt");

function report(name: string, fn: () => void) {
  try {
    fn();
    console.log(`${name}: ok`);
  } catch (err) {
    console.log(`${name}:`, (err as Error).message);
  }
}

report("fchmodSync", () => fs.fchmodSync(fd, 0o600));
await new Promise<void>((resolve) => {
  fs.fchmod(fd, 0o600, (err) => {
    console.log("fchmod:", err ? err.message : "ok");
    resolve();
  });
});
report("fchownSync", () => fs.fchownSync(fd, uid!, gid!));
await new Promise<void>((resolve) => {
  fs.fchown(fd, uid!, gid!, (err) => {
    console.log("fchown:", err ? err.message : "ok");
    resolve();
  });
});
const fh = await fs.promises.open("target.txt", "r");
try {
  await fh.chmod(0o600);
  console.log("FileHandle.chmod: ok");
} catch (err) {
  console.log("FileHandle.chmod:", (err as Error).message);
} finally {
  await fh.close();
}
fs.closeSync(fd);

console.log("mode:", (Deno.statSync("target.txt").mode! & 0o777).toString(8));
