// Copyright 2018-2026 the Deno authors. MIT license.
import sqlite, { backup, DatabaseSync } from "node:sqlite";
import {
  assert,
  assertEquals,
  assertStrictEquals,
  assertStringIncludes,
  assertThrows,
} from "@std/assert";
import * as nodeAssert from "node:assert";
import { Buffer } from "node:buffer";
import { writeFileSync } from "node:fs";

const tempDir = Deno.makeTempDirSync();

type DatabaseSyncWithAuthorizer = DatabaseSync & {
  setAuthorizer(callback: (() => number) | null): void;
};

const populate = (db: DatabaseSync, rows: number) => {
  db.exec("CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT)");
  let values = "";
  for (let i = 0; i < rows; i++) {
    values += `(${i}, 'Name ${i}'),`;
  }
  values = values.slice(0, -1); // Remove trailing comma
  db.exec(`INSERT INTO test (id, name) VALUES ${values}`);
};

Deno.test("[node/sqlite] sqlite-type symbol", () => {
  const db = new DatabaseSync(":memory:");
  const sqliteTypeSymbol = Symbol.for("sqlite-type");

  // @ts-ignore `sqliteTypeSymbol` is not available in `@types:node` for version 24.3
  assertEquals(db[sqliteTypeSymbol], "node:sqlite");

  db.close();
});

Deno.test("[node/sqlite] in-memory databases", () => {
  const db1 = new DatabaseSync(":memory:");
  const db2 = new DatabaseSync(":memory:");
  assertEquals(
    db1.exec("CREATE TABLE data(key INTEGER PRIMARY KEY);"),
    undefined,
  );
  db1.exec("INSERT INTO data (key) VALUES (1);");

  db2.exec("CREATE TABLE data(key INTEGER PRIMARY KEY);");
  db2.exec("INSERT INTO data (key) VALUES (1);");

  assertEquals(db1.prepare("SELECT * FROM data").all(), [{
    key: 1,
    __proto__: null,
  }]);
  assertEquals(db2.prepare("SELECT * FROM data").all(), [{
    key: 1,
    __proto__: null,
  }]);
});

Deno.test("[node/sqlite] Errors originating from SQLite should be thrown", () => {
  const db = new DatabaseSync(":memory:");
  db.exec(`
    CREATE TABLE test(
      key INTEGER PRIMARY KEY
    ) STRICT;
  `);
  const stmt = db.prepare("INSERT INTO test(key) VALUES(?)");
  assertEquals(stmt.run(1), { lastInsertRowid: 1, changes: 1 });

  assertThrows(() => stmt.run(1), Error);
});

Deno.test(
  {
    permissions: { read: true, write: true },
    name: "[node/sqlite] PRAGMAs are supported",
  },
  () => {
    const db = new DatabaseSync(`${tempDir}/test.db`);

    assertEquals(db.prepare("PRAGMA journal_mode = WAL").get(), {
      journal_mode: "wal",
      __proto__: null,
    });

    db.close();
  },
);

Deno.test({
  permissions: {
    read: true,
    write: true,
    run: [Deno.execPath()],
  },
  name: "[node/sqlite] DatabaseSync does not follow symlink database paths",
  async fn() {
    const dir = Deno.makeTempDirSync({ prefix: "node_sqlite_symlink" });
    try {
      const allowedDir = `${dir}/allowed`;
      const outsideDir = `${dir}/outside`;
      const runner = `${allowedDir}/runner.ts`;
      Deno.mkdirSync(allowedDir);
      Deno.mkdirSync(outsideDir);
      Deno.writeTextFileSync(
        runner,
        `import { DatabaseSync } from "node:sqlite";
const db = new DatabaseSync(Deno.args[1], {
  readOnly: Deno.args[0] === "read",
});
db.close();
`,
      );

      const openDatabase = (
        mode: "read" | "write",
        path: string,
      ) =>
        new Deno.Command(Deno.execPath(), {
          clearEnv: true,
          args: [
            "run",
            "--quiet",
            `--allow-read=${allowedDir}`,
            `--deny-read=${allowedDir}/directory-link/denied`,
            ...(mode === "write"
              ? [
                `--allow-write=${allowedDir}`,
                `--deny-write=${allowedDir}/directory-link/denied`,
              ]
              : []),
            runner,
            mode,
            path,
          ],
          stdout: "piped",
          stderr: "piped",
        }).output();
      const assertRefused = async (
        mode: "read" | "write",
        path: string,
      ) => {
        const result = await openDatabase(mode, path);
        assertEquals(
          result.code,
          1,
          new TextDecoder().decode(result.stderr),
        );
        assertStringIncludes(
          new TextDecoder().decode(result.stderr),
          "unable to open database file",
        );
      };

      const regularPath = `${allowedDir}/regular.db`;
      const regularResult = await openDatabase("write", regularPath);
      assertEquals(
        regularResult.code,
        0,
        new TextDecoder().decode(regularResult.stderr),
      );
      assert(Deno.statSync(regularPath).isFile);

      const writeTarget = `${outsideDir}/write-target.db`;
      const writeLink = `${allowedDir}/write-link.db`;
      Deno.symlinkSync(writeTarget, writeLink, { type: "file" });
      await assertRefused("write", writeLink);
      assertThrows(
        () => Deno.statSync(writeTarget),
        Deno.errors.NotFound,
      );

      const directoryLink = `${allowedDir}/directory-link`;
      const nestedTarget = `${outsideDir}/nested-target.db`;
      Deno.symlinkSync(outsideDir, directoryLink, { type: "dir" });
      await assertRefused("write", `${directoryLink}/nested-target.db`);
      assertThrows(
        () => Deno.statSync(nestedTarget),
        Deno.errors.NotFound,
      );

      const readTarget = `${outsideDir}/read-target.db`;
      const readTargetDb = new DatabaseSync(readTarget);
      readTargetDb.exec("CREATE TABLE data(value TEXT)");
      readTargetDb.close();
      const readLink = `${allowedDir}/read-link.db`;
      Deno.symlinkSync(readTarget, readLink, { type: "file" });
      await assertRefused("read", readLink);
    } finally {
      Deno.removeSync(dir, { recursive: true });
    }
  },
});

Deno.test("[node/sqlite] StatementSync bind bigints", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data(key INTEGER PRIMARY KEY);");

  const stmt = db.prepare("INSERT INTO data (key) VALUES (?)");
  assertEquals(stmt.run(100n), { lastInsertRowid: 100, changes: 1 });
  db.close();
});

Deno.test("[node/sqlite] StatementSync read bigints are supported", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data(key INTEGER PRIMARY KEY);");
  db.exec("INSERT INTO data (key) VALUES (1);");

  const stmt = db.prepare("SELECT * FROM data");
  assertEquals(stmt.get(), { key: 1, __proto__: null });

  stmt.setReadBigInts(true);
  assertEquals(stmt.get(), { key: 1n, __proto__: null });

  assertEquals(stmt.sourceSQL, "SELECT * FROM data");
  assertEquals(stmt.expandedSQL, "SELECT * FROM data");
});

Deno.test("[node/sqlite] createSession and changesets", () => {
  const db = new DatabaseSync(":memory:");
  const session = db.createSession();

  db.exec("CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT)");
  db.exec("INSERT INTO test (name) VALUES ('foo')");

  assert(session.changeset() instanceof Uint8Array);
  assert(session.patchset() instanceof Uint8Array);

  assert(session.changeset().byteLength > 0);
  assert(session.patchset().byteLength > 0);

  session.close();

  // Use after close shoud throw.
  assertThrows(() => session.changeset(), Error, "session is not open");
  // Close after close should throw.
  assertThrows(() => session.close(), Error, "session is not open");

  db.close();
  assertThrows(() => session.close(), Error, "database is not open");
});

Deno.test("[node/sqlite] createSession rejects null bytes in options", () => {
  using db = new DatabaseSync(":memory:");

  nodeAssert.throws(() => db.createSession({ db: "main\0" }), {
    code: "ERR_INVALID_ARG_VALUE",
  });
  nodeAssert.throws(() => db.createSession({ table: "data\0" }), {
    code: "ERR_INVALID_ARG_VALUE",
  });

  const session = db.createSession();
  assert(session.changeset() instanceof Uint8Array);
  session.close();
});

