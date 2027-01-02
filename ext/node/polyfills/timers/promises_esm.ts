// Copyright 2018-2027 the Deno authors. MIT license.
import { core } from "ext:core/mod.js";
const mod = core.loadExtScript("ext:deno_node/timers/promises.ts");

export const { setTimeout, setImmediate, setInterval, scheduler } = mod;

export default mod;
