// Regression test: an inline source map must not be able to read a local file
// the program has no read permission for.
//
// The `data:` module below carries an inline source map whose `sources` points
// at `./secret.txt`. When the module throws, resolving the source-mapped source
// line used to read that file off disk with no permission check and print its
// contents in the stack trace. Run with `--no-prompt` (no `--allow-read`), the
// file must not be read, so its contents must not appear in the output.

const B = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const enc = (n: number) => {
  let v = n < 0 ? ((-n) << 1) | 1 : (n << 1);
  let o = "";
  do {
    let x = v & 31;
    v >>>= 5;
    if (v > 0) x |= 32;
    o += B[x];
  } while (v > 0);
  return o;
};
const vlq = (a: number, b: number, c: number, d: number) =>
  enc(a) + enc(b) + enc(c) + enc(d);

const secret = new URL("./secret.txt", import.meta.url).href;
const map = {
  version: 3,
  sources: [secret],
  names: [],
  mappings: vlq(0, 0, 0, 0),
};
const code = "throw new Error('boom');\n" +
  "//# sourceMappingURL=data:application/json;base64," +
  btoa(JSON.stringify(map)) + "\n";

await import("data:application/javascript;base64," + btoa(code));
