// Copyright 2018-2026 the Deno authors. MIT license.
import { assert, assertEquals, assertThrows } from "./test_util.ts";

// Regression test: set/delete on a list with many entries that share a name
// must run in linear time. A quadratic implementation would take many seconds
// (or minutes) at this size; the linear implementation finishes in
// milliseconds. The 5s bound is intentionally loose to avoid CI flakes.
Deno.test(function urlSearchParamsSetDeleteManyDuplicatesIsLinear() {
  const N = 20_000;
  const init: [string, string][] = [];
  for (let i = 0; i < N; i++) init.push(["dup", String(i)]);

  const a = new URLSearchParams(init);
  const t1 = performance.now();
  a.delete("dup");
  assert(performance.now() - t1 < 5_000);
  assertEquals(a.get("dup"), null);

  const b = new URLSearchParams(init);
  const t2 = performance.now();
  b.set("dup", "final");
  assert(performance.now() - t2 < 5_000);
  assertEquals(b.get("dup"), "final");
  assertEquals(b.getAll("dup").length, 1);
});

Deno.test(function urlSearchParamsWithMultipleSpaces() {
  const init = { str: "this string has spaces in it" };
  const searchParams = new URLSearchParams(init).toString();
  assertEquals(searchParams, "str=this+string+has+spaces+in+it");
});

Deno.test(function urlSearchParamsWithExclamation() {
  const init = [
    ["str", "hello, world!"],
  ];
  const searchParams = new URLSearchParams(init).toString();
  assertEquals(searchParams, "str=hello%2C+world%21");
});

Deno.test(function urlSearchParamsWithQuotes() {
  const init = [
    ["str", "'hello world'"],
  ];
  const searchParams = new URLSearchParams(init).toString();
  assertEquals(searchParams, "str=%27hello+world%27");
});

Deno.test(function urlSearchParamsWithBracket() {
  const init = [
    ["str", "(hello world)"],
  ];
  const searchParams = new URLSearchParams(init).toString();
  assertEquals(searchParams, "str=%28hello+world%29");
});

Deno.test(function urlSearchParamsWithTilde() {
  const init = [
    ["str", "hello~world"],
  ];
  const searchParams = new URLSearchParams(init).toString();
  assertEquals(searchParams, "str=hello%7Eworld");
});

Deno.test(function urlSearchParamsInitString() {
  const init = "c=4&a=2&b=3&%C3%A1=1";
  const searchParams = new URLSearchParams(init);
  assert(
    init === searchParams.toString(),
    "The init query string does not match",
  );
});

Deno.test(function urlSearchParamsInitStringWithPlusCharacter() {
  let params = new URLSearchParams("q=a+b");
  assertEquals(params.toString(), "q=a+b");
  assertEquals(params.get("q"), "a b");

  params = new URLSearchParams("q=a+b+c");
  assertEquals(params.toString(), "q=a+b+c");
  assertEquals(params.get("q"), "a b c");
});

Deno.test(function urlSearchParamsInitStringWithMalformedParams() {
  // These test cases are copied from Web Platform Tests
  // https://github.com/web-platform-tests/wpt/blob/54c6d64/url/urlsearchparams-constructor.any.js#L60-L80
  let params = new URLSearchParams("id=0&value=%");
  assert(params != null, "constructor returned non-null value.");
  assert(params.has("id"), 'Search params object has name "id"');
  assert(params.has("value"), 'Search params object has name "value"');
  assertEquals(params.get("id"), "0");
  assertEquals(params.get("value"), "%");

  params = new URLSearchParams("b=%2sf%2a");
  assert(params != null, "constructor returned non-null value.");
  assert(params.has("b"), 'Search params object has name "b"');
  assertEquals(params.get("b"), "%2sf*");

  params = new URLSearchParams("b=%2%2af%2a");
  assert(params != null, "constructor returned non-null value.");
  assert(params.has("b"), 'Search params object has name "b"');
  assertEquals(params.get("b"), "%2*f*");

  params = new URLSearchParams("b=%%2a");
  assert(params != null, "constructor returned non-null value.");
  assert(params.has("b"), 'Search params object has name "b"');
  assertEquals(params.get("b"), "%*");
});

