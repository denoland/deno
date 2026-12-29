// User-supplied `cachedData` must never reach V8's code cache deserializer,
// because V8 does not verify bytecode. Edited caches would otherwise run.
import vm from "node:vm";
import { Buffer } from "node:buffer";

function tamper(cachedData) {
  const cache = Buffer.from(cachedData);
  // `LdaSmi [42]` is encoded as 0x0d 0x2a; change the operand to 99.
  const offset = cache.indexOf(Buffer.from([0x0d, 42]));
  if (offset >= 0) cache[offset + 1] = 99;
  return cache;
}

const fnSource = "return 42";
const original = vm.compileFunction(fnSource, [], { produceCachedData: true });
console.log("fn produced:", original.cachedDataProduced);
// A different filename bypasses V8's in-memory compilation cache, so the
// cachedData would be the only source of bytecode.
const fn = vm.compileFunction(fnSource, [], {
  filename: "consumer-fn.js",
  cachedData: tamper(original.cachedData),
});
console.log("fn rejected:", fn.cachedDataRejected, "result:", fn());

const scriptSource = "(function () { return 42; })()";
const script = new vm.Script(scriptSource, { produceCachedData: true });
console.log("script produced:", script.cachedDataProduced);
const script2 = new vm.Script(scriptSource, {
  filename: "consumer-script.js",
  cachedData: tamper(script.cachedData),
});
console.log(
  "script rejected:",
  script2.cachedDataRejected,
  "result:",
  script2.runInThisContext(),
);

// Unmodified caches are rejected too, and no cachedData means not rejected.
const script3 = new vm.Script(scriptSource, {
  filename: "consumer-valid.js",
  cachedData: script.cachedData,
});
console.log("valid cache rejected:", script3.cachedDataRejected);
console.log("no cache rejected:", new vm.Script("1").cachedDataRejected);
