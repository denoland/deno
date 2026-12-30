// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use deno_error::JsErrorBox;

use self::runtime::CreateSnapshotOptions;
use self::runtime::create_snapshot;
use crate::modules::ModuleInfo;
use crate::modules::RequestedModuleType;
use crate::runtime::NO_OF_BUILTIN_MODULES;
use crate::*;

#[test]
fn will_snapshot() {
  let _snapshot_lock = super::snapshot_test_lock();
  let snapshot = {
    let mut runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime.execute_script("a.js", "a = 1 + 2").unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);
  let mut runtime2 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime2
    .execute_script("check.js", "if (a != 3) throw Error('x')")
    .unwrap();
}

#[test]
fn will_snapshot2() {
  let _snapshot_lock = super::snapshot_test_lock();
  let startup_data = {
    let mut runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime.execute_script("a.js", "let a = 1 + 2").unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(startup_data);
  let mut runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });

  let startup_data = {
    runtime
      .execute_script("check_a.js", "if (a != 3) throw Error('x')")
      .unwrap();
    runtime.execute_script("b.js", "b = 2 + 3").unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(startup_data);
  {
    let mut runtime = JsRuntime::new(RuntimeOptions {
      startup_snapshot: Some(snapshot),
      ..Default::default()
    });
    runtime
      .execute_script("check_b.js", "if (b != 5) throw Error('x')")
      .unwrap();
    runtime
      .execute_script("check2.js", "if (!Deno.core) throw Error('x')")
      .unwrap();
  }
}

#[test]
fn test_snapshot_callbacks() {
  let _snapshot_lock = super::snapshot_test_lock();
  let snapshot = {
    let mut runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime
      .execute_script(
        "a.js",
        r#"
        Deno.core.queueNextTick({
          callback: () => {},
          args: undefined,
          snapshot: undefined,
        });
        Deno.core.ops.op_set_format_exception_callback(()=> {
          return null;
        })
        Deno.core.setUnhandledPromiseRejectionHandler(() => {
          return false;
        });
        a = 1 + 2;
    "#,
      )
      .unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);
  let mut runtime2 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime2
    .execute_script("check.js", "if (a != 3) throw Error('x')")
    .unwrap();
}

#[test]
fn shared_array_buffer_primordial_fresh_runtime() {
  let mut runtime = JsRuntime::new(Default::default());
  runtime
    .execute_script(
      "check_sab_fresh.js",
      r#"
const { SharedArrayBuffer, SharedArrayBufferPrototypeGetByteLength } =
  __bootstrap.primordials;
if (typeof SharedArrayBuffer !== "function") {
  throw new Error("SharedArrayBuffer primordial missing");
}
const sab = new SharedArrayBuffer(4);
if (SharedArrayBufferPrototypeGetByteLength(sab) !== 4) {
  throw new Error("byteLength mismatch");
}
"#,
    )
    .unwrap();
}

/// 01_core.js installs SharedArrayBuffer onto primordials during snapshot
/// setup (via op_get_shared_array_buffer_constructor), so eager ext scripts
/// that destructure it at IIFE evaluation time get the real constructor.
#[test]
fn shared_array_buffer_available_during_snapshot() {
  let snapshot = {
    let mut runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime
      .execute_script(
        "capture_sab.js",
        r#"
(() => {
  const {
    SharedArrayBuffer,
    SharedArrayBufferPrototypeGetByteLength,
  } = __bootstrap.primordials;
  if (typeof SharedArrayBuffer !== "function") {
    throw new Error("SharedArrayBuffer primordial missing during snapshot");
  }
  const sab = new SharedArrayBuffer(4);
  if (SharedArrayBufferPrototypeGetByteLength(sab) !== 4) {
    throw new Error("byteLength mismatch during snapshot");
  }
  globalThis.capturedAtSnapshot = SharedArrayBuffer;
})();
"#,
      )
      .unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);
  let mut runtime = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime
    .execute_script(
      "check_captured_sab.js",
      r#"
if (typeof globalThis.capturedAtSnapshot !== "function") {
  throw new Error("snapshot-time captured constructor missing after restore");
}
const sab = new globalThis.capturedAtSnapshot(8);
if (!Deno.core.isSharedArrayBuffer(sab)) {
  throw new Error("captured constructor did not produce a SharedArrayBuffer");
}
"#,
    )
    .unwrap();
}

