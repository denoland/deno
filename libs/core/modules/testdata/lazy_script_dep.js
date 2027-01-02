// Copyright 2018-2027 the Deno authors. MIT license.
(function () {
const utils = Deno.core.loadExtScript("ext:test_ext/lazy_script.js");
return { fromDep: true, utils };
})();
