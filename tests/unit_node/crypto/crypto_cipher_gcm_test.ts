// Copyright 2018-2026 the Deno authors. MIT license.

import crypto from "node:crypto";
import { Buffer } from "node:buffer";
import testVectors128 from "./gcmEncryptExtIV128.json" with { type: "json" };
import testVectors256 from "./gcmEncryptExtIV256.json" with { type: "json" };
import { assertEquals, assertThrows } from "@std/assert";

const aesGcm = (bits: string, key: Uint8Array) => {
  const ALGO = bits == "128" ? `aes-128-gcm` : `aes-256-gcm`;

  // encrypt returns base64-encoded ciphertext
  const encrypt = (
    iv: Uint8Array,
    str: string,
    aad: Uint8Array,
  ): [string, Buffer] => {
    const cipher = crypto.createCipheriv(ALGO, key, iv);
    cipher.setAAD(aad);
    let encBuf = cipher.update(str, "base64");
    const finalBuf = cipher.final();
    encBuf = Buffer.concat([encBuf, finalBuf]);
    return [encBuf.toString("base64"), cipher.getAuthTag()];
  };

  const decrypt = (
    enc: string,
    iv: Uint8Array,
    aad: Uint8Array,
    authTag: Uint8Array,
  ) => {
    const decipher = crypto.createDecipheriv(ALGO, key, iv);
    decipher.setAuthTag(authTag);
    decipher.setAAD(aad);
    let buf = decipher.update(enc, "base64");
    const finalBuf = decipher.final();
    buf = Buffer.concat([buf, finalBuf]);

    return buf.toString("base64");
  };

  return {
    encrypt,
    decrypt,
  };
};

type TestVector = {
  key: Uint8Array;
  nonce: Uint8Array;
  aad: Uint8Array;
  plaintext: string;
  ciphertext: string;
  tag: Uint8Array;
};

for (
  // NIST CAVS vectors
  const [bits, vectors] of Object.entries({
    // <https://csrc.nist.gov/Projects/cryptographic-algorithm-validation-program/CAVP-TESTING-BLOCK-CIPHER-MODES>
    //
    // From: `gcmEncryptExtIV128.rsp`
    128: testVectors128,
    // <https://csrc.nist.gov/Projects/cryptographic-algorithm-validation-program/CAVP-TESTING-BLOCK-CIPHER-MODES>
    //
    // From: `gcmEncryptExtIV256.rsp`
    256: testVectors256,
  })
) {
  for (let i = 0; i < vectors.length; i++) {
    const rawTest = vectors[i];
    const test: TestVector = {
      key: new Uint8Array(rawTest.key),
      nonce: new Uint8Array(rawTest.nonce),
      aad: new Uint8Array(rawTest.aad),
      plaintext: Buffer.from(rawTest.plaintext).toString("base64"),
      ciphertext: Buffer.from(rawTest.ciphertext).toString("base64"),
      tag: new Uint8Array(rawTest.tag),
    };

    Deno.test({
      name: `aes-${bits}-gcm encrypt ${i + 1}/${vectors.length}`,
      fn() {
        const cipher = aesGcm(bits, test.key);
        const [enc, tag] = cipher.encrypt(test.nonce, test.plaintext, test.aad);
        assertEquals(enc, test.ciphertext);
        assertEquals(new Uint8Array(tag), test.tag);
      },
    });

    Deno.test({
      name: `aes-${bits}-gcm decrypt ${i + 1}/${vectors.length}`,
      fn() {
        const cipher = aesGcm(bits, test.key);
        const plaintext = cipher.decrypt(
          test.ciphertext,
          test.nonce,
          test.aad,
          test.tag,
        );
        assertEquals(plaintext, test.plaintext);
      },
    });
  }
}

Deno.test({
  name: "aes-128-gcm encrypt multiple",
  fn() {
    const key = Buffer.alloc(16);
    const nonce = Buffer.alloc(12);

    const gcm = crypto.createCipheriv("aes-128-gcm", key, nonce);

    assertEquals(gcm.update("hello", "utf8", "hex"), "6bedb6a20f");
    assertEquals(gcm.update("world", "utf8", "hex"), "c1cce09f4c");
    gcm.final();
    assertEquals(
      gcm.getAuthTag().toString("hex"),
      "bf6d20a38e0c828bea3de63b7ff1dfbd",
    );
  },
});

// Issue #27441
// https://github.com/denoland/deno/issues/27441
Deno.test({
  name: "aes-256-gcm supports IV of non standard length and auth tag check",
  fn() {
    const decipher = crypto.createDecipheriv(
      "aes-256-gcm",
      Buffer.from("eYLEiLFQnpjYksWTiKpwv2sKhw+WJb5Fo/aY2YqXswc=", "base64"),
      Buffer.from("k5oP3kb8tTbZaL3PxbFWN8ToOb8vfv2b1EuPz1LbmYU=", "base64"), // 256 bits IV
    );
    const decrypted = decipher.update(
      "s0/KBsFec29XLrGbAnLiNA==",
      "base64",
      "utf-8",
    );
    assertEquals(decrypted, "this is a secret");
    assertThrows(
      () => decipher.final(),
      TypeError,
      "Unsupported state or unable to authenticate data",
    );
  },
});