#[test]
fn shared_array_buffer_primordial_from_snapshot() {
  let snapshot = {
    let runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);
  let mut runtime = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime
    .execute_script(
      "check_sab.js",
      r#"
const {
  SharedArrayBuffer,
  SharedArrayBufferPrototypeGetByteLength,
  SharedArrayBufferPrototypeSlice,
} = __bootstrap.primordials;
if (typeof SharedArrayBuffer !== "function") {
  throw new Error("SharedArrayBuffer primordial missing");
}
const sab = new SharedArrayBuffer(8);
if (!Deno.core.isSharedArrayBuffer(sab)) {
  throw new Error("constructed value is not a SharedArrayBuffer");
}
if (SharedArrayBufferPrototypeGetByteLength(sab) !== 8) {
  throw new Error("byteLength mismatch");
}
const sliced = SharedArrayBufferPrototypeSlice(sab, 2, 6);
if (SharedArrayBufferPrototypeGetByteLength(sliced) !== 4) {
  throw new Error("slice length mismatch");
}
"#,
    )
    .unwrap();
}

#[test]
fn test_from_snapshot() {
  let _snapshot_lock = super::snapshot_test_lock();
  let snapshot = {
    let mut runtime = JsRuntimeForSnapshot::new(Default::default());
    runtime.execute_script("a.js", "a = 1 + 2").unwrap();
    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);
  let mut runtime2 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime2
    .execute_script("check.js", "if (a != 3) throw Error('x')")
    .unwrap();
}

/// Smoke test for create_snapshot.
#[test]
fn test_snapshot_creator() {
  let _snapshot_lock = super::snapshot_test_lock();
  let output = create_snapshot(
    CreateSnapshotOptions {
      cargo_manifest_dir: "",
      startup_snapshot: None,
      skip_op_registration: false,
      extension_transpiler: None,
      extensions: vec![],
      with_runtime_cb: Some(Box::new(|runtime| {
        runtime.execute_script("a.js", "a = 1 + 2").unwrap();
      })),
    },
    None,
  )
  .unwrap();

  let snapshot = Box::leak(output.output);

  let mut runtime2 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime2
    .execute_script("check.js", "if (a != 3) throw Error('x')")
    .unwrap();
}

#[test]
fn test_snapshot_creator_warmup() {
  let _snapshot_lock = super::snapshot_test_lock();
  let counter = Rc::new(RefCell::new(0));

  let c = counter.clone();
  let output = create_snapshot(
    CreateSnapshotOptions {
      cargo_manifest_dir: "",
      startup_snapshot: None,
      skip_op_registration: false,
      extensions: vec![],
      extension_transpiler: None,
      with_runtime_cb: Some(Box::new(move |runtime| {
        c.replace_with(|&mut c| c + 1);

        runtime.execute_script("a.js", "a = 1 + 2").unwrap();
      })),
    },
    Some("const b = 'Hello'"),
  )
  .unwrap();

  // `with_runtime_cb` executes twice, once for snapshot creation
  // and one for the warmup.
  assert_eq!(*counter.borrow(), 2);

  let snapshot = Box::leak(output.output);

  let mut runtime2 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  runtime2
    .execute_script("check.js", "if (a != 3) throw Error('x')")
    .unwrap();
}