Deno.test("[node/sqlite] StatementSync integer too large", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data(key INTEGER PRIMARY KEY);");
  db.prepare("INSERT INTO data (key) VALUES (?)").run(
    Number.MAX_SAFE_INTEGER + 1,
  );

  assertThrows(() => db.prepare("SELECT * FROM data").get());
});

Deno.test("[node/sqlite] StatementSync blob are Uint8Array", () => {
  const db = new DatabaseSync(":memory:");
  const obj = db.prepare("select cast('test' as blob)").all();

  assertEquals(obj.length, 1);
  const row = obj[0] as Record<string, Uint8Array>;
  assert(row["cast('test' as blob)"] instanceof Uint8Array);
});

Deno.test("[node/sqlite] StatementSync TEXT keeps embedded NUL", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE t (value TEXT) STRICT");
  db.prepare("INSERT INTO t VALUES (?), (?)").run("a\0b", "");

  const rows = db.prepare("SELECT value, hex(value) AS hex FROM t").all();
  assertStrictEquals(rows.length, 2);
  assertStrictEquals(rows[0].value, "a\0b");
  assertStrictEquals(rows[0].hex, "610062");
  assertStrictEquals(rows[1].value, "");
  db.close();
});

Deno.test({
  name: "[node/sqlite] sqlite permissions",
  permissions: { read: false, write: false },
  fn() {
    assertThrows(() => {
      new DatabaseSync("test.db");
    }, Deno.errors.NotCapable);
    assertThrows(() => {
      new DatabaseSync("test.db", { readOnly: true });
    }, Deno.errors.NotCapable);
  },
});

Deno.test({
  name: "[node/sqlite] readOnly database",
  permissions: { read: true, write: true },
  fn() {
    {
      const db = new DatabaseSync(`${tempDir}/test3.db`);
      db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY)");
      db.close();
    }
    {
      const db = new DatabaseSync(`${tempDir}/test3.db`, {
        readOnly: true,
      });
      assertThrows(
        () => {
          db.exec("CREATE TABLE test(key INTEGER PRIMARY KEY)");
        },
        Error,
        "attempt to write a readonly database",
      );
      db.close();
    }
    {
      const db = new DatabaseSync(":memory:");
      assertThrows(
        () => {
          db.exec("ATTACH DATABASE 'test.db' AS test");
        },
        Error,
        "too many attached databases - max 0",
      );
      db.close();
    }
  },
});

Deno.test("[node/sqlite] applyChangeset across databases", () => {
  const sourceDb = new DatabaseSync(":memory:");
  const targetDb = new DatabaseSync(":memory:");

  sourceDb.exec("CREATE TABLE data(key INTEGER PRIMARY KEY, value TEXT)");
  targetDb.exec("CREATE TABLE data(key INTEGER PRIMARY KEY, value TEXT)");

  const session = sourceDb.createSession();

  const insert = sourceDb.prepare(
    "INSERT INTO data (key, value) VALUES (?, ?)",
  );
  insert.run(1, "hello");
  insert.run(2, "world");

  const changeset = session.changeset();
  targetDb.applyChangeset(changeset, {
    filter: (e) => e === "data",
    // @ts-ignore: types are not up to date
    onConflict: () => sqlite.constants.SQLITE_CHANGESET_ABORT,
  });

  const stmt = targetDb.prepare("SELECT * FROM data");
  assertEquals(stmt.all(), [
    { key: 1, value: "hello", __proto__: null },
    { key: 2, value: "world", __proto__: null },
  ]);
});

Deno.test("[node/sqlite] exec should execute batch statements", () => {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE one(id int PRIMARY KEY) STRICT;
CREATE TABLE two(id int PRIMARY KEY) STRICT;`);

  const table = db.prepare(
    `SELECT name FROM sqlite_master WHERE type='table'`,
  ).all();
  assertEquals(table.length, 2);

  db.close();
});

Deno.test("[node/sqlite] query should handle mixed positional and named parameters", () => {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE one(variable1 TEXT, variable2 INT, variable3 INT)`);
  db.exec(
    `INSERT INTO one (variable1, variable2, variable3) VALUES ('test', 1 , 2);`,
  );

  const query = "SELECT * FROM one WHERE variable1=:var1 AND variable2=:var2 ";
  const result = db.prepare(query).all({ var1: "test", var2: 1 });
  assertEquals(result, [{
    __proto__: null,
    variable1: "test",
    variable2: 1,
    variable3: 2,
  }]);

  const result2 = db.prepare(query).all({ var2: 1, var1: "test" });
  assertEquals(result2, [{
    __proto__: null,
    variable1: "test",
    variable2: 1,
    variable3: 2,
  }]);

  const stmt = db.prepare(query);
  stmt.setAllowBareNamedParameters(false);
  assertThrows(() => {
    stmt.all({ var1: "test", var2: 1 });
  });

  db.close();
});

Deno.test("[node/sqlite] StatementSync handles named parameter access failures", () => {
  using db = new DatabaseSync(":memory:");
  const statement = db.prepare("SELECT :value AS value");

  assertThrows(
    () =>
      statement.get(
        new Proxy({}, {
          ownKeys() {
            throw new Error("ownKeys failed");
          },
        }),
      ),
    Error,
  );
  assertThrows(
    () =>
      statement.get({
        get value(): number {
          throw new Error("getter failed");
        },
      }),
    Error,
  );
  assertThrows(() => statement.get({ "value\0suffix": 1 }), TypeError);

  assertEquals(statement.get({ value: 1 }), {
    value: 1,
    __proto__: null,
  });
});

for (const method of ["get", "all", "run", "iterate"] as const) {
  for (const trap of ["ownKeys", "getOwnPropertyDescriptor", "get"] as const) {
    for (const catchError of [false, true]) {
      Deno.test(`[node/sqlite] ${method} prevents close during parameter ${trap} (caught=${catchError})`, () => {
        using db = new DatabaseSync(":memory:");
        const statement = db.prepare("SELECT :a AS a, :b AS b, ? AS c");
        let calls = 0;
        const params = new Proxy({ a: 1, b: 2 }, {
          [trap](target: { a: number; b: number }, key: "a" | "b") {
            calls++;
            const error = assertThrows(() => db.close(), Error);
            assertEquals(
              (error as Error & { code: string }).code,
              "ERR_INVALID_STATE",
            );
            if (!catchError) throw error;
            if (trap === "ownKeys") return Reflect.ownKeys(target);
            if (trap === "getOwnPropertyDescriptor") {
              return Reflect.getOwnPropertyDescriptor(target, key);
            }
            return target[key];
          },
        });
        if (catchError) {
          const result = statement[method](params, 3);
          if (method === "iterate") {
            assertEquals(Array.from(result as Iterable<unknown>), [{
              a: 1,
              b: 2,
              c: 3,
              __proto__: null,
            }]);
          } else if (method !== "run") {
            const row = { a: 1, b: 2, c: 3, __proto__: null };
            assertEquals(result, method === "all" ? [row] : row);
          }
        } else {
          assertThrows(() => statement[method](params, 3), Error);
        }
        assert(calls > 0);
        assertEquals(statement.get({ a: 4, b: 5 }, 6), {
          a: 4,
          b: 5,
          c: 6,
          __proto__: null,
        });
      });
    }
  }
}

Deno.test("[node/sqlite] parameter getters cannot re-enter their statement", () => {
  using db = new DatabaseSync(":memory:");
  const statement = db.prepare("SELECT :value AS value");
  const iterator = statement.iterate({ value: 0 });
  const other = db.prepare("SELECT 2 AS value");
  assertEquals(
    statement.get({
      get value() {
        for (const method of ["get", "all", "run", "iterate"] as const) {
          nodeAssert.throws(() => statement[method]({ value: 9 }), {
            code: "ERR_INVALID_STATE",
            message: "statement is already in use",
          });
        }
        nodeAssert.throws(() => iterator.next(), {
          code: "ERR_INVALID_STATE",
        });
        nodeAssert.throws(() => iterator.return?.(), {
          code: "ERR_INVALID_STATE",
        });
        assertEquals(other.get(), { value: 2, __proto__: null });
        return 1;
      },
    }),
    { value: 1, __proto__: null },
  );
  assertEquals(statement.get({ value: 3 }), { value: 3, __proto__: null });
});

