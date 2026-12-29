// Copyright 2018-2026 the Deno authors. MIT license.
import { assertEquals } from "@std/assert";
import { parse, stringify } from "node:querystring";

Deno.test({
  name: "stringify",
  fn() {
    assertEquals(
      stringify({
        a: "hello",
        b: 5,
        c: true,
        d: ["foo", "bar"],
      }),
      "a=hello&b=5&c=true&d=foo&d=bar",
    );
  },
});

Deno.test({
  name: "parse",
  fn() {
    assertEquals(parse("a=hello&b=5&c=true&d=foo&d=bar"), {
      a: "hello",
      b: "5",
      c: "true",
      d: ["foo", "bar"],
    });
  },
});

// https://github.com/denoland/deno/issues/21734
Deno.test({
  name: "stringify options no encode",
  fn() {
    assertEquals(
      stringify(
        {
          a: "hello",
          b: 5,
          c: true,
          d: ["foo", "bar"],
        },
        "&",
        "=",
        {},
      ),
      "a=hello&b=5&c=true&d=foo&d=bar",
    );
  },
});

Deno.test({
  name: "parse resets encoded flags between pairs",
  fn() {
    // A literal "%" plus non-ASCII in a later pair must not be decoded
    // (and corrupted) just because an earlier pair was percent-encoded.
    assertEquals(parse("a=%41&b=%€"), { a: "A", b: "%€" });
    assertEquals(parse("%41=x&%€=y"), { A: "x", "%€": "y" });
    assertEquals(parse("q=%41&discount=50%+€"), {
      q: "A",
      discount: "50% €",
    });
  },
});