#[test]
fn es_snapshot() {
  let _snapshot_lock = super::snapshot_test_lock();
  fn create_module(
    runtime: &mut JsRuntime,
    i: usize,
    main: bool,
  ) -> ModuleInfo {
    let specifier = crate::resolve_url(&format!("file:///{i}.js")).unwrap();
    let prev = i - 1;
    let source_code = format!(
      r#"
      import {{ f{prev} }} from "file:///{prev}.js";
      export function f{i}() {{ return f{prev}() }}
      "#
    );

    let id = if main {
      futures::executor::block_on(
        runtime.load_main_es_module_from_code(&specifier, source_code),
      )
      .unwrap()
    } else {
      futures::executor::block_on(
        runtime.load_side_es_module_from_code(&specifier, source_code),
      )
      .unwrap()
    };
    assert_eq!(i + NO_OF_BUILTIN_MODULES, id);

    #[allow(clippy::let_underscore_future, reason = "test code")]
    let _ = runtime.mod_evaluate(id);
    futures::executor::block_on(runtime.run_event_loop(Default::default()))
      .unwrap();

    ModuleInfo {
      id,
      main,
      name: specifier.into(),
      requests: vec![crate::modules::ModuleRequest {
        reference: crate::modules::ModuleReference {
          specifier: ModuleSpecifier::parse(&format!("file:///{prev}.js"))
            .unwrap(),
          requested_module_type: RequestedModuleType::None,
        },
        specifier_key: Some(format!("file:///{prev}.js")),
        referrer_source_offset: Some(25 + prev.to_string().len() as i32),
        phase: crate::modules::ModuleImportPhase::Evaluation,
      }],
      module_type: ModuleType::JavaScript,
      is_internal: false,
    }
  }

  #[allow(clippy::unnecessary_wraps, reason = "test code")]
  #[op2]
  #[string]
  fn op_test() -> Result<String, JsErrorBox> {
    Ok(String::from("test"))
  }
  let mut runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
    extensions: vec![Extension {
      name: "test_ext",
      ops: Cow::Borrowed(&[DECL]),
      ..Default::default()
    }],
    ..Default::default()
  });

  let specifier = crate::resolve_url("file:///0.js").unwrap();
  let id = futures::executor::block_on(runtime.load_side_es_module_from_code(
    &specifier,
    r#"export function f0() { return "hello world" }"#,
  ))
  .unwrap();

  #[allow(clippy::let_underscore_future, reason = "test code")]
  let _ = runtime.mod_evaluate(id);
  futures::executor::block_on(runtime.run_event_loop(Default::default()))
    .unwrap();

  let mut modules = vec![];
  modules.push(ModuleInfo {
    id,
    main: false,
    name: specifier.into(),
    requests: vec![],
    module_type: ModuleType::JavaScript,
    is_internal: false,
  });

  modules.extend((1..200).map(|i| create_module(&mut runtime, i, false)));

  runtime.module_map().assert_module_map(&modules, 0);

  // Everything in `modules` (plus the builtins) is instantiated in this
  // snapshot, so `runtime2` will see them without their import edges.
  let snapshotted_module_count = modules.len() + NO_OF_BUILTIN_MODULES;

  let snapshot = runtime.snapshot();
  let snapshot = Box::leak(snapshot);

  let mut runtime2 = JsRuntimeForSnapshot::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    extensions: vec![Extension {
      name: "test_ext",
      ops: Cow::Borrowed(&[DECL]),
      ..Default::default()
    }],
    ..Default::default()
  });

  runtime2
    .module_map()
    .assert_module_map(&modules, snapshotted_module_count);

  modules.extend((200..400).map(|i| create_module(&mut runtime2, i, false)));
  modules.push(create_module(&mut runtime2, 400, true));

  runtime2
    .module_map()
    .assert_module_map(&modules, snapshotted_module_count);

  let snapshotted_module_count2 = modules.len() + NO_OF_BUILTIN_MODULES;
  let snapshot2 = runtime2.snapshot();
  let snapshot2 = Box::leak(snapshot2);

  const DECL: OpDecl = op_test();
  let mut runtime3 = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot2),
    extensions: vec![Extension {
      name: "test_ext",
      ops: Cow::Borrowed(&[DECL]),
      ..Default::default()
    }],
    ..Default::default()
  });

  runtime3
    .module_map()
    .assert_module_map(&modules, snapshotted_module_count2);

  let source_code = r#"(async () => {
    const mod = await import("file:///400.js");
    return mod.f400() + " " + Deno.core.ops.op_test();
  })();"#;
  let val = runtime3.execute_script(".", source_code).unwrap();
  #[allow(deprecated, reason = "TODO: document")]
  let val = futures::executor::block_on(runtime3.resolve_value(val)).unwrap();
  {
    deno_core::scope!(scope, runtime3);
    let value = v8::Local::new(scope, val);
    let str_ = value.to_string(scope).unwrap().to_rust_string_lossy(scope);
    assert_eq!(str_, "hello world test");
  }
}

