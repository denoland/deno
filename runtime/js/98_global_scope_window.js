// Copyright 2018-2026 the Deno authors. MIT license.

import { core, primordials } from "ext:core/mod.js";
import {
  op_bootstrap_language,
  op_bootstrap_numcpus,
  op_bootstrap_user_agent,
} from "ext:core/ops";
const {
  ObjectDefineProperties,
  ObjectGetOwnPropertyDescriptor,
  ObjectPrototypeIsPrototypeOf,
  SymbolFor,
  StringPrototypeToUpperCase,
  StringPrototypeSlice,
  TypeError,
} = primordials;

const globalThis_ = globalThis;

const location = core.loadExtScript("ext:deno_web/12_location.js");
const console = core.loadExtScript("ext:deno_web/01_console.js");
const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const globalInterfaces = core.loadExtScript(
  "ext:deno_web/04_global_interfaces.js",
);
const loadLocks = core.createLazyLoader("ext:deno_web/locks.js");
import {
  NavigatorUAData,
  navigatorUAData,
} from "ext:runtime/97_navigator_user_agent_data.js";
// `localStorage`, `sessionStorage`, `Storage`, `alert`/`confirm`/`prompt`,
// and `navigator.gpu` are rarely accessed on the cold-start path. Their
// implementations come from `lazy_loaded_js` polyfills that we don't want
// to evaluate at snapshot build time. The descriptor entries below resolve
// each polyfill on first read.
let _webStorage;
const lazyWebStorage = () =>
  _webStorage ??
    (_webStorage = core.loadExtScript("ext:deno_webstorage/01_webstorage.js"));
let _prompt;
const lazyPrompt = () =>
  _prompt ?? (_prompt = core.loadExtScript("ext:runtime/41_prompt.js"));
let _webgpu;
const lazyWebGPU = () =>
  (_webgpu ??
    (_webgpu = core.loadExtScript("ext:deno_webgpu/00_init.js"))).loadWebGPU();
function loadWebGPU() {
  return lazyWebGPU();
}

/**
 * @param {string} arch
 * @param {string} platform
 * @returns {string}
 */
function getNavigatorPlatform(arch, platform) {
  switch (platform) {
    case "darwin":
      // On macOS, modern browsers return 'MacIntel' even if running on Apple Silicon.
      return "MacIntel";

    case "windows":
      // On Windows, modern browsers return 'Win32' even if running on a 64-bit version of Windows.
      // https://developer.mozilla.org/en-US/docs/Web/API/Navigator/platform#usage_notes
      return "Win32";

    case "linux":
      return `Linux ${arch}`;

    case "freebsd":
      if (arch === "x86_64") {
        return "FreeBSD amd64";
      }
      return `FreeBSD ${arch}`;

    case "solaris":
      return `SunOS ${arch}`;

    case "aix":
      return "AIX";

    default:
      return `${StringPrototypeToUpperCase(platform[0])}${
        StringPrototypeSlice(platform, 1)
      } ${arch}`;
  }
}

class Navigator {
  constructor() {
    webidl.illegalConstructor();
  }

  [SymbolFor("Deno.privateCustomInspect")](inspect, inspectOptions) {
    return inspect(
      console.createFilteredInspectProxy({
        object: this,
        evaluate: ObjectPrototypeIsPrototypeOf(NavigatorPrototype, this),
        keys: [
          "hardwareConcurrency",
          "userAgent",
          "language",
          "languages",
          "platform",
          "userAgentData",
        ],
      }),
      inspectOptions,
    );
  }
}

const navigator = webidl.createBranded(Navigator);

function memoizeLazy(f) {
  let v_ = null;
  return () => {
    if (v_ === null) {
      v_ = f();
    }
    return v_;
  };
}

const numCpus = memoizeLazy(() => op_bootstrap_numcpus());
const userAgent = memoizeLazy(() => op_bootstrap_user_agent());
const language = memoizeLazy(() => op_bootstrap_language());
const platform = memoizeLazy(() =>
  getNavigatorPlatform(core.build.arch, core.build.os)
);

ObjectDefineProperties(Navigator.prototype, {
  gpu: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      const webgpu = loadWebGPU();
      webgpu.initGPU();
      return webgpu.gpu;
    },
  },
  hardwareConcurrency: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return numCpus();
    },
  },
  userAgent: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return userAgent();
    },
  },
  language: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return language();
    },
  },
  languages: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return [language()];
    },
  },
  locks: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return loadLocks().locks;
    },
  },
  platform: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return platform();
    },
  },
  userAgentData: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return navigatorUAData;
    },
  },
});
const NavigatorPrototype = Navigator.prototype;

const selfGetter = ObjectGetOwnPropertyDescriptor({
  get self() {
    if (this !== null && this !== undefined && this !== globalThis_) {
      throw new TypeError("Illegal invocation");
    }
    return globalThis_;
  },
}, "self").get;

const mainRuntimeGlobalProperties = {
  Location: location.locationConstructorDescriptor,
  location: location.locationDescriptor,
  Window: globalInterfaces.windowConstructorDescriptor,
  self: core.propGetterOnly(selfGetter),
  Navigator: core.propNonEnumerable(Navigator),
  navigator: core.propGetterOnly(() => navigator),
  NavigatorUAData: core.propNonEnumerable(NavigatorUAData),
  alert: core.propWritableLazyLoaded((p) => p.alert, lazyPrompt),
  confirm: core.propWritableLazyLoaded((p) => p.confirm, lazyPrompt),
  prompt: core.propWritableLazyLoaded((p) => p.prompt, lazyPrompt),
  // Match the previous descriptor shape (get-only with a silent `set() {}`):
  // `webstorage_test.ts` relies on `globalThis.localStorage = 1` being
  // silently ignored rather than throwing.
  localStorage: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return lazyWebStorage().localStorage();
    },
    set() {},
  },
  sessionStorage: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return lazyWebStorage().sessionStorage();
    },
    set() {},
  },
  Storage: core.propNonEnumerableLazyLoaded((w) => w.Storage, lazyWebStorage),
};

export { mainRuntimeGlobalProperties, memoizeLazy };
