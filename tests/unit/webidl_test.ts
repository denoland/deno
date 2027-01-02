// Copyright 2018-2026 the Deno authors. MIT license.
import {
  assertEquals,
  assertStringIncludes,
  assertThrows,
} from "./test_util.ts";

function makeTrappedProxy<T extends object>(
  target: T,
  trapHits: string[],
): T {
  return new Proxy(target, {
    get() {
      trapHits.push("get");
      throw new Error("Unexpected Proxy get trap");
    },
    getPrototypeOf() {
      trapHits.push("getPrototypeOf");
      throw new Error("Unexpected Proxy getPrototypeOf trap");
    },
    getOwnPropertyDescriptor() {
      trapHits.push("getOwnPropertyDescriptor");
      throw new Error("Unexpected Proxy getOwnPropertyDescriptor trap");
    },
  });
}

Deno.test(function webidlBrandRejectsProxyAndObjectCreate() {
  const headers = new Headers({ a: "1" });
  const formData = new FormData();
  formData.append("a", "1");
  const domException = new DOMException("msg", "Error");
  const abortController = new AbortController();
  const textEncoder = new TextEncoder();
  const blob = new Blob(["hi"]);
  const request = new Request("https://example.com/");
  const response = new Response("ok");

  for (
    const wrap of [
      <T extends object>(value: T): T => new Proxy(value, {}),
      <T extends object>(value: T): T => Object.create(value),
    ]
  ) {
    assertThrows(() => wrap(headers).get("a"), TypeError);
    assertThrows(() => wrap(formData).get("a"), TypeError);
    assertThrows(() => wrap(domException).name, TypeError);
    assertThrows(() => wrap(abortController).signal, TypeError);
    assertThrows(() => wrap(textEncoder).encode("a"), TypeError);
    assertThrows(() => wrap(blob).size, TypeError);
    assertThrows(() => wrap(request).url, TypeError);
    assertThrows(() => wrap(response).status, TypeError);
    assertThrows(
      () =>
        EventTarget.prototype.addEventListener.call(
          wrap(globalThis),
          "test-webidl-brand",
          () => {},
        ),
      TypeError,
    );
  }
});

Deno.test(function webidlInterfaceConverterRejectsProxyAndObjectCreate() {
  const controller = new AbortController();
  const formData = new FormData();
  const blob = new Blob(["hi"]);

  for (
    const wrap of [
      <T extends object>(value: T): T => new Proxy(value, {}),
      <T extends object>(value: T): T => Object.create(value),
    ]
  ) {
    assertThrows(
      () => AbortSignal.any([wrap(controller.signal)]),
      TypeError,
    );
    assertThrows(
      () =>
        new Request("https://example.com/", {
          signal: wrap(controller.signal),
        }),
      TypeError,
    );
    assertThrows(() => URL.createObjectURL(wrap(blob)), TypeError);
    assertThrows(() => formData.append("f", wrap(blob)), TypeError);
  }
});

Deno.test(function webidlPairIteratorNextRejectsProxyAndObjectCreate() {
  for (
    const wrap of [
      <T extends object>(value: T): T => new Proxy(value, {}),
      <T extends object>(value: T): T => Object.create(value),
    ]
  ) {
    const params = new URLSearchParams("a=1&b=2");
    const paramsIter = params.keys();
    assertThrows(() => wrap(paramsIter).next(), TypeError);
    assertEquals(paramsIter.next(), { value: "a", done: false });

    const headers = new Headers([["a", "1"], ["b", "2"]]);
    const headersIter = headers.keys();
    assertThrows(() => wrap(headersIter).next(), TypeError);
    assertEquals(headersIter.next(), { value: "a", done: false });

    const formData = new FormData();
    formData.append("a", "1");
    formData.append("b", "2");
    const formDataIter = formData.keys();
    assertThrows(() => wrap(formDataIter).next(), TypeError);
    assertEquals(formDataIter.next(), { value: "a", done: false });
  }
});