#[test]
pub(crate) fn es_snapshot_without_runtime_module_loader() {
  let _snapshot_lock = super::snapshot_test_lock();
  let startup_data = {
    deno_core::extension!(
      module_snapshot,
      esm_entry_point = "ext:module_snapshot/test.js",
      esm = ["ext:module_snapshot/test.js" =
        { source = "globalThis.TEST = 'foo'; export const TEST = 'bar';" },]
    );

    let runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
      extensions: vec![module_snapshot::init()],
      ..Default::default()
    });

    runtime.snapshot()
  };

  let snapshot = Box::leak(startup_data);

  let mut runtime = JsRuntime::new(RuntimeOptions {
    module_loader: None,
    startup_snapshot: Some(snapshot),
    ..Default::default()
  });
  let realm = runtime.main_realm();

  // Make sure the module was evaluated.
  {
    deno_core::scope!(scope, runtime);
    let global_test: v8::Local<v8::String> =
      JsRuntime::eval(scope, "globalThis.TEST").unwrap();
    assert_eq!(
      serde_v8::to_utf8(global_test.to_string(scope).unwrap(), scope),
      String::from("foo"),
    );
  }

  // Dynamic imports of ext: from non-ext: modules are not allowed.
  let dyn_import_promise = realm
    .execute_script(
      runtime.v8_isolate(),
      "",
      "import('ext:module_snapshot/test.js')",
    )
    .unwrap();
  #[allow(deprecated, reason = "TODO: document")]
  let dyn_import_result =
    futures::executor::block_on(runtime.resolve_value(dyn_import_promise));
  assert_eq!(
    dyn_import_result.err().unwrap().to_string().as_str(),
    r#"Uncaught (in promise) TypeError: Importing ext: modules is only allowed from modules built into the runtime. Tried to import ext:module_snapshot/test.js from (no referrer)"#
  );

  // But not a new one
  let dyn_import_promise = realm
    .execute_script(
      runtime.v8_isolate(),
      "",
      "import('ext:module_snapshot/test2.js')",
    )
    .unwrap();
  #[allow(deprecated, reason = "TODO: document")]
  let dyn_import_result =
    futures::executor::block_on(runtime.resolve_value(dyn_import_promise));
  assert!(dyn_import_result.is_err());
  assert_eq!(
    dyn_import_result.err().unwrap().to_string().as_str(),
    r#"Uncaught (in promise) TypeError: Importing ext: modules is only allowed from modules built into the runtime. Tried to import ext:module_snapshot/test2.js from (no referrer)"#
  );
}

