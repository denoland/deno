// Regression test: a source map on a non-`file:` module must not be able to
// point a stack frame at an arbitrary local file and leak its contents through
// the stack trace's source line.
//
// The `data:` module below carries an inline source map whose `sources` is an
// absolute `file://` URL for `./secret.txt`. Resolving the source-mapped frame
// used to read that file off disk and print its contents as the source line.
// A `file:` module reaching its own co-located sources is fine; a `data:`
// (or remote) module reaching a `file:` source is not. The secret's contents
// must not appear in the output.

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
