// Async ("off-thread") loader hooks for `module.register()`.
export async function resolve(specifier, context, nextResolve) {
  if (specifier === "probe:ops") {
    return { url: "node:probe-ops", shortCircuit: true };
  }
  return nextResolve(specifier, context);
}

export async function load(url, context, nextLoad) {
  if (url === "node:probe-ops") {
    return {
      format: "module",
      source:
        'import * as ops from "ext:core/ops"; export default Object.keys(ops).length;',
      shortCircuit: true,
    };
  }
  return nextLoad(url, context);
}