#[test]
pub fn snapshot_with_additional_extensions() {
  let _snapshot_lock = super::snapshot_test_lock();
  #[op2]
  #[string]
  fn op_before() -> String {
    "before".to_owned()
  }

  #[op2]
  #[string]
  fn op_after() -> String {
    "after".to_owned()
  }

  deno_core::extension!(
    before_snapshot,
    ops = [op_before],
    esm_entry_point = "ext:module_snapshot/before.js",
    esm = ["ext:module_snapshot/before.js" =
      // If this throws, we accidentally tried to evaluate this module twice
      { source = "if (globalThis.before) { throw 'twice?' } globalThis.before = () => { globalThis.BEFORE = Deno.core.ops.op_before(); };" },]
  );
  deno_core::extension!(
    after_snapshot,
    ops = [op_after],
    esm_entry_point = "ext:module_snapshot/after.js",
    esm = ["ext:module_snapshot/after.js" = {
      source =
        "globalThis.before(); globalThis.AFTER = Deno.core.ops.op_after();"
    },]
  );

  let snapshot = {
    let runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
      extensions: vec![before_snapshot::init()],
      ..Default::default()
    });

    Box::leak(runtime.snapshot())
  };

  let mut runtime = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    extensions: vec![before_snapshot::init(), after_snapshot::init()],
    ..Default::default()
  });

  // Make sure the module was evaluated.
  {
    deno_core::scope!(scope, runtime);
    let global_test: v8::Local<v8::String> =
      JsRuntime::eval(scope, "globalThis.BEFORE + '/' + globalThis.AFTER")
        .unwrap();
    assert_eq!(
      serde_v8::to_utf8(global_test.to_string(scope).unwrap(), scope),
      String::from("before/after"),
    );
  }
}

#[test]
fn lazy_loaded_esm_not_snapshotted_but_metadata_survives() {
  let _snapshot_lock = super::snapshot_test_lock();
  let snapshot = {
    deno_core::extension!(
      test_ext,
      lazy_loaded_esm =
        ["custom:lazy_mod" = { source = "export const value = 'lazy';" },]
    );

    let runtime = JsRuntimeForSnapshot::new(RuntimeOptions {
      extensions: vec![test_ext::init()],
      ..Default::default()
    });

    runtime.snapshot()
  };

  let snapshot = Box::leak(snapshot);

  // The source is already embedded in the residual source table passed to the
  // runtime below. Keep its external-string slot for snapshot index alignment,
  // but do not duplicate its bytes in the snapshot sidecar.
  {
    let (_, sidecar) = crate::runtime::snapshot::deconstruct(snapshot);
    assert_eq!(
      sidecar.snapshot_data.external_strings.last().copied(),
      Some(&[][..])
    );
  }

  // When loading from the snapshot, the lazy ESM module should NOT
  // be in the module map (not compiled/instantiated), but the metadata
  // should be present in known_lazy_esm.
  deno_core::extension!(
    test_ext,
    lazy_loaded_esm =
      ["custom:lazy_mod" = { source = "export const value = 'lazy';" },]
  );

  let mut runtime = JsRuntime::new(RuntimeOptions {
    startup_snapshot: Some(snapshot),
    extensions: vec![test_ext::init()],
    ..Default::default()
  });

  // Verify: module is NOT in the module map
  {
    let module_map = runtime.main_realm().0.module_map();
    assert!(
      module_map
        .get_id("custom:lazy_mod", RequestedModuleType::None)
        .is_none(),
      "lazy_loaded_esm module should NOT be in the snapshot module map"
    );
  }

  // Verify: module IS known as a lazy ESM
  {
    let module_map = runtime.main_realm().0.module_map();
    assert!(
      module_map.has_lazy_esm_source("custom:lazy_mod"),
      "lazy_loaded_esm module should be in known_lazy_esm metadata"
    );
  }

  // Verify: the module can be loaded on first access
  runtime
    .execute_script(
      "test.js",
      r#"
      const mod = Deno.core.createLazyLoader("custom:lazy_mod")();
      if (mod.value !== "lazy") throw new Error("expected 'lazy', got " + mod.value);
      Deno.core.print("lazy ESM survived snapshot without being snapshotted\n");
      "#,
    )
    .unwrap();

  // After loading, the module IS in the module map
  {
    let module_map = runtime.main_realm().0.module_map();
    assert!(
      module_map
        .get_id("custom:lazy_mod", RequestedModuleType::None)
        .is_some(),
      "lazy_loaded_esm module should now be in the module map after loading"
    );
  }
}