Deno.test(function urlSearchParamsInitIterable() {
  const init = [
    ["a", "54"],
    ["b", "true"],
  ];
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.toString(), "a=54&b=true");
});

Deno.test(function urlSearchParamsInitRecord() {
  const init = { a: "54", b: "true" };
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.toString(), "a=54&b=true");
});

Deno.test(function urlSearchParamsInit() {
  const params1 = new URLSearchParams("a=b");
  assertEquals(params1.toString(), "a=b");
  const params2 = new URLSearchParams(params1);
  assertEquals(params2.toString(), "a=b");
});

Deno.test(function urlSearchParamsAppendSuccess() {
  const searchParams = new URLSearchParams();
  searchParams.append("a", "true");
  assertEquals(searchParams.toString(), "a=true");
});

Deno.test(function urlSearchParamsDeleteSuccess() {
  const init = "a=54&b=true";
  const searchParams = new URLSearchParams(init);
  searchParams.delete("b");
  assertEquals(searchParams.toString(), "a=54");
});

Deno.test(function urlSearchParamsGetAllSuccess() {
  const init = "a=54&b=true&a=true";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.getAll("a"), ["54", "true"]);
  assertEquals(searchParams.getAll("b"), ["true"]);
  assertEquals(searchParams.getAll("c"), []);
});

Deno.test(function urlSearchParamsGetSuccess() {
  const init = "a=54&b=true&a=true";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.get("a"), "54");
  assertEquals(searchParams.get("b"), "true");
  assertEquals(searchParams.get("c"), null);
});

Deno.test(function urlSearchParamsHasSuccess() {
  const init = "a=54&b=true&a=true";
  const searchParams = new URLSearchParams(init);
  assert(searchParams.has("a"));
  assert(searchParams.has("b"));
  assert(!searchParams.has("c"));
});

Deno.test(function urlSearchParamsSetReplaceFirstAndRemoveOthers() {
  const init = "a=54&b=true&a=true";
  const searchParams = new URLSearchParams(init);
  searchParams.set("a", "false");
  assertEquals(searchParams.toString(), "a=false&b=true");
});

Deno.test(function urlSearchParamsSetAppendNew() {
  const init = "a=54&b=true&a=true";
  const searchParams = new URLSearchParams(init);
  searchParams.set("c", "foo");
  assertEquals(searchParams.toString(), "a=54&b=true&a=true&c=foo");
});

Deno.test(function urlSearchParamsSortSuccess() {
  const init = "c=4&a=2&b=3&a=1";
  const searchParams = new URLSearchParams(init);
  searchParams.sort();
  assertEquals(searchParams.toString(), "a=2&a=1&b=3&c=4");
});

Deno.test(function urlSearchParamsForEachSuccess() {
  const init = [
    ["a", "54"],
    ["b", "true"],
  ];
  const searchParams = new URLSearchParams(init);
  let callNum = 0;
  searchParams.forEach((value, key, parent) => {
    assertEquals(searchParams, parent);
    assertEquals(value, init[callNum][1]);
    assertEquals(key, init[callNum][0]);
    callNum++;
  });
  assertEquals(callNum, init.length);
});

Deno.test(function urlSearchParamsMissingName() {
  const init = "=4";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.get(""), "4");
  assertEquals(searchParams.toString(), "=4");
});

Deno.test(function urlSearchParamsMissingValue() {
  const init = "4=";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.get("4"), "");
  assertEquals(searchParams.toString(), "4=");
});

Deno.test(function urlSearchParamsMissingEqualSign() {
  const init = "4";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.get("4"), "");
  assertEquals(searchParams.toString(), "4=");
});

