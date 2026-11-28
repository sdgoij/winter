//! The compiled half: a WebAssembly module in the same realm, its import list as
//! its API, and the strings crossing at `(pointer, length)`.

use super::super::*;
use super::support::*;

const WASM_FIXTURE: &str = include_str!("../../../fixtures/failed-command-wasm/extension.wat");

/// An extension whose only half is the module in `wasm`.
fn wasm_extension(wasm: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().join("wasm");
    std::fs::create_dir_all(&dir).expect("dir");
    write(
        &dir,
        "extension.toml",
        "id = \"test.wasm\"\nname = \"Wasm\"\nversion = \"1.0.0\"\napi = 1\nmodule = \"extension.wasm\"\n",
    );
    std::fs::write(dir.join("extension.wasm"), wasm).expect("wasm");
    (temp, dir)
}

fn load_wasm(wasm: &[u8]) -> Result<(Engine, Vec<String>), Error> {
    let (_temp, dir) = wasm_extension(wasm);
    let report = discover(&Options {
        roots: vec![dir.clone()],
        disabled: Vec::new(),
    });
    assert_eq!(report.loaded.len(), 1, "{:?}", report.skipped);
    let mut engine = Engine::default();
    engine.load(&report.loaded[0])?;
    engine.freeze();
    let logs = engine.take_logs();
    Ok((engine, logs))
}

#[test]
fn a_wasm_only_extension_logs_and_registers_its_command() {
    let wasm = wat::parse_str(WASM_FIXTURE).expect("the fixture assembles");
    let (mut engine, logs) = load_wasm(&wasm).expect("the module loads");
    assert!(logs.iter().any(|line| line == "test.wasm: hello from wasm"), "{logs:?}");
    // The module wrote UTF-8; the host decoded it.
    assert!(logs.iter().any(|line| line == "test.wasm: café ✓"), "{logs:?}");
    // Nothing has been dispatched yet, so the snapshot the module read is
    // `null`, which is how it tells `winter_init` apart from a callback.
    assert!(logs.iter().any(|line| line == "test.wasm: null"), "{logs:?}");

    let commands = engine.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].key, "test.wasm:hello-wasm");
    assert_eq!(commands[0].label, "Hello from wasm");

    let mut host = Recorder {
        focused: Some(PaneInfo {
            id: "7".to_string(),
            tab: 0,
            focused: true,
            title: "shell".to_string(),
            program: "zsh".to_string(),
            columns: 80,
            rows: 24,
        }),
        ..Recorder::default()
    };
    assert!(engine.run(&mut host, "test.wasm:hello-wasm"));
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line == "test.wasm: A wasm command ran"),
        "{logs:?}"
    );
    // The typed accessor answered with the pane the host put in the snapshot.
    assert!(logs.iter().any(|line| line == "test.wasm: 7"), "{logs:?}");
}

#[test]
fn the_event_payload_and_the_snapshot_cross_the_boundary() {
    let wasm = wat::parse_str(WASM_FIXTURE).expect("the fixture assembles");
    let (mut engine, _logs) = load_wasm(&wasm).expect("the module loads");

    let mut host = Recorder {
        focused: Some(PaneInfo {
            id: "7".to_string(),
            tab: 0,
            focused: true,
            title: "shell".to_string(),
            program: "zsh".to_string(),
            columns: 80,
            rows: 24,
        }),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::CommandFinished { row: 1, error: true });
    // The module logged the bytes the host wrote into its memory. The key
    // order is serde_json's, so match the fields rather than the text.
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line.starts_with("test.wasm: {")
            && line.contains("\"row\":1")
            && line.contains("\"error\":true")),
        "{logs:?}"
    );
    // And it read the same picture a script handler is handed: the head of
    // the snapshot, with the pane the host put in it.
    assert!(
        logs.iter().any(|line| line.starts_with("test.wasm: {")
            && line.contains("\"focused\":{")
            && line.contains("\"columns\":80")),
        "{logs:?}"
    );
    assert_eq!(
        host.notified,
        [("Wasm fixture".to_string(), "a command failed".to_string())]
    );
}

#[test]
fn a_compiled_module_reads_its_asset_bytes() {
    let wasm = wat::parse_str(WASM_FIXTURE).expect("the fixture assembles");
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().join("with-asset");
    std::fs::create_dir_all(&dir).expect("dir");
    write(
        &dir,
        "extension.toml",
        "id = \"test.asset\"\nname = \"Asset\"\nversion = \"1.0.0\"\napi = 1\nmodule = \"extension.wasm\"\n\n[assets]\ngreeting = \"greeting.txt\"\n",
    );
    std::fs::write(dir.join("extension.wasm"), &wasm).expect("wasm");
    std::fs::write(dir.join("greeting.txt"), "hello from an asset\n").expect("asset");

    let report = discover(&Options {
        roots: vec![dir],
        disabled: Vec::new(),
    });
    assert_eq!(report.loaded.len(), 1, "{:?}", report.skipped);
    let mut engine = Engine::default();
    engine.load(&report.loaded[0]).expect("the module loads");
    engine.freeze();
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line == "test.asset: hello from an asset"),
        "{logs:?}"
    );
}

#[test]
fn a_module_that_imports_what_the_host_does_not_grant_is_refused() {
    let wasm = wat::parse_str(
        r#"(module
                 (import "winter" "now" (func $now (result f64)))
                 (memory (export "memory") 1)
                 (func (export "winter_abi") (result i32) (i32.const 1)))"#,
    )
    .expect("assembles");
    let error = load_wasm(&wasm).err().expect("an ungranted import must be refused");
    assert!(error.message.contains("winter.now"), "{}", error.message);
}

#[test]
fn a_module_with_another_abi_is_refused() {
    let wasm = wat::parse_str(
        r#"(module
                 (memory (export "memory") 1)
                 (func (export "winter_abi") (result i32) (i32.const 2)))"#,
    )
    .expect("assembles");
    let error = load_wasm(&wasm).err().expect("another ABI must be refused");
    assert!(error.message.contains("ABI 2"), "{}", error.message);
}

/// Writes `extension.wasm` beside the fixture's source after an edit to the
/// WAT. Ignored: it writes into the tree, so it is a deliberate step.
#[test]
#[ignore = "writes the fixture's compiled module"]
fn regenerate_the_wasm_fixture() {
    let bytes = wat::parse_str(WASM_FIXTURE).expect("the fixture assembles");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/failed-command-wasm/extension.wasm");
    std::fs::write(&path, bytes).expect("write");
}