Deno.test("[node/sqlite] deserialize cannot finalize a statement during binding", () => {
  using db = new DatabaseSync(":memory:");
  const statement = db.prepare("SELECT :value AS value");
  assertEquals(
    statement.get({
      get value() {
        nodeAssert.throws(() => db.deserialize(new Uint8Array([1])), {
          code: "ERR_INVALID_STATE",
        });
        return 1;
      },
    }),
    { value: 1, __proto__: null },
  );
});

for (const callback of ["scalar", "start", "step", "result"] as const) {
  for (const method of ["get", "all", "run", "iterate"] as const) {
    Deno.test(`[node/sqlite] ${method} prevents statement re-entry from ${callback}`, () => {
      using db = new DatabaseSync(":memory:");
      const other = db.prepare("SELECT 42 AS value");
      let calls = 0;
      const reenter = () => {
        calls++;
        for (const nested of ["get", "all", "run", "iterate"] as const) {
          nodeAssert.throws(() => statement[nested](), {
            code: "ERR_INVALID_STATE",
            message: "statement is already in use",
          });
        }
        if (iterator) {
          const currentIterator = iterator;
          nodeAssert.throws(() => currentIterator.next(), {
            code: "ERR_INVALID_STATE",
            message: "statement is already in use",
          });
          nodeAssert.throws(() => currentIterator.return?.(), {
            code: "ERR_INVALID_STATE",
            message: "statement is already in use",
          });
        }
        assertEquals(other.get(), { value: 42, __proto__: null });
      };
      if (callback === "scalar") {
        db.function("test_reentry", (_value) => {
          reenter();
          return 1;
        });
      } else {
        db.aggregate("test_reentry", {
          start: callback === "start"
            ? () => {
              reenter();
              return 0;
            }
            : 0,
          step(acc, _value) {
            if (callback === "step") reenter();
            return (acc as number) + 1;
          },
          result(acc) {
            if (callback === "result") reenter();
            return acc;
          },
        });
      }
      const statement = db.prepare("SELECT test_reentry(1) AS value");
      let iterator: ReturnType<typeof statement.iterate> | undefined;
      if (method === "iterate") {
        iterator = statement.iterate();
        assertEquals(Array.from(iterator), [{ value: 1, __proto__: null }]);
        iterator = undefined;
      } else {
        const result = statement[method]();
        if (method !== "run") {
          const row = { value: 1, __proto__: null };
          assertEquals(result, method === "all" ? [row] : row);
        }
      }
      assert(calls > 0);
      assertEquals(statement.get(), { value: 1, __proto__: null });
    });
  }
}

Deno.test("[node/sqlite] statements can be reused after uncaught re-entry errors", () => {
  using db = new DatabaseSync(":memory:");
  let reenter = true;
  db.aggregate("test_reentry", {
    start: 0,
    step(acc, _value) {
      if (reenter) statement.iterate();
      return (acc as number) + 1;
    },
  });
  const statement = db.prepare("SELECT test_reentry(1) AS value");
  for (const method of ["get", "all", "run", "iterate"] as const) {
    reenter = true;
    const execute = () => {
      if (method === "iterate") statement.iterate().next();
      else statement[method]();
    };
    nodeAssert.throws(execute, {
      code: "ERR_INVALID_STATE",
      message: "statement is already in use",
    });
    reenter = false;
    assertEquals(statement.get(), { value: 1, __proto__: null });
  }
});

Deno.test("[node/sqlite] StatementSync unknown named parameters should throw", () => {
  const db = new DatabaseSync(":memory:");
  db.exec(
    "CREATE TABLE foo (id INTEGER PRIMARY KEY, variable1 TEXT NOT NULL, variable2 INT NOT NULL)",
  );

  const stmt = db.prepare(
    "INSERT INTO foo (variable1, variable2) VALUES (:variable1, :variable2) RETURNING id",
  );

  assertThrows(() =>
    stmt.run(
      { variable1: "bar", variable2: 1, variable3: "baz" },
    )
  );

  db.close();
});

// https://github.com/denoland/deno/issues/31196
Deno.test("[node/sqlite] StatementSync unknown named parameters can be ignored", () => {
  const db = new DatabaseSync(":memory:");
  db.exec(
    "CREATE TABLE foo (id INTEGER PRIMARY KEY, variable1 TEXT NOT NULL, variable2 INT NOT NULL)",
  );

  const stmt = db.prepare(
    "INSERT INTO foo (variable1, variable2) VALUES (:variable1, :variable2) RETURNING id",
  );
  stmt.setAllowUnknownNamedParameters(true);

  const result = stmt.run({ variable1: "bar", variable2: 1, variable3: "baz" });

  assertEquals(result, { lastInsertRowid: 1, changes: 1 });

  db.close();
});

Deno.test("[node/sqlite] StatementSync#iterate", () => {
  const db = new DatabaseSync(":memory:");
  const stmt = db.prepare("SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3");
  // @ts-ignore: types are not up to date
  const iter = stmt.iterate();

  const result = [];
  for (const row of iter) {
    result.push(row);
  }

  assertEquals(result, stmt.all());

  const { done, value } = iter.next();
  assertEquals(done, true);
  assertEquals(value, null);

  db.close();
});

Deno.test("[node/sqlite] iterator creation handles accessor failures", () => {
  using db = new DatabaseSync(":memory:");
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "Iterator");
  assert(descriptor);

  try {
    Object.defineProperty(globalThis, "Iterator", {
      configurable: true,
      get() {
        throw new Error("Iterator getter failed");
      },
    });
    assertThrows(() => db.prepare("SELECT 1").iterate(), Error);
  } finally {
    Object.defineProperty(globalThis, "Iterator", descriptor);
  }

  assertEquals([...db.prepare("SELECT 1 AS value").iterate()], [{
    value: 1,
    __proto__: null,
  }]);
});

// https://github.com/denoland/deno/issues/28187
Deno.test("[node/sqlite] StatementSync for large integers", () => {
  const db = new DatabaseSync(":memory:");
  const result = db.prepare("SELECT 2147483648").get();
  assertEquals(result, { "2147483648": 2147483648, __proto__: null });
  db.close();
});

Deno.test("[node/sqlite] error message", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE foo (a text, b text NOT NULL, c text)");

  assertThrows(
    () => {
      db.prepare("INSERT INTO foo(a, b, c) VALUES (NULL, NULL, NULL)")
        .run();
    },
    Error,
    "NOT NULL constraint failed: foo.b",
  );
});

// https://github.com/denoland/deno/issues/28295
Deno.test("[node/sqlite] StatementSync reset guards don't lock db", () => {
  const db = new DatabaseSync(":memory:");

  db.exec("CREATE TABLE foo(a integer, b text)");
  db.exec("CREATE TABLE bar(a integer, b text)");

  const stmt = db.prepare(
    "SELECT name FROM sqlite_master WHERE type='table' ",
  );

  assertEquals(stmt.get(), { name: "foo", __proto__: null });

  db.exec("DROP TABLE IF EXISTS foo");
});

// https://github.com/denoland/deno/issues/28492
Deno.test("[node/sqlite] StatementSync reset step change metadata", () => {
  const db = new DatabaseSync(":memory:");

  db.exec(`CREATE TABLE people (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  birthdate TEXT NOT NULL
) STRICT`);

  const insertPeople = db.prepare(`
INSERT INTO people
  (name, birthdate)
VALUES
  (:name, :birthdate)
RETURNING id
`);

  const id1 = insertPeople.run({ name: "Flash", birthdate: "1956-07-16" });
  assertEquals(id1, { lastInsertRowid: 1, changes: 1 });
});