Deno.test(function urlSearchParamsMissingPair() {
  const init = "c=4&&a=54&";
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.toString(), "c=4&a=54");
});

Deno.test(function urlSearchParamsForShortEncodedChar() {
  const init = { linefeed: "\n", tab: "\t" };
  const searchParams = new URLSearchParams(init);
  assertEquals(searchParams.toString(), "linefeed=%0A&tab=%09");
});

// If pair does not contain exactly two items, then throw a TypeError.
// ref https://url.spec.whatwg.org/#interface-urlsearchparams
Deno.test(function urlSearchParamsShouldThrowTypeError() {
  let hasThrown = 0;

  try {
    new URLSearchParams([["1"]]);
    hasThrown = 1;
  } catch (err) {
    if (err instanceof TypeError) {
      hasThrown = 2;
    } else {
      hasThrown = 3;
    }
  }

  assertEquals(hasThrown, 2);

  try {
    new URLSearchParams([["1", "2", "3"]]);
    hasThrown = 1;
  } catch (err) {
    if (err instanceof TypeError) {
      hasThrown = 2;
    } else {
      hasThrown = 3;
    }
  }

  assertEquals(hasThrown, 2);
});

Deno.test(function urlSearchParamsAppendArgumentsCheck() {
  const methodRequireOneParam = ["delete", "getAll", "get", "has", "forEach"];

  const methodRequireTwoParams = ["append", "set"];

  methodRequireOneParam
    .concat(methodRequireTwoParams)
    .forEach((method: string) => {
      const searchParams = new URLSearchParams();
      let hasThrown = 0;
      try {
        // deno-lint-ignore no-explicit-any
        (searchParams as any)[method]();
        hasThrown = 1;
      } catch (err) {
        if (err instanceof TypeError) {
          hasThrown = 2;
        } else {
          hasThrown = 3;
        }
      }
      assertEquals(hasThrown, 2);
    });

  methodRequireTwoParams.forEach((method: string) => {
    const searchParams = new URLSearchParams();
    let hasThrown = 0;
    try {
      // deno-lint-ignore no-explicit-any
      (searchParams as any)[method]("foo");
      hasThrown = 1;
    } catch (err) {
      if (err instanceof TypeError) {
        hasThrown = 2;
      } else {
        hasThrown = 3;
      }
    }
    assertEquals(hasThrown, 2);
  });
});

// ref: https://github.com/web-platform-tests/wpt/blob/master/url/urlsearchparams-delete.any.js
Deno.test(function urlSearchParamsDeletingAppendedMultiple() {
  const params = new URLSearchParams();
  params.append("first", (1 as unknown) as string);
  assert(params.has("first"));
  assertEquals(params.get("first"), "1");
  params.delete("first");
  assertEquals(params.has("first"), false);
  params.append("first", (1 as unknown) as string);
  params.append("first", (10 as unknown) as string);
  params.delete("first");
  assertEquals(params.has("first"), false);
});

// ref: https://github.com/web-platform-tests/wpt/blob/master/url/urlsearchparams-constructor.any.js#L176-L182
Deno.test(function urlSearchParamsCustomSymbolIterator() {
  const params = new URLSearchParams();
  params[Symbol.iterator] = function* (): URLSearchParamsIterator<
    [string, string]
  > {
    yield ["a", "b"];
  };
  const params1 = new URLSearchParams((params as unknown) as string[][]);
  assertEquals(params1.get("a"), "b");
});

Deno.test(
  function urlSearchParamsCustomSymbolIteratorWithNonStringParams() {
    const params = {};
    // deno-lint-ignore no-explicit-any
    (params as any)[Symbol.iterator] = function* (): IterableIterator<
      [number, number]
    > {
      yield [1, 2];
    };
    const params1 = new URLSearchParams((params as unknown) as string[][]);
    assertEquals(params1.get("1"), "2");
  },
);