/// Snapshot -> restore into `JsRuntimeForSnapshot` -> snapshot -> restore,
/// with an extension that ships JavaScript. The second snapshot must keep the
/// externalized sources inherited from the first, since the heap references
/// them by external-reference index.
#[test]
fn will_snapshot_chained_with_extension_sources() {
  let _snapshot_lock = super::snapshot_test_lock();
  deno_core::extension!(
    chained_ext,
    esm_entry_point = "ext:chained_ext/eager.js",
    // `eagerLater` / `later` are deliberately never called before the
    // snapshots: V8 keeps them uncompiled and parses them from the external
    // source string on first call, so a wrong string is detected.
    esm = ["ext:chained_ext/eager.js" = {
      source = "globalThis.eagerAnswer = 42; globalThis.eagerLater = function () { return 'eager-' + eagerAnswer; };"
    }],
    lazy_loaded_js = ["ext:chained_ext/lazy.js" = {
      source = "(function () { const answer = 43; function later() { return 'lazy-' + answer; } return { answer, later }; })();"
    }],
  );
  fn opts(snapshot: Option<&'static [u8]>) -> RuntimeOptions {
    RuntimeOptions {
      startup_snapshot: snapshot,
      extensions: vec![chained_ext::init()],
      ..Default::default()
    }
  }

  // generation 0: evaluate both the eager module and the lazy script
  let s1 = {
    let mut runtime = JsRuntimeForSnapshot::new(opts(None));
    runtime
      .execute_script(
        "a.js",
        "const m = Deno.core.loadExtScript('ext:chained_ext/lazy.js');\n\
         globalThis.later = m.later;\n\
         globalThis.a = eagerAnswer + m.answer;",
      )
      .unwrap();
    runtime.snapshot()
  };
  let s1: &'static [u8] = Box::leak(s1);
  let (_, s1_sidecar) = crate::runtime::snapshot::deconstruct(s1);
  let s1_strings = s1_sidecar.snapshot_data.external_strings;
  assert!(
    !s1_strings.is_empty(),
    "S1 must carry the extension sources"
  );

  // generation 1: restore S1 into a snapshot-capable runtime and snapshot again
  let s2 = {
    let mut runtime = JsRuntimeForSnapshot::new(opts(Some(s1)));
    runtime
      .execute_script("b.js", "globalThis.b = a + 1")
      .unwrap();
    runtime.snapshot()
  };
  let s2: &'static [u8] = Box::leak(s2);

  // The heap in S2 references S1's external strings by their table index, so
  // S2's sidecar must start with exactly those strings (anything the restored
  // runtime registered itself comes after them).
  let (_, s2_sidecar) = crate::runtime::snapshot::deconstruct(s2);
  let s2_strings = s2_sidecar.snapshot_data.external_strings;
  let preview = |strings: &Vec<&[u8]>| {
    strings
      .iter()
      .map(|b| {
        String::from_utf8_lossy(b)
          .chars()
          .take(24)
          .collect::<String>()
      })
      .collect::<Vec<_>>()
  };
  assert!(
    s2_strings.len() >= s1_strings.len()
      && s2_strings[..s1_strings.len()] == s1_strings[..],
    "second snapshot dropped inherited sources: S1 {:?}, S2 {:?}",
    preview(&s1_strings),
    preview(&s2_strings),
  );

  // generation 2: restore S2, use state from both earlier generations, and
  // compile functions from both extension sources for the first time.
  let mut runtime = JsRuntime::new(opts(Some(s2)));
  let value = runtime
    .execute_script("c.js", "`${b}:${eagerLater()}:${later()}`")
    .unwrap();
  scope!(scope, runtime);
  let value = v8::Local::new(scope, &value).to_rust_string_lossy(scope);
  assert_eq!(value, "86:eager-42:lazy-43");
}