Deno.test("[node/sqlite] StatementSync empty blob", () => {
  const db = new DatabaseSync(":memory:");

  db.exec("CREATE TABLE foo(a BLOB NOT NULL)");

  db.prepare("INSERT into foo (a) values (?)")
    .all(new Uint8Array([]));

  const result = db.prepare("SELECT * from foo").get();
  assertEquals(result, { a: new Uint8Array([]), __proto__: null });

  db.close();
});

Deno.test("[node/sqlite] Database close locks", () => {
  const db = new DatabaseSync(`${tempDir}/test4.db`);
  const statement = db.prepare(
    "CREATE TABLE test (key INTEGER PRIMARY KEY, value TEXT)",
  );
  statement.run();
  db.close();
  Deno.removeSync(`${tempDir}/test4.db`);
});

Deno.test("[node/sqlite] Database backup", async () => {
  const db = new DatabaseSync(`${tempDir}/original.db`);

  // Create a table and insert some test data
  db.exec(`
            CREATE TABLE users (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                email TEXT UNIQUE
            )
        `);
  const insertStmt = db.prepare(
    "INSERT INTO users (name, email) VALUES (?, ?)",
  );
  insertStmt.run("John Doe", "john@example.com");
  insertStmt.run("Jane Smith", "jane@example.com");
  insertStmt.run("Bob Wilson", "bob@example.com");

  // Create backup database
  await backup(db, `${tempDir}/backup.db`);

  // Verify backup contains same data
  const backupDb = new DatabaseSync(`${tempDir}/backup.db`);
  const backupSelectStmt = backupDb.prepare(
    "SELECT * FROM users ORDER BY id",
  );
  const backupUsers = backupSelectStmt.all();
  assertEquals(backupUsers.length, 3);
  assertEquals(backupUsers[0].name, "John Doe");
  assertEquals(backupUsers[0].email, "john@example.com");
  assertEquals(backupUsers[1].name, "Jane Smith");
  assertEquals(backupUsers[2].name, "Bob Wilson");

  db.close();
  backupDb.close();

  Deno.removeSync(`${tempDir}/original.db`);
  Deno.removeSync(`${tempDir}/backup.db`);
});

Deno.test("[node/sqlite] DatabaseSync.serialize/deserialize round-trip", () => {
  using src = new DatabaseSync(":memory:");
  src.exec("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)");
  const insert = src.prepare("INSERT INTO t (id, name) VALUES (?, ?)");
  insert.run(1, "a");
  insert.run(2, "b");
  insert.run(3, "c");

  const buf = src.serialize();
  assert(buf instanceof Uint8Array);
  assert(buf.length > 0);

  using dst = new DatabaseSync(":memory:");
  dst.deserialize(buf);
  const rows = dst.prepare("SELECT id, name FROM t ORDER BY id").all();
  assertEquals(rows, [
    { id: 1, name: "a", __proto__: null },
    { id: 2, name: "b", __proto__: null },
    { id: 3, name: "c", __proto__: null },
  ]);

  // deserialize is writable by default
  dst.exec("INSERT INTO t (id, name) VALUES (4, 'd')");
  assertEquals(
    dst.prepare("SELECT name FROM t WHERE id = 4").get(),
    { name: "d", __proto__: null },
  );
});

Deno.test("[node/sqlite] DatabaseSync.serialize with file-backed db", () => {
  const dbPath = `${tempDir}/serialize_file.db`;
  using src = new DatabaseSync(dbPath);
  src.exec("CREATE TABLE t(value TEXT)");
  src.prepare("INSERT INTO t VALUES (?)").run("hello");

  const buf = src.serialize();
  assert(buf instanceof Uint8Array);
  assert(buf.length > 0);
  // SQLite database files start with "SQLite format 3\0"
  assertEquals(buf[0], 0x53);
  assertEquals(buf[1], 0x51);
  assertEquals(buf[2], 0x4c);

  using dst = new DatabaseSync(":memory:");
  dst.deserialize(buf);
  assertEquals(
    dst.prepare("SELECT value FROM t").get(),
    { value: "hello", __proto__: null },
  );

  src.close();
  Deno.removeSync(dbPath);
});

Deno.test("[node/sqlite] DatabaseSync.deserialize readOnly option", () => {
  using src = new DatabaseSync(":memory:");
  src.exec("CREATE TABLE t(value TEXT)");
  src.prepare("INSERT INTO t VALUES (?)").run("read-only");
  const buf = src.serialize();

  using dst = new DatabaseSync(":memory:");
  // @ts-ignore `readOnly` may not be in @types/node yet
  dst.deserialize(buf, { readOnly: true });
  assertEquals(
    dst.prepare("SELECT value FROM t").get(),
    { value: "read-only", __proto__: null },
  );

  assertThrows(
    () => dst.exec("INSERT INTO t VALUES ('nope')"),
    Error,
  );
});

Deno.test("[node/sqlite] DatabaseSync.deserialize accepts Buffer", () => {
  using src = new DatabaseSync(":memory:");
  src.exec("CREATE TABLE t(value INTEGER)");
  src.prepare("INSERT INTO t VALUES (?)").run(42);
  const buf = Buffer.from(src.serialize());

  using dst = new DatabaseSync(":memory:");
  dst.deserialize(buf);
  assertEquals(
    dst.prepare("SELECT value FROM t").get(),
    { value: 42, __proto__: null },
  );
});

Deno.test("[node/sqlite] DatabaseSync.serialize/deserialize input validation", () => {
  using db = new DatabaseSync(":memory:");

  nodeAssert.throws(
    // @ts-expect-error testing invalid input
    () => db.serialize(123),
    { code: "ERR_INVALID_ARG_TYPE" },
  );

  nodeAssert.throws(
    // @ts-expect-error testing invalid input
    () => db.deserialize("not a buffer"),
    { code: "ERR_INVALID_ARG_TYPE" },
  );

  nodeAssert.throws(
    // @ts-expect-error testing invalid input
    () => db.deserialize(new Uint8Array([1, 2, 3]), 42),
    { code: "ERR_INVALID_ARG_TYPE" },
  );
});

Deno.test("[node/sqlite] DatabaseSync.serialize/deserialize after close", () => {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE t(x INTEGER)");
  db.close();

  assertThrows(
    () => db.serialize(),
    Error,
    "database is not open",
  );

  assertThrows(
    () => db.deserialize(new Uint8Array(0)),
    Error,
    "database is not open",
  );
});

Deno.test("[node/sqlite] DatabaseSync.deserialize corrupt header surfaces error on use", () => {
  using db = new DatabaseSync(":memory:");
  // sqlite3_deserialize accepts arbitrary bytes; the corruption only
  // surfaces when the deserialized database is actually queried.
  db.deserialize(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]));
  assertThrows(
    () => db.exec("CREATE TABLE t(x INTEGER)"),
    Error,
  );
});

Deno.test("[node/sqlite] DatabaseSync.deserialize is blocked during user callback", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE test (id INTEGER)");
  db.exec("INSERT INTO test VALUES (1), (2), (3)");

  let blocked = false;

  db.function("deserialize_in_callback", (id) => {
    if (id === 2) {
      nodeAssert.throws(
        () => db.deserialize(new Uint8Array(0)),
        {
          code: "ERR_INVALID_STATE",
          message:
            "cannot close database while a user-defined callback is running",
        },
      );
      blocked = true;
    }

    return id;
  });

  assertEquals(
    db.prepare("SELECT deserialize_in_callback(id) AS id FROM test").all(),
    [
      { id: 1, __proto__: null },
      { id: 2, __proto__: null },
      { id: 3, __proto__: null },
    ],
  );
  assertStrictEquals(blocked, true);
  assertEquals(db.prepare("SELECT COUNT(*) AS count FROM test").get(), {
    count: 3,
    __proto__: null,
  });
});