// If a class extends URLSearchParams, override one method should not change another's behavior.
Deno.test(
  function urlSearchParamsOverridingAppendNotChangeConstructorAndSet() {
    let overriddenAppendCalled = 0;
    class CustomSearchParams extends URLSearchParams {
      override append(name: string, value: string) {
        ++overriddenAppendCalled;
        super.append(name, value);
      }
    }
    new CustomSearchParams("foo=bar");
    new CustomSearchParams([["foo", "bar"]]);
    new CustomSearchParams(new CustomSearchParams({ foo: "bar" }));
    new CustomSearchParams().set("foo", "bar");
    assertEquals(overriddenAppendCalled, 0);
  },
);

Deno.test(function urlSearchParamsOverridingEntriesNotChangeForEach() {
  class CustomSearchParams extends URLSearchParams {
    override *entries(): URLSearchParamsIterator<[string, string]> {
      yield* [];
    }
  }
  let loopCount = 0;
  const params = new CustomSearchParams({ foo: "bar" });
  params.forEach(() => void ++loopCount);
  assertEquals(loopCount, 1);
});

Deno.test(function urlSearchParamsInitUndefinedIsEmpty() {
  assertEquals(new URLSearchParams(undefined).toString(), "");
  assertEquals(new URLSearchParams().toString(), "");
});

// `null` is a value, not a missing argument: WebIDL union resolution sends it
// to the USVString overload, since `record` is not a dictionary type.
Deno.test(function urlSearchParamsInitNullIsStringified() {
  assertEquals(new URLSearchParams(null!).toString(), "null=");
  assertEquals(new URLSearchParams(null!).get("null"), "");
});

Deno.test(function urlSearchParamsConvertsInnerPairElementBeforeNextStep() {
  let converted = false;
  function* pair() {
    yield {
      toString() {
        converted = true;
        return "a";
      },
    };
    yield converted ? "after" : "before";
  }
  assertEquals(
    new URLSearchParams([pair()] as unknown as string[][]).toString(),
    "a=after",
  );

  let pulledSecond = false;
  let returnCalled = false;
  const throwingPair = {
    [Symbol.iterator]() {
      let step = 0;
      return {
        next() {
          step++;
          if (step === 1) {
            return {
              done: false,
              value: {
                toString() {
                  throw new RangeError("first element");
                },
              },
            };
          }
          pulledSecond = true;
          return { done: false, value: "second" };
        },
        return() {
          returnCalled = true;
          return { done: true, value: undefined };
        },
      };
    },
  };
  assertThrows(
    () => new URLSearchParams([throwingPair] as unknown as string[][]),
    RangeError,
    "first element",
  );
  assertEquals(pulledSecond, false);
  assertEquals(returnCalled, false);
});

Deno.test(function urlSearchParamsReadsPairSymbolIteratorOnce() {
  let reads = 0;
  const entry = {
    get [Symbol.iterator]() {
      reads++;
      return function* () {
        yield "b";
        yield reads;
      };
    },
  };
  assertEquals(
    new URLSearchParams([entry] as unknown as string[][]).toString(),
    "b=1",
  );
  assertEquals(reads, 1);
});

Deno.test(function urlSearchParamsCallsIteratorMethodWithoutDotCall() {
  function* pairs() {
    yield ["c", 3];
  }
  pairs.call = () => [["wrong", 4]][Symbol.iterator]();
  assertEquals(
    new URLSearchParams({ [Symbol.iterator]: pairs } as unknown as string[][])
      .toString(),
    "c=3",
  );

  function* nullCallPairs() {
    yield ["k", "v"];
  }
  (nullCallPairs as unknown as { call: null }).call = null;
  assertEquals(
    new URLSearchParams(
      { [Symbol.iterator]: nullCallPairs } as unknown as string[][],
    ).toString(),
    "k=v",
  );

  function* innerPair() {
    yield "m";
    yield "n";
  }
  (innerPair as unknown as { call: null }).call = null;
  assertEquals(
    new URLSearchParams(
      [{ [Symbol.iterator]: innerPair }] as unknown as string[][],
    )
      .toString(),
    "m=n",
  );

  function* hijackedInnerPair() {
    yield "ok";
    yield "val";
  }
  hijackedInnerPair.call = () => ["bad", "val"][Symbol.iterator]();
  assertEquals(
    new URLSearchParams(
      [{ [Symbol.iterator]: hijackedInnerPair }] as unknown as string[][],
    ).toString(),
    "ok=val",
  );
});

