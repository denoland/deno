// Copyright 2018-2027 the Deno authors. MIT license.

setTimeout(() => {
  self.postMessage("");
  self.close();
}, 500);