Deno.test(function webidlBrandDoesNotInvokeProxyTraps() {
  const trapHits: string[] = [];
  const url = new URL("https://example.com/?a=1");
  const params = new URLSearchParams("a=1");
  const controller = new AbortController();
  const blob = new Blob(["hi"]);
  const paramsIter = params.keys();

  const hrefGetter = Object.getOwnPropertyDescriptor(URL.prototype, "href")!
    .get!;
  const hashSetter = Object.getOwnPropertyDescriptor(URL.prototype, "hash")!
    .set!;
  const searchParamsGetter = Object.getOwnPropertyDescriptor(
    URL.prototype,
    "searchParams",
  )!.get!;
  const iterNext = Object.getPrototypeOf(paramsIter).next;

  assertThrows(
    () => hrefGetter.call(makeTrappedProxy(url, trapHits)),
    TypeError,
  );
  assertThrows(
    () => hashSetter.call(makeTrappedProxy(url, trapHits), "x"),
    TypeError,
  );
  assertThrows(
    () => searchParamsGetter.call(makeTrappedProxy(url, trapHits)),
    TypeError,
  );
  assertThrows(
    () =>
      URLSearchParams.prototype.get.call(
        makeTrappedProxy(params, trapHits),
        "a",
      ),
    TypeError,
  );
  assertThrows(
    () => AbortSignal.any([makeTrappedProxy(controller.signal, trapHits)]),
    TypeError,
  );
  assertThrows(
    () =>
      new Request("https://example.com/", {
        signal: makeTrappedProxy(controller.signal, trapHits),
      }),
    TypeError,
  );
  assertThrows(
    () => URL.createObjectURL(makeTrappedProxy(blob, trapHits)),
    TypeError,
  );
  assertThrows(
    () => iterNext.call(makeTrappedProxy(paramsIter, trapHits)),
    TypeError,
  );

  assertEquals(trapHits, []);
  assertEquals(paramsIter.next(), { value: "a", done: false });
});

Deno.test(function webidlBrandAllowsSubclassesAndGlobalThis() {
  class MyURL extends URL {}
  class MyURLSearchParams extends URLSearchParams {}
  class MyEventTarget extends EventTarget {}
  class MyDOMException extends DOMException {}

  const u = new MyURL("https://example.com/?a=1");
  u.pathname = "/x";
  assertEquals(u.href, "https://example.com/x?a=1");

  const parsed = MyURL.parse("https://example.com/?a=1");
  assertEquals(parsed instanceof MyURL, true);
  assertEquals(parsed?.href, "https://example.com/?a=1");

  const p = new MyURLSearchParams("a=1");
  p.append("b", "2");
  assertEquals(p.toString(), "a=1&b=2");

  const et = new MyEventTarget();
  let etHits = 0;
  et.addEventListener("x", () => etHits++);
  et.dispatchEvent(new Event("x"));
  assertEquals(etHits, 1);

  const err = new MyDOMException("m", "SyntaxError");
  assertEquals(err instanceof MyDOMException, true);
  assertEquals(err.name, "SyntaxError");
  assertEquals(err.message, "m");

  let globalHits = 0;
  const listener = () => globalHits++;
  globalThis.addEventListener("webidl-brand-global-test", listener);
  globalThis.dispatchEvent(new Event("webidl-brand-global-test"));
  globalThis.removeEventListener("webidl-brand-global-test", listener);
  assertEquals(globalHits, 1);
});

Deno.test(function webidlCustomInspectHandlesObjectCreateAndProxy() {
  const blob = new Blob(["hi"], { type: "text/plain" });
  const file = new File(["hi"], "hi.txt", { type: "text/plain" });
  const controller = new AbortController();
  const signal = controller.signal;

  for (const target of [blob, new Proxy(blob, {})]) {
    const out = Deno.inspect(target);
    assertStringIncludes(out, `size: 2`);
    assertStringIncludes(out, `type: "text/plain"`);
  }
  for (const target of [file, new Proxy(file, {})]) {
    assertStringIncludes(Deno.inspect(target), `name: "hi.txt"`);
  }
  for (const target of [signal, new Proxy(signal, {})]) {
    assertStringIncludes(Deno.inspect(target), `aborted: false`);
  }
  for (const target of [controller, new Proxy(controller, {})]) {
    assertStringIncludes(Deno.inspect(target), `signal: AbortSignal`);
  }

  for (const target of [blob, file, signal, controller]) {
    assertStringIncludes(Deno.inspect(Object.create(target)), "[Getter]");
  }
});
