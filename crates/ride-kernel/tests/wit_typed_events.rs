//! Real Component Model `.wat` listeners: pure type imports, onion `next`,
//! WASIp2 sync exports, concurrent task-group isolation, and bundle discovery.

use std::path::Path;

use futures::future::join_all;
use ride_kernel::{
    AuthGate, BundleContext, BundlePermissions, ModuleManifest, ModulePhase, ModuleTarget,
    Orchestrator, RidePaths, Val, WasmModule, WasmRuntime,
};

const TYPES_WAT: &str = r#"
(component
  (type $c0 (record (field "count" u32)))
  (import "test:events/types@0.1.0" (instance $types
    (export "counter" (type $counter (eq $c0)))
  ))
  (alias export $types "counter" (type $counter))
  (import "test:events/counter@0.1.0" (instance $next_iface
    (export "on-event" (func (param "ctx" $counter) (result $counter)))
  ))
  (alias export $next_iface "on-event" (func $next_fn))
  (core func $next_core (canon lower (func $next_fn)))
  (core module $m
    (import "" "next" (func $next (param i32) (result i32)))
    (func (export "on-event") (param i32) (result i32)
      local.get 0
      i32.const 10
      i32.add
      call $next
      i32.const 2
      i32.mul)
  )
  (core instance $mi (instantiate $m
    (with "" (instance (export "next" (func $next_core))))
  ))
  (func $f (param "ctx" $counter) (result $counter)
    (canon lift (core func $mi "on-event")))
  (instance $out
    (export "on-event" (func $f)))
  (export "test:events/counter@0.1.0" (instance $out))
)
"#;

const EXTENSION_WAT: &str = r#"
(component
  (type $c0 (record (field "count" u32)))
  (import "test:events/types@0.1.0" (instance $types
    (export "counter" (type $counter (eq $c0)))
  ))
  (alias export $types "counter" (type $counter))
  (core module $m
    (func (export "on-event") (param i32) (result i32)
      local.get 0
      i32.const 5
      i32.add)
  )
  (core instance $mi (instantiate $m))
  (func $f (param "ctx" $counter) (result $counter)
    (canon lift (core func $mi "on-event")))
  (instance $out
    (export "on-event" (func $f)))
  (export "test:events/counter@0.1.0" (instance $out))
)
"#;

const IMPORT_ONLY_WAT: &str = r#"
(component
  (type $c0 (record (field "count" u32)))
  (import "test:events/types@0.1.0" (instance $types
    (export "counter" (type $counter (eq $c0)))
  ))
  (alias export $types "counter" (type $counter))
  (import "test:events/counter@0.1.0" (instance $iface
    (export "on-event" (func (param "ctx" $counter) (result $counter)))
  ))
)
"#;

fn manifest(name: &str, phase: ModulePhase, listens: bool) -> ModuleManifest {
    let mut manifest = ModuleManifest::new(name)
        .with_target(ModuleTarget::Kernel)
        .with_phase(phase);
    if listens {
        manifest = manifest.with_accept("test:events/counter@0.1.0");
    }
    manifest
}

fn prepare(
    runtime: &WasmRuntime,
    wat: &str,
    manifest: ModuleManifest,
    sandbox: &Path,
) -> WasmModule {
    runtime
        .prepare_module(
            manifest,
            BundleContext::new("test", sandbox, BundlePermissions::default()),
            wat.as_bytes(),
        )
        .expect("component prepares")
}

async fn count_round_trip(bus: &ride_kernel::Bus) -> Vec<u32> {
    let calls = (0..16).map(|n| {
        let bus = bus.clone();
        async move {
            let out = bus
                .call_onion(
                    "test:events/counter@0.1.0",
                    "on-event",
                    vec![Val::Record(vec![("count".into(), Val::U32(n))])],
                )
                .await
                .expect("onion dispatch");
            let Val::Record(fields) = out.first().cloned().expect("one result") else {
                panic!("event returned a non-record");
            };
            let Val::U32(count) = fields
                .into_iter()
                .find(|(name, _)| name == "count")
                .expect("count field")
                .1
            else {
                panic!("count was not a u32");
            };
            count
        }
    });
    join_all(calls).await
}

#[tokio::test]
async fn pure_wat_listeners_weave_types_next_and_concurrent_turns() {
    let home = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::new().unwrap();
    let sandbox = home.path().join("sandbox");
    let intercept = prepare(
        &runtime,
        TYPES_WAT,
        manifest("intercept", ModulePhase::Intercept, true).with_emit("test:events/counter@0.1.0"),
        &sandbox,
    );
    let extension = prepare(
        &runtime,
        EXTENSION_WAT,
        manifest("core", ModulePhase::Core, true),
        &sandbox,
    );
    let bus = Orchestrator::new()
        .with_module(intercept)
        .with_module(extension)
        .bus();
    for (n, count) in count_round_trip(&bus).await.into_iter().enumerate() {
        assert_eq!(count, (n as u32 + 10 + 5) * 2);
    }
}

#[tokio::test]
async fn undeclared_event_imports_and_missing_exports_are_rejected() {
    let home = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::new().unwrap();
    let sandbox = home.path().join("sandbox");
    let err = runtime
        .prepare_module(
            manifest("import-only", ModulePhase::Extension, false),
            BundleContext::new("test", &sandbox, BundlePermissions::default()),
            IMPORT_ONLY_WAT.as_bytes(),
        )
        .err()
        .expect("undeclared import rejected");
    assert!(err.contains("without declaring it in"), "{err}");

    let err = runtime
        .prepare_module(
            manifest("missing-export", ModulePhase::Extension, true),
            BundleContext::new("test", &sandbox, BundlePermissions::default()),
            b"(component)".as_slice(),
        )
        .err()
        .expect("missing export rejected");
    assert!(err.contains("does not export"), "{err}");
}

#[tokio::test]
async fn boot_scans_and_mounts_external_wat_bundles() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    for (dir, name, phase, wat, emits) in [
        (
            "01-intercept",
            "intercept",
            "intercept",
            TYPES_WAT,
            "\"emits\":[\"test:events/counter@0.1.0\"],",
        ),
        ("02-core", "core", "core", EXTENSION_WAT, ""),
    ] {
        let bundle = paths.root().join("bundles").join(dir);
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("bundle.json"),
            format!(
                r#"{{"name":"{name}","version":"0.1.0","protocol":"0.1.0","modules":[{{"name":"{name}","target":"kernel","wasm":"module.wat","phase":"{phase}",{emits}"accepts":["test:events/counter@0.1.0"]}}]}}"#
            ),
        )
        .unwrap();
        std::fs::write(bundle.join("module.wat"), wat).unwrap();
    }
    let auth = AuthGate::open(&paths).unwrap();
    let wasm = ride_kernel::host::ride_std_wasm_bytes(None).expect("ride_std.wasm");
    let orchestrator = ride_kernel::host::boot_wasm_orchestrator(wasm, &paths, auth, None).unwrap();
    for (n, count) in count_round_trip(&orchestrator.bus())
        .await
        .into_iter()
        .enumerate()
    {
        assert_eq!(count, (n as u32 + 10 + 5) * 2);
    }
}