Deno.test("[node/sqlite] calling StatementSync and Session methods after connection has closed", () => {
  const errMessage = "statement has been finalized";
  const errMessageClosed = "database is not open";

  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE test (value INTEGER)");
  const stmt = db.prepare("INSERT INTO test (value) VALUES (?), (?)");
  const sess = db.createSession();
  stmt.run(1, 2);
  db.close();

  assertThrows(() => stmt.run(), Error, errMessageClosed);
  assertThrows(() => stmt.all(), Error, errMessage);
  assertThrows(() => stmt.expandedSQL, Error, errMessage);
  assertThrows(() => stmt.get(), Error, errMessage);
  assertThrows(() => stmt.iterate(), Error, errMessage);
  assertThrows(() => stmt.setAllowBareNamedParameters(true), Error, errMessage);
  assertThrows(
    () => stmt.setAllowUnknownNamedParameters(true),
    Error,
    errMessage,
  );
  assertThrows(() => stmt.setReadBigInts(true), Error, errMessage);
  assertThrows(() => stmt.sourceSQL, Error, errMessage);

  assertThrows(() => sess.changeset(), Error, errMessageClosed);
  assertThrows(() => sess.patchset(), Error, errMessageClosed);
});

Deno.test("[node/sqlite] Session stays closed after connection reopens", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data(value INTEGER)");
  const session = db.createSession();
  db.exec("INSERT INTO data VALUES (1)");

  db.close();
  db.open();

  const errMessage = "session is not open";
  assertThrows(() => session.changeset(), Error, errMessage);
  assertThrows(() => session.patchset(), Error, errMessage);
  assertThrows(() => session.close(), Error, errMessage);
});

// Regression test for https://github.com/denoland/deno/issues/30144
Deno.test("[node/sqlite] StatementSync iterate should not reuse previous state", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE numbers (value INTEGER)");

  const stmt = db.prepare("SELECT value FROM numbers");
  assertEquals(Array.from(stmt.iterate()), []);

  db.exec("INSERT INTO numbers (value) VALUES (10), (20), (30)");
  assertEquals(Array.from(stmt.iterate()), [
    { value: 10, __proto__: null },
    { value: 20, __proto__: null },
    { value: 30, __proto__: null },
  ]);

  db.exec("DELETE FROM numbers");
  assertEquals(Array.from(stmt.iterate()), []);
});