Deno.test({
  name: "aes-128-gcm and aes-256-gcm with setAutoPadding(false)",
  fn() {
    for (const bits of ["128", "256"] as const) {
      const algo = `aes-${bits}-gcm` as const;
      const keyLen = bits === "128" ? 16 : 32;
      const key = Buffer.alloc(keyLen, 0xaa);
      const iv = Buffer.alloc(12, 0xbb);
      const plaintext = "Hello, GCM with setAutoPadding(false)!";

      // Encrypt
      const cipher = crypto.createCipheriv(algo, key, iv);
      cipher.setAutoPadding(false);
      const encrypted = Buffer.concat([
        cipher.update(plaintext, "utf8"),
        cipher.final(),
      ]);
      const authTag = cipher.getAuthTag();

      // Decrypt
      const decipher = crypto.createDecipheriv(algo, key, iv);
      decipher.setAutoPadding(false);
      decipher.setAuthTag(authTag);
      const decrypted = Buffer.concat([
        decipher.update(encrypted),
        decipher.final(),
      ]);

      assertEquals(decrypted.toString("utf8"), plaintext);
    }
  },
});

Deno.test({
  name: "aes gcm with invalid key length",
  fn() {
    assertThrows(
      () => {
        crypto.createCipheriv(
          "aes-128-gcm",
          Buffer.alloc(15),
          Buffer.alloc(12),
        );
      },
      Error,
      "Invalid key length",
    );

    assertThrows(
      () => {
        crypto.createCipheriv(
          "aes-256-gcm",
          Buffer.alloc(31),
          Buffer.alloc(12),
        );
      },
      Error,
      "Invalid key length",
    );
  },
});

Deno.test({
  name: "aes gcm rejects empty IV",
  fn() {
    for (const algo of ["aes-128-gcm", "aes-256-gcm"] as const) {
      const keyLen = algo === "aes-128-gcm" ? 16 : 32;
      assertThrows(
        () =>
          crypto.createCipheriv(algo, Buffer.alloc(keyLen), Buffer.alloc(0)),
        TypeError,
        "Invalid initialization vector",
      );
      assertThrows(
        () =>
          crypto.createDecipheriv(algo, Buffer.alloc(keyLen), Buffer.alloc(0)),
        TypeError,
        "Invalid initialization vector",
      );
    }
  },
});

Deno.test({
  name: "aes gcm setAuthTag validates tag length",
  fn() {
    const invalidLengths = [0, 1, 2, 3, 5, 6, 7, 9, 10, 11, 17];
    for (const length of invalidLengths) {
      const d = crypto.createDecipheriv(
        "aes-128-gcm",
        Buffer.alloc(16),
        Buffer.alloc(12),
      );
      assertThrows(
        () => d.setAuthTag(Buffer.alloc(length)),
        TypeError,
        "Invalid authentication tag length",
      );
      // Finalize to release the underlying resource.
      try {
        d.final();
      } catch {
        // final() throws because no valid auth tag was set — that's expected.
      }
    }

    // Valid lengths should not throw — use a full encrypt/decrypt cycle
    // to avoid leaking resources.
    for (const length of [4, 8, 12, 13, 14, 15, 16]) {
      const key = Buffer.alloc(16);
      const iv = Buffer.alloc(12);
      const cipher = crypto.createCipheriv("aes-128-gcm", key, iv, {
        authTagLength: length,
      });
      cipher.final();
      const tag = cipher.getAuthTag();

      const d = crypto.createDecipheriv("aes-128-gcm", key, iv, {
        authTagLength: length,
      });
      d.setAuthTag(tag);
      d.final();
    }
  },
});

Deno.test({
  name: "aes gcm setAuthTag cannot be called twice",
  fn() {
    const key = Buffer.alloc(16);
    const iv = Buffer.alloc(12);
    const cipher = crypto.createCipheriv("aes-128-gcm", key, iv);
    cipher.final();
    const tag = cipher.getAuthTag();

    const d = crypto.createDecipheriv("aes-128-gcm", key, iv);
    d.setAuthTag(tag);
    assertThrows(
      () => d.setAuthTag(tag),
      Error,
      "Invalid state",
    );
    d.final();
  },
});

Deno.test({
  name: "aes gcm setAAD cannot be called after final",
  fn() {
    const cipher = crypto.createCipheriv(
      "aes-128-gcm",
      Buffer.alloc(16),
      Buffer.alloc(12),
    );
    cipher.final();
    assertThrows(
      () => cipher.setAAD(Buffer.from("aad")),
      Error,
      "Invalid state",
    );
  },
});

Deno.test({
  name: "aes gcm joins the AAD of repeated setAAD calls",
  fn() {
    const key = Buffer.alloc(32, 0x42);
    const iv = Buffer.alloc(12, 0x24);
    const cipher = crypto.createCipheriv("aes-256-gcm", key, iv);
    cipher.setAAD(Buffer.from("first"));
    cipher.setAAD(Buffer.from("second"));
    const ciphertext = Buffer.concat([
      cipher.update(Buffer.from("hello world")),
      cipher.final(),
    ]);
    // Node.js 24 output
    assertEquals(ciphertext.toString("hex"), "7df4a82d86e6b151548446");
    assertEquals(
      cipher.getAuthTag().toString("hex"),
      "be3b824bdbd51171c645eea516559827",
    );

    const decipher = crypto.createDecipheriv("aes-256-gcm", key, iv);
    decipher.setAAD(Buffer.from("firstsecond"));
    decipher.setAuthTag(cipher.getAuthTag());
    const plaintext = Buffer.concat([
      decipher.update(ciphertext),
      decipher.final(),
    ]);
    assertEquals(plaintext.toString(), "hello world");
  },
});

Deno.test({
  name: "aes gcm getAuthTag before final throws state error",
  fn() {
    const cipher = crypto.createCipheriv(
      "aes-128-gcm",
      Buffer.alloc(16),
      Buffer.alloc(12),
    );
    cipher.update("data", "utf8");
    assertThrows(
      () => cipher.getAuthTag(),
      Error,
      "Invalid state",
    );
    cipher.final();
  },
});
