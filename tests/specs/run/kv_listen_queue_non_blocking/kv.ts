// Copyright 2018-2027 the Deno authors. MIT license.
export const kv = await Deno.openKv(":memory:");
kv.listenQueue(async () => {});