Deno.test("[node/sqlite] detailed SQLite errors", () => {
  using db = new DatabaseSync(":memory:");

  nodeAssert.throws(() => db.prepare("SELECT * FROM noop"), {
    message: "no such table: noop",
    code: "ERR_SQLITE_ERROR",
    errcode: 1,
    errstr: "SQL logic error",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate input validation", () => {
  using db = new DatabaseSync(":memory:");

  nodeAssert.throws(() => {
    // @ts-expect-error testing invalid input
    db.aggregate("sum", {
      result: (total) => total,
    });
  }, {
    code: "ERR_INVALID_ARG_TYPE",
    message:
      'The "options.start" argument must be a function or a primitive value.',
  });

  nodeAssert.throws(() => {
    db.aggregate("sum", {
      start: () => 0,
      // @ts-expect-error testing invalid input
      step: "not a function",
      result: (total) => total,
    });
  }, {
    code: "ERR_INVALID_ARG_TYPE",
    message: 'The "options.step" argument must be a function.',
  });

  nodeAssert.throws(() => {
    db.aggregate("sum", {
      start: 0,
      step: () => null,
      // @ts-expect-error testing invalid input
      useBigIntArguments: "",
    });
  }, {
    code: "ERR_INVALID_ARG_TYPE",
    message: /The "options\.useBigIntArguments" argument must be a boolean/,
  });

  nodeAssert.throws(() => {
    db.aggregate("sum", {
      start: 0,
      step: () => null,
      // @ts-expect-error testing invalid input
      varargs: "",
    });
  }, {
    code: "ERR_INVALID_ARG_TYPE",
    message: /The "options\.varargs" argument must be a boolean/,
  });

  nodeAssert.throws(() => {
    db.aggregate("sum", {
      start: 0,
      step: () => null,
      // @ts-expect-error testing invalid input
      directOnly: "",
    });
  }, {
    code: "ERR_INVALID_ARG_TYPE",
    message: /The "options\.directOnly" argument must be a boolean/,
  });
});

Deno.test("[node/sqlite] function option access failures remain catchable", () => {
  using db = new DatabaseSync(":memory:");

  assertThrows(
    () =>
      db.function(
        "scalar_option",
        {
          get varargs(): boolean {
            throw new Error("option getter failed");
          },
        },
        () => 0,
      ),
    Error,
  );

  const scalar = () => 0;
  Object.defineProperty(scalar, "length", {
    get() {
      throw new Error("length getter failed");
    },
  });
  assertThrows(() => db.function("scalar_length", scalar), Error);

  const step = () => 0;
  Object.defineProperty(step, "length", {
    get() {
      throw new Error("length getter failed");
    },
  });
  assertThrows(
    () => db.aggregate("aggregate_length", { start: 0, step }),
    Error,
  );

  assertThrows(
    () =>
      db.aggregate("aggregate_option", {
        get start(): number {
          throw new Error("option getter failed");
        },
        step: () => 0,
      }),
    Error,
  );

  db.function("scalar", () => 1);
  assertEquals(db.prepare("SELECT scalar() AS value").get(), {
    value: 1,
    __proto__: null,
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate varargs: supports variable number of arguments when true", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("sum_int", {
    start: 0,
    step: (_acc, _value, var1, var2, var3) => {
      // @ts-expect-error we know var1, var2, var3 are numbers
      return var1 + var2 + var3;
    },
    varargs: true,
  });

  const result = db.prepare("SELECT sum_int(value, 1, 2, 3) as total FROM data")
    .get();

  nodeAssert.deepStrictEqual(result, { __proto__: null, total: 6 });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate varargs: uses the max between step.length and inverse.length when false", () => {
  using db = new DatabaseSync(":memory:");
  db.exec(`
    CREATE TABLE t3(x, y);
    INSERT INTO t3 VALUES ('a', 1),
                          ('b', 2),
                          ('c', 3);
  `);

  db.aggregate("sumint", {
    start: 0,
    step: (acc, var1) => {
      // @ts-expect-error we know var1 and acc are numbers
      return var1 + acc;
    },
    inverse: (acc, var1, var2) => {
      // @ts-expect-error we know var1, var2 and acc are numbers
      return acc - var1 - var2;
    },
    varargs: false,
  });

  const result = db.prepare(`
    SELECT x, sumint(y, 10) OVER (
      ORDER BY x ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING
    ) AS sum_y
    FROM t3 ORDER BY x;
  `).all();

  nodeAssert.deepStrictEqual(result, [
    { __proto__: null, x: "a", sum_y: 3 },
    { __proto__: null, x: "b", sum_y: 6 },
    { __proto__: null, x: "c", sum_y: -5 },
  ]);

  nodeAssert.throws(() => {
    db.prepare(`
      SELECT x, sumint(y) OVER (
        ORDER BY x ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING
      ) AS sum_y
      FROM t3 ORDER BY x;
    `);
  }, {
    code: "ERR_SQLITE_ERROR",
    message: "wrong number of arguments to function sumint()",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate varargs: throws if an incorrect number of arguments is provided when false", () => {
  using db = new DatabaseSync(":memory:");
  db.aggregate("sum_int", {
    start: 0,
    step: (_acc, var1, var2, var3) => {
      // @ts-expect-error we know var1 and var2 are numbers
      return var1 + var2 + var3;
    },
    varargs: false,
  });

  nodeAssert.throws(() => {
    db.prepare("SELECT sum_int(1, 2, 3, 4)").get();
  }, {
    code: "ERR_SQLITE_ERROR",
    message: "wrong number of arguments to function sum_int()",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate: directOnly is false by default", () => {
  using db = new DatabaseSync(":memory:");
  db.aggregate("func", {
    start: 0,
    // @ts-expect-error we know acc and value are numbers
    step: (acc, value) => acc + value,
    // @ts-expect-error we know acc and value are numbers
    inverse: (acc, value) => acc - value,
  });
  db.exec(`
    CREATE TABLE t3(x, y);
    INSERT INTO t3 VALUES ('a', 4),
                          ('b', 5),
                          ('c', 3);
  `);

  db.exec(`
    CREATE TRIGGER test_trigger
    AFTER INSERT ON t3
    BEGIN
        SELECT func(1) OVER ();
    END;
  `);

  // TRIGGER will work fine with the window function
  db.exec("INSERT INTO t3 VALUES('d', 6)");
});

Deno.test("[node/sqlite] DatabaseSync.aggregate: SQLITE_DIRECT_ONLY flag when true", () => {
  using db = new DatabaseSync(":memory:");
  db.aggregate("func", {
    start: 0,
    // @ts-expect-error we know acc and value are numbers
    step: (acc, value) => acc + value,
    // @ts-expect-error we know acc and value are numbers
    inverse: (acc, value) => acc - value,
    directOnly: true,
  });
  db.exec(`
    CREATE TABLE t3(x, y);
    INSERT INTO t3 VALUES ('a', 4),
                          ('b', 5),
                          ('c', 3);
  `);

  db.exec(`
    CREATE TRIGGER test_trigger
    AFTER INSERT ON t3
    BEGIN
        SELECT func(1) OVER ();
    END;
  `);

  nodeAssert.throws(() => {
    db.exec("INSERT INTO t3 VALUES('d', 6)");
  }, {
    code: "ERR_SQLITE_ERROR",
    message: /unsafe use of func\(\)/,
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate start option as a value", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("sum_int", {
    start: 0,
    // @ts-expect-error we know acc and value are numbers
    step: (acc, value) => acc + value,
  });

  const result = db.prepare("SELECT sum_int(value) as total FROM data").get();

  nodeAssert.deepStrictEqual(result, { __proto__: null, total: 6 });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate start option as a function", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("sum_int", {
    start: () => 0,
    // @ts-expect-error we know acc and value are numbers
    step: (acc, value) => acc + value,
  });

  const result = db.prepare("SELECT sum_int(value) as total FROM data").get();

  nodeAssert.deepStrictEqual(result, { __proto__: null, total: 6 });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate start: can hold any js value", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  // @ts-expect-error outdated type definition
  db.aggregate("sum_int", {
    start: () => [],
    step: (acc, value) => {
      // @ts-expect-error we know acc is an array
      return [...acc, value];
    },
    // @ts-expect-error we know acc is an array
    result: (acc) => acc.join(", "),
  });

  const result = db.prepare("SELECT sum_int(value) as total FROM data").get();

  nodeAssert.deepStrictEqual(result, { __proto__: null, total: "1, 2, 3" });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate start: if start throws an error", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("agg", {
    start: () => {
      throw new Error("start error");
    },
    step: () => null,
  });

  nodeAssert.throws(() => {
    db.prepare("SELECT agg()").get();
  }, {
    message: "start error",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate throws if step throws an error", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("agg", {
    start: 0,
    step: () => {
      throw new Error("step error");
    },
  });

  nodeAssert.throws(() => {
    db.prepare("SELECT agg()").get();
  }, {
    message: "step error",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate throws if result throws an error", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE data (value INTEGER)");
  db.exec("INSERT INTO data VALUES (1), (2), (3)");
  db.aggregate("sum_int", {
    start: 0,
    step: (acc, value) => {
      // @ts-expect-error we know acc and value are numbers
      return acc + value;
    },
    result: () => {
      throw new Error("result error");
    },
  });
  nodeAssert.throws(() => {
    db.prepare("SELECT sum_int(value) as result FROM data").get();
  }, {
    message: "result error",
  });
});

Deno.test("[node/sqlite] DatabaseSync.aggregate: throws an error when trying to use as window function but didn't provide options.inverse", () => {
  using db = new DatabaseSync(":memory:");
  db.exec(`
    CREATE TABLE t3(x, y);
    INSERT INTO t3 VALUES ('a', 4),
                          ('b', 5),
                          ('c', 3);
  `);

  db.aggregate("sumint", {
    start: 0,
    // @ts-expect-error we know total and nextValue are numbers
    step: (total, nextValue) => total + nextValue,
  });

  nodeAssert.throws(() => {
    db.prepare(`
      SELECT x, sumint(y) OVER (
        ORDER BY x ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING
      ) AS sum_y
      FROM t3 ORDER BY x;
    `);
  }, {
    code: "ERR_SQLITE_ERROR",
    message: "sumint() may not be used as a window function",
  });
});

Deno.test("[node/sqlite] accept Buffer paths", () => {
  const dbPath = `${tempDir}/buffer_path.db`;
  const backupPath = `${tempDir}/buffer_path_backup.db`;
  const dbPathBuffer = Buffer.from(dbPath);
  const backupPathBuffer = Buffer.from(backupPath);
  const db = new DatabaseSync(dbPathBuffer);

  db.exec("CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT)");
  db.exec("INSERT INTO test (name) VALUES ('Deno')");

  backup(db, backupPathBuffer);
  db.close();

  Deno.removeSync(dbPath);
  Deno.removeSync(backupPath);
});

Deno.test("[node/sqlite] accept URL paths", () => {
  const dbPath = `file://${tempDir}/url_path.db`;
  const backupPath = `file://${tempDir}/url_path_backup.db`;
  const dbPathUrl = new URL(dbPath);
  const backupPathUrl = new URL(backupPath);
  const db = new DatabaseSync(dbPathUrl);

  db.exec("CREATE TABLE test (id INTEGER PRIMARY KEY, name TEXT)");
  db.exec("INSERT INTO test (name) VALUES ('Deno')");

  backup(db, backupPathUrl);
  db.close();

  Deno.removeSync(dbPathUrl);
  Deno.removeSync(backupPathUrl);
});

Deno.test("[node/sqlite] database backup fails when dest file is not writable", async () => {
  const readonlyDestDb = `${tempDir}/readonly_backup.db`;
  using db = new DatabaseSync(":memory:");
  writeFileSync(readonlyDestDb, "", { mode: 0o444 });

  await nodeAssert.rejects(async () => {
    await backup(db, readonlyDestDb);
  }, {
    code: "ERR_SQLITE_ERROR",
    message: "attempt to write a readonly database",
  });

  Deno.removeSync(readonlyDestDb);
});

Deno.test("[node/sqlite] progress function to have been called at least once", async () => {
  const destDb = `${tempDir}/backup_progress.db`;
  using db = new DatabaseSync(":memory:");
  populate(db, 100);

  let totalPages: number | undefined;
  let remainingPages: number | undefined;
  await backup(db, destDb, {
    rate: 1,
    progress: (progress) => {
      totalPages ??= progress.totalPages;
      remainingPages ??= progress.remainingPages;
    },
  });

  assertEquals(typeof totalPages, "number");
  assertEquals(typeof remainingPages, "number");

  Deno.removeSync(destDb);
});

Deno.test("[node/sqlite] backup fails when progress function throws", async () => {
  const destDb = `${tempDir}/backup_progress.db`;
  using db = new DatabaseSync(":memory:");
  populate(db, 100);

  await nodeAssert.rejects(async () => {
    await backup(db, destDb, {
      rate: 1,
      progress: () => {
        throw new Error("progress error");
      },
    });
  }, {
    message: "progress error",
  });

  Deno.removeSync(destDb);
});

Deno.test("[node/sqlite] backup fails when source db is invalid", async () => {
  using database = new DatabaseSync(":memory:");
  const destDb = `${tempDir}/other_backup_progress.db`;

  await nodeAssert.rejects(async () => {
    await backup(database, destDb, {
      rate: 1,
      source: "invalid",
    });
  }, {
    message: "unknown database invalid",
  });

  Deno.removeSync(destDb);
});

Deno.test("[node/sqlite] backup fails when path cannot be opened", async () => {
  using db = new DatabaseSync(":memory:");

  await nodeAssert.rejects(async () => {
    await backup(db, `${tempDir}/invalid/backup.db`);
  }, {
    message: "unable to open database file",
  });
});

// https://github.com/nodejs/node/blob/591ba692bfe30408e6a67397e7d18bfa1b9c3561/test/parallel/test-sqlite-backup.mjs#L311-L314
Deno.test("[node/sqlite] backup has correct name and length", () => {
  assertEquals(backup.name, "backup");
  assertEquals(backup.length, 2);
});

// https://github.com/denoland/deno/issues/31719 - numbered positional parameters
Deno.test("[node/sqlite] numbered positional parameters (?1, ?2) should work", () => {
  using db = new DatabaseSync(":memory:");
  db.exec(`
    CREATE TABLE users (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      name TEXT NOT NULL,
      email TEXT NOT NULL
    )
  `);

  // Test basic numbered parameters
  const stmt = db.prepare("INSERT INTO users (name, email) VALUES (?1, ?2)");
  const result = stmt.run("Alice", "alice@example.com");
  assertEquals(result.changes, 1);

  // Verify the data was inserted correctly
  const row = db.prepare("SELECT name, email FROM users WHERE id = 1").get();
  assertEquals(row, {
    name: "Alice",
    email: "alice@example.com",
    __proto__: null,
  });
});

// https://github.com/denoland/deno/issues/31719 - numbered positional parameters
Deno.test("[node/sqlite] numbered parameters can be reused (?1 appearing multiple times)", () => {
  using db = new DatabaseSync(":memory:");
  db.exec(`
    CREATE TABLE nodes (
      id INTEGER PRIMARY KEY,
      parent_id INTEGER
    )
  `);
  db.exec(
    "INSERT INTO nodes (id, parent_id) VALUES (1, NULL), (2, 1), (3, 1), (4, 2)",
  );

  // Use same parameter twice - important use case for SQLite
  const stmt = db.prepare(
    "SELECT * FROM nodes WHERE id = ?1 OR parent_id = ?1 ORDER BY id",
  );
  const rows = stmt.all(1);

  assertEquals(rows.length, 3); // id=1, and two nodes with parent_id=1
  assertEquals(rows[0], { id: 1, parent_id: null, __proto__: null });
  assertEquals(rows[1], { id: 2, parent_id: 1, __proto__: null });
  assertEquals(rows[2], { id: 3, parent_id: 1, __proto__: null });
});

// https://github.com/denoland/deno/issues/31719 - numbered positional parameters
Deno.test("[node/sqlite] numbered parameters in different order (?2, ?1)", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE test (a TEXT, b TEXT)");

  // Parameters appear as ?2, ?1 in SQL but binding should still work positionally
  const stmt = db.prepare("INSERT INTO test (a, b) VALUES (?2, ?1)");
  stmt.run("first_arg", "second_arg");

  const row = db.prepare("SELECT a, b FROM test").get();
  // first_arg binds to ?1, second_arg binds to ?2
  // SQL puts ?2 in column a, ?1 in column b
  assertEquals(row, { a: "second_arg", b: "first_arg", __proto__: null });
});

Deno.test("[node/sqlite] Database GC should not invalidate statements and sessions", () => {
  const db = new DatabaseSync(":memory:");
  const stmt = db.prepare("SELECT 1");
  const sess = db.createSession();
  const a = [];
  for (let i = 0; i < 100; i++) {
    for (let i = 0; i < 1000000; i++) a.push(0); // Try to trigger GC
    stmt.run();
    sess.changeset();
  }
});

// https://github.com/denoland/deno/issues/31744
Deno.test("[node/sqlite] StatementSync alive while iterator", () => {
  using db = new DatabaseSync(":memory:");
  db.exec("create table if not exists t1(id integer primary key)");
  const p = db.prepare(`insert into t1(id) values (?)`);
  for (let id = 1; id <= 1_000_000; id++) {
    p.run(id);
  }
  const iter = db.prepare(`select id from t1`).iterate();
  for (const { id } of iter) {
    assertEquals(typeof id, "number");
  }
});

Deno.test("[node/sqlite] detached iterator callbacks keep state alive", async () => {
  const command = new Deno.Command(Deno.execPath(), {
    args: [
      "run",
      "--quiet",
      "--v8-flags=--expose-gc",
      "tests/unit_node/testdata/sqlite_iterate_detached_gc.ts",
    ],
    stdout: "piped",
    stderr: "piped",
  });
  const { code, stderr } = await command.output();
  assertEquals(code, 0, new TextDecoder().decode(stderr));
});

Deno.test("sql.run inserts data", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"bob"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"mac"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"alice"})`.changes,
    1,
  );

  // @ts-expect-error count is a valid property
  const count = db.prepare("SELECT COUNT(*) as count FROM foo").get().count;
  assertStrictEquals(count, 3);
});

Deno.test("sql.get retrieves a single row", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"bob"})`.changes,
    1,
  );
  const first = sql.get`SELECT * FROM foo ORDER BY id ASC`;
  assert(first);
  assertStrictEquals(first.text, "bob");
  assertStrictEquals(first.id, 1);
  assertStrictEquals(Object.getPrototypeOf(first), null);
});