Deno.test(function urlSearchParamsReadsIteratorNextOnce() {
  let outerNextReads = 0;
  let outerIdx = 0;
  let innerNextReads = 0;
  let innerIdx = 0;
  const inner = {
    [Symbol.iterator]() {
      return {
        get next() {
          innerNextReads++;
          return () => {
            innerIdx++;
            if (innerIdx === 1) return { done: false, value: "d" };
            if (innerIdx === 2) return { done: false, value: 5 };
            return { done: true };
          };
        },
      };
    },
  };
  const outer = {
    [Symbol.iterator]() {
      return {
        get next() {
          outerNextReads++;
          return () =>
            outerIdx++ === 0 ? { done: false, value: inner } : { done: true };
        },
      };
    },
  };
  assertEquals(
    new URLSearchParams(outer as unknown as string[][]).toString(),
    "d=5",
  );
  assertEquals(outerNextReads, 1);
  assertEquals(innerNextReads, 1);
});

Deno.test(function urlSearchParamsChecksTruthyDoneOnIterators() {
  let outerSteps = 0;
  let outerValueRead = false;
  const outerDone = {
    [Symbol.iterator]() {
      return {
        next() {
          if (++outerSteps === 1) {
            return {
              done: 1,
              get value() {
                outerValueRead = true;
                return ["extra", 1];
              },
            };
          }
          return { done: true };
        },
      };
    },
  };
  assertEquals(
    new URLSearchParams(outerDone as unknown as string[][]).toString(),
    "",
  );
  assertEquals(outerSteps, 1);
  assertEquals(outerValueRead, false);

  let innerSteps = 0;
  let innerValueRead = false;
  const innerDone = {
    [Symbol.iterator]() {
      return {
        next() {
          innerSteps++;
          if (innerSteps === 1) return { done: 0, value: "a" };
          if (innerSteps === 2) return { done: "", value: "1" };
          if (innerSteps === 3) {
            return {
              done: "yes",
              get value() {
                innerValueRead = true;
                return "extra";
              },
            };
          }
          return { done: true };
        },
      };
    },
  };
  assertEquals(
    new URLSearchParams([innerDone] as unknown as string[][]).toString(),
    "a=1",
  );
  assertEquals(innerSteps, 3);
  assertEquals(innerValueRead, false);
});

Deno.test(function urlSearchParamsValidatesPairLengthAfterOuterSequence() {
  for (const badPair of [[], ["x"], ["x", "y", "z"]]) {
    let tailCalls = 0;
    const gen = function* () {
      yield badPair;
      tailCalls++;
      throw new RangeError("tail");
    };
    assertThrows(
      () => new URLSearchParams(gen() as unknown as string[][]),
      RangeError,
      "tail",
    );
    assertEquals(tailCalls, 1);

    const err = assertThrows(
      () => new URLSearchParams([badPair] as unknown as string[][]),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err.code, "ERR_INVALID_TUPLE");
  }
});