Deno.test("SQLTagStore handles template access failures", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  const strings = new Array(1) as unknown as TemplateStringsArray;
  Object.defineProperty(strings, 0, {
    get() {
      throw new Error("template getter failed");
    },
  });

  assertThrows(
    () => sql.get(strings),
    Error,
  );
  assertEquals(sql.get`SELECT 1 AS value`, {
    value: 1,
    __proto__: null,
  });
});

Deno.test("sql.all retrieves all rows", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"bob"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"mac"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"alice"})`.changes,
    1,
  );

  const all = sql.all`SELECT * FROM foo ORDER BY id ASC`;
  assertStrictEquals(Array.isArray(all), true);
  assertStrictEquals(all.length, 3);
  for (const row of all) {
    assertStrictEquals(Object.getPrototypeOf(row), null);
  }
  assertEquals((all as Array<{ text: string }>).map((r) => r.text), [
    "bob",
    "mac",
    "alice",
  ]);
});

Deno.test("sql.iterate retrieves rows via iterator", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"bob"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"mac"})`.changes,
    1,
  );
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"alice"})`.changes,
    1,
  );

  const iter = sql.iterate`SELECT * FROM foo ORDER BY id ASC`;
  const iterRows = [];
  for (const row of iter) {
    assert(row);
    assertStrictEquals(Object.getPrototypeOf(row), null);
    iterRows.push(row.text);
  }
  assertEquals(iterRows, ["bob", "mac", "alice"]);
});

Deno.test("queries with no results", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  const none = sql.get`SELECT * FROM foo WHERE text = ${"notfound"}`;
  assertStrictEquals(none, undefined);

  const empty = sql.all`SELECT * FROM foo WHERE text = ${"notfound"}`;
  assertEquals(empty, []);

  let count = 0;
  // eslint-disable-next-line no-unused-vars
  for (const _ of sql.iterate`SELECT * FROM foo WHERE text = ${"notfound"}`) {
    count++;
  }
  assertStrictEquals(count, 0);
});

Deno.test("TagStore capacity, size, and clear", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(sql.capacity, 10);
  assertStrictEquals(sql.size, 0);

  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"one"})`.changes,
    1,
  );
  assertStrictEquals(sql.size, 1);

  assert(sql.get`SELECT * FROM foo WHERE text = ${"one"}`);
  assertStrictEquals(sql.size, 2);

  // Using the same template string shouldn't increase the size
  assertStrictEquals(
    sql.get`SELECT * FROM foo WHERE text = ${"two"}`,
    undefined,
  );
  assertStrictEquals(sql.size, 2);

  assertStrictEquals(sql.all`SELECT * FROM foo`.length, 1);
  assertStrictEquals(sql.size, 3);

  sql.clear();
  assertStrictEquals(sql.size, 0);
  assertStrictEquals(sql.capacity, 10);
});

Deno.test("sql.db returns the associated DatabaseSync instance", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(sql.db, db);
});

Deno.test("createTagStore throws error if database is not open", () => {
  const db = new DatabaseSync(":memory:", { open: false });

  assertThrows(
    () => {
      // @ts-expect-error createTagStore is a valid method
      db.createTagStore(10);
    },
    Error,
    "database is not open",
  );
});

Deno.test("createTagStore: sql error messages are descriptive", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  assertStrictEquals(
    sql.run`INSERT INTO foo (text) VALUES (${"test"})`.changes,
    1,
  );

  assertThrows(
    () => sql.get`SELECT nonexistent_column FROM foo`,
    Error,
    "no such column",
  );

  assertThrows(
    () => sql.get`SELECT * FROM nonexistent_table`,
    Error,
    "no such table",
  );
});

Deno.test("createTagStore uses default capacity when not specified", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore();
  assertStrictEquals(sql.capacity, 1000);
});

// Regression test for denoland/orchid#330: closing the database from inside a
// user-defined aggregate step callback used to free the in-flight statement
// and connection while SQLite was still executing on the VDBE stack — a
// native use-after-free. The close call must now throw instead of crashing,
// and the connection must remain usable after the failed close.
Deno.test(
  "[node/sqlite] DatabaseSync.close from aggregate step throws instead of crashing",
  () => {
    const db = new DatabaseSync(":memory:");
    db.exec("CREATE TABLE t(x); INSERT INTO t VALUES (1),(2),(3),(4),(5)");

    const closeErrors: unknown[] = [];
    db.aggregate("sum_with_close", {
      start: 0,
      step(acc, x) {
        try {
          db.close();
        } catch (e) {
          closeErrors.push(e);
        }
        return (acc as number) + (x as number);
      },
    });

    // The SELECT runs to completion because the in-step error was caught,
    // and the aggregate accumulates normally — no crash.
    const result = db.prepare("SELECT sum_with_close(x) AS s FROM t").get() as {
      s: number;
    };
    assertStrictEquals(result.s, 15);

    nodeAssert.ok(
      closeErrors.length > 0,
      "expected db.close() inside step to throw at least once",
    );
    for (const err of closeErrors) {
      nodeAssert.ok(err instanceof Error);
      assertStrictEquals(
        (err as { code?: string }).code,
        "ERR_INVALID_STATE",
      );
    }

    // Connection must still be usable after the refused close.
    assertStrictEquals(db.isOpen, true);
    db.close();
  },
);

Deno.test(
  "[node/sqlite] DatabaseSync.close from scalar function throws instead of corrupting state",
  () => {
    const db = new DatabaseSync(":memory:");
    db.exec("CREATE TABLE t(x); INSERT INTO t VALUES (1),(2),(3)");

    const closeErrors: unknown[] = [];
    db.function("touch", (x) => {
      try {
        db.close();
      } catch (e) {
        closeErrors.push(e);
      }
      return x;
    });

    const rows = db.prepare("SELECT touch(x) AS v FROM t ORDER BY x").all();
    assertEquals(rows, [
      { v: 1, __proto__: null },
      { v: 2, __proto__: null },
      { v: 3, __proto__: null },
    ]);

    nodeAssert.ok(
      closeErrors.length > 0,
      "expected db.close() inside scalar callback to throw",
    );
    for (const err of closeErrors) {
      assertStrictEquals(
        (err as { code?: string }).code,
        "ERR_INVALID_STATE",
      );
    }

    assertStrictEquals(db.isOpen, true);
    db.close();
  },
);

Deno.test(
  "[node/sqlite] DatabaseSync.setAuthorizer can clear itself before throwing",
  () => {
    const db = new DatabaseSync(":memory:");
    const authorizerDb = db as DatabaseSyncWithAuthorizer;
    let calls = 0;

    authorizerDb.setAuthorizer(() => {
      calls++;
      authorizerDb.setAuthorizer(null);
      throw new Error("authorizer failed");
    });

    assertThrows(() => db.prepare("SELECT 1").get(), Error);
    assertStrictEquals(calls, 1);

    assertEquals(db.prepare("SELECT 1 AS value").get(), {
      value: 1,
      __proto__: null,
    });

    db.close();
  },
);

Deno.test(
  "[node/sqlite] DatabaseSync.setAuthorizer keeps current callback on invalid replacement",
  () => {
    const db = new DatabaseSync(":memory:");
    const authorizerDb = db as DatabaseSyncWithAuthorizer;
    let calls = 0;

    authorizerDb.setAuthorizer(() => {
      calls++;
      return 0;
    });

    assertThrows(
      () => {
        (db as unknown as { setAuthorizer(callback: unknown): void })
          .setAuthorizer(123);
      },
      TypeError,
      'The "callback" argument must be a function or null.',
    );

    assertEquals(db.prepare("SELECT 1 AS value").get(), {
      value: 1,
      __proto__: null,
    });
    nodeAssert.ok(calls > 0, "expected the original authorizer to run");

    db.close();
  },
);

Deno.test(
  "[node/sqlite] DatabaseSync.setAuthorizer can replace itself while active",
  () => {
    const db = new DatabaseSync(":memory:");
    const authorizerDb = db as DatabaseSyncWithAuthorizer;
    let oldCalls = 0;
    let newCalls = 0;

    authorizerDb.setAuthorizer(() => {
      oldCalls++;
      if (oldCalls === 1) {
        authorizerDb.setAuthorizer(() => {
          newCalls++;
          return 0;
        });
      }
      return 0;
    });

    assertEquals(db.prepare("SELECT 1 AS value").get(), {
      value: 1,
      __proto__: null,
    });
    nodeAssert.ok(oldCalls > 0, "expected the original authorizer to run");

    assertEquals(db.prepare("SELECT 2 AS value").get(), {
      value: 2,
      __proto__: null,
    });
    nodeAssert.ok(newCalls > 0, "expected the replacement authorizer to run");

    db.close();
  },
);

Deno.test(
  "[node/sqlite] DatabaseSync.close from authorizer throws instead of corrupting state",
  () => {
    const db = new DatabaseSync(":memory:");
    const authorizerDb = db as DatabaseSyncWithAuthorizer;
    const closeErrors: unknown[] = [];

    authorizerDb.setAuthorizer(() => {
      try {
        db.close();
      } catch (e) {
        closeErrors.push(e);
      }
      return 0;
    });

    assertEquals(db.prepare("SELECT 1 AS value").get(), {
      value: 1,
      __proto__: null,
    });

    nodeAssert.ok(
      closeErrors.length > 0,
      "expected db.close() inside authorizer to throw",
    );
    for (const err of closeErrors) {
      assertStrictEquals(
        (err as { code?: string }).code,
        "ERR_INVALID_STATE",
      );
    }

    assertStrictEquals(db.isOpen, true);
    db.close();
  },
);

Deno.test("SQLTagStore iterator is invalidated when the statement is rebound", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  for (const text of ["bob", "mac", "alice"]) {
    sql.run`INSERT INTO foo (text) VALUES (${text})`;
  }

  const iter = sql.iterate`SELECT * FROM foo WHERE id >= ${1} ORDER BY id ASC`;
  assertStrictEquals(iter.next().value.text, "bob");

  // Rebinding the cached statement for another caller must stop the live
  // iterator rather than let it resume over the new parameters.
  assertStrictEquals(
    sql.get`SELECT * FROM foo WHERE id >= ${3} ORDER BY id ASC`.text,
    "alice",
  );
  assertThrows(() => iter.next(), Error, "invalidated");
});

Deno.test("SQLTagStore invalidated iterator does not reset a live one", () => {
  using db = new DatabaseSync(":memory:");
  // @ts-expect-error createTagStore is a valid method
  const sql = db.createTagStore(10);
  db.exec("CREATE TABLE foo (id INTEGER PRIMARY KEY, text TEXT)");
  sql.clear();
  for (const text of ["bob", "mac", "alice"]) {
    sql.run`INSERT INTO foo (text) VALUES (${text})`;
  }

  const first = sql.iterate`SELECT * FROM foo WHERE id >= ${1} ORDER BY id ASC`;
  assertStrictEquals(first.next().value.text, "bob");

  // The second iterate() takes over the cached statement; `first` is now stale.
  const second = sql
    .iterate`SELECT * FROM foo WHERE id >= ${1} ORDER BY id ASC`;
  assertStrictEquals(second.next().value.text, "bob");

  // Closing the stale iterator must not reset the statement `second` is
  // stepping through, which would restart it from the first row.
  assertThrows(() => first.next(), Error, "invalidated");
  first.return?.();
  assertStrictEquals(second.next().value.text, "mac");
  assertStrictEquals(second.next().value.text, "alice");
  assertStrictEquals(second.next().done, true);
});