Deno.test(function urlSearchParamsValidatesIteratorAndResultObjects() {
  const notIterable = assertThrows(
    () =>
      new URLSearchParams({ [Symbol.iterator]: 123 } as unknown as string[][]),
    TypeError,
  ) as TypeError & { code?: string };
  assertEquals(notIterable.code, "ERR_ARG_NOT_ITERABLE");

  for (const badVal of [null, undefined, 42, "str", true]) {
    // Non-object outer iterator
    const err1 = assertThrows(
      () =>
        new URLSearchParams(
          { [Symbol.iterator]: () => badVal } as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err1.code, "ERR_INVALID_TUPLE");

    // Non-object outer iterator result
    const err2 = assertThrows(
      () =>
        new URLSearchParams(
          {
            [Symbol.iterator]: () => ({ next: () => badVal }),
          } as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err2.code, "ERR_INVALID_TUPLE");

    // Non-object inner pair
    const err3 = assertThrows(
      () => new URLSearchParams([badVal] as unknown as string[][]),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err3.code, "ERR_INVALID_TUPLE");

    // Non-object inner iterator
    const err4 = assertThrows(
      () =>
        new URLSearchParams(
          [{ [Symbol.iterator]: () => badVal }] as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err4.code, "ERR_INVALID_TUPLE");

    // Non-object inner iterator result
    const err5 = assertThrows(
      () =>
        new URLSearchParams(
          [
            { [Symbol.iterator]: () => ({ next: () => badVal }) },
          ] as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err5.code, "ERR_INVALID_TUPLE");

    // Non-callable outer/inner iter.next
    const err6 = assertThrows(
      () =>
        new URLSearchParams(
          {
            [Symbol.iterator]: () => ({ next: badVal }),
          } as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err6.code, "ERR_INVALID_TUPLE");

    const err7 = assertThrows(
      () =>
        new URLSearchParams(
          [
            { [Symbol.iterator]: () => ({ next: badVal }) },
          ] as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err7.code, "ERR_INVALID_TUPLE");
  }

  // Non-callable inner [Symbol.iterator] (including null and undefined)
  for (const badMethod of [null, undefined, 123]) {
    const err = assertThrows(
      () =>
        new URLSearchParams(
          [{ [Symbol.iterator]: badMethod }] as unknown as string[][],
        ),
      TypeError,
    ) as TypeError & { code?: string };
    assertEquals(err.code, "ERR_INVALID_TUPLE");
  }

  // Boxed String object is an object iterable of characters
  assertEquals(
    new URLSearchParams([new String("ab")] as unknown as string[][]).toString(),
    "a=b",
  );
});

Deno.test(function urlSearchParamsRecordOrderingAndEdgeCases() {
  const proxy = new Proxy({ 1: "one", 2: "two", a: "3" }, {
    ownKeys() {
      return ["2", "a", "1"];
    },
  });
  assertEquals(new URLSearchParams(proxy).toString(), "2=two&a=3&1=one");

  // Trap ordering: ownKeys -> getOwnPropertyDescriptor -> get
  const events: string[] = [];
  const traced = new Proxy({ "2": "two", a: "3" }, {
    ownKeys(target) {
      events.push("ownKeys");
      return Reflect.ownKeys(target);
    },
    getOwnPropertyDescriptor(target, prop) {
      events.push(`desc:${String(prop)}`);
      return Reflect.getOwnPropertyDescriptor(target, prop);
    },
    get(target, prop, receiver) {
      events.push(`get:${String(prop)}`);
      return Reflect.get(target, prop, receiver);
    },
  });
  assertEquals(new URLSearchParams(traced).toString(), "2=two&a=3");
  assertEquals(events, [
    "get:Symbol(Symbol.iterator)",
    "ownKeys",
    "desc:2",
    "get:2",
    "desc:a",
    "get:a",
  ]);

  // Duplicate keys after USVString lone-surrogate replacement overwrite in place
  const k1 = "\uD800";
  const k2 = "\uD801";
  const surrogates = { [k1]: "first", x: "mid", [k2]: "second" };
  assertEquals(
    new URLSearchParams(surrogates).toString(),
    "%EF%BF%BD=second&x=mid",
  );

  // Null/undefined [Symbol.iterator] selects the record overload; when
  // non-enumerable it is skipped, and when enumerable USVString throws on it.
  const nullIter = { a: "1" };
  Object.defineProperty(nullIter, Symbol.iterator, {
    value: null,
    enumerable: false,
  });
  assertEquals(
    new URLSearchParams(nullIter as unknown as Record<string, string>)
      .toString(),
    "a=1",
  );
  const undefIter = { a: "1" };
  Object.defineProperty(undefIter, Symbol.iterator, {
    value: undefined,
    enumerable: false,
  });
  assertEquals(
    new URLSearchParams(undefIter as unknown as Record<string, string>)
      .toString(),
    "a=1",
  );
  assertThrows(
    () =>
      new URLSearchParams(
        { [Symbol.iterator]: null, a: "1" } as unknown as Record<
          string,
          string
        >,
      ),
    TypeError,
  );

  // Non-enumerable string and Symbol keys are skipped; inherited props ignored
  const proto = { inherited: "nope" };
  const obj = Object.create(proto);
  const nonEnumSym = Symbol("nonEnum");
  Object.defineProperty(obj, "hidden", { value: "secret", enumerable: false });
  Object.defineProperty(obj, nonEnumSym, { value: "sym", enumerable: false });
  obj.visible = "yes";
  assertEquals(new URLSearchParams(obj).toString(), "visible=yes");

  // Enumerable Symbol key throws TypeError before reading its value
  let symValueRead = false;
  const sym = Symbol("enum");
  const withEnumSym = {};
  Object.defineProperty(withEnumSym, sym, {
    enumerable: true,
    get() {
      symValueRead = true;
      return "v";
    },
  });
  assertThrows(
    () => new URLSearchParams(withEnumSym as Record<string, string>),
    TypeError,
  );
  assertEquals(symValueRead, false);

  // Special object property names handled without prototype pollution
  const specials: Record<string, string> = Object.create(null);
  specials["__proto__"] = "p";
  specials["constructor"] = "c";
  specials["toString"] = "t";
  specials["hasOwnProperty"] = "h";
  assertEquals(
    new URLSearchParams(specials).toString(),
    "__proto__=p&constructor=c&toString=t&hasOwnProperty=h",
  );

  // Function object as record or iterable
  const fnRecord = Object.assign(() => {}, { a: "1" });
  assertEquals(
    new URLSearchParams(fnRecord as unknown as Record<string, string>)
      .toString(),
    "a=1",
  );
  const fnIter = Object.assign(() => {}, {
    [Symbol.iterator]: function* () {
      yield ["k", "v"];
    },
  });
  assertEquals(
    new URLSearchParams(fnIter as unknown as string[][]).toString(),
    "k=v",
  );
});

Deno.test(function urlSearchParamsResistsTamperedPrimordials() {
  const origCall = Function.prototype.call;
  const origMapGet = Map.prototype.get;
  const origMapSet = Map.prototype.set;
  const origArrayPush = Array.prototype.push;
  let seqResult = "";
  let recResult = "";
  try {
    Function.prototype.call = () => {
      throw new Error("tampered call");
    };
    Map.prototype.get = () => {
      throw new Error("tampered map get");
    };
    Map.prototype.set = () => {
      throw new Error("tampered map set");
    };
    Array.prototype.push = () => {
      throw new Error("tampered push");
    };
    seqResult = new URLSearchParams([["a", "1"], ["b", "2"]]).toString();
    recResult = new URLSearchParams({ x: "1", y: "2" }).toString();
  } finally {
    Function.prototype.call = origCall;
    Map.prototype.get = origMapGet;
    Map.prototype.set = origMapSet;
    Array.prototype.push = origArrayPush;
  }
  assertEquals(seqResult, "a=1&b=2");
  assertEquals(recResult, "x=1&y=2");
});
