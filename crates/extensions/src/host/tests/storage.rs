//! The state an extension opted into persisting (ADR 090).
//!
//! Both the round trip through a real file and the refusal without the
//! capability are checked, because the opt-in is the trust boundary.

use super::super::*;
use super::support::*;

fn writable(dir: &Path, capable: bool) {
    let capabilities = if capable {
        "\n[capabilities]\nstorage = true\n"
    } else {
        ""
    };
    write(
        dir,
        "extension.toml",
        &format!(
            "id = \"test.fixture\"\nname = \"Fixture\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"{capabilities}"
        ),
    );
}

fn fixture(temp: &std::path::Path, capable: bool) -> PathBuf {
    let dir = temp.join("fixture");
    std::fs::create_dir_all(&dir).expect("dir");
    writable(&dir, capable);
    write(&dir, "main.js", "// no handlers\n");
    dir
}

#[test]
fn storage_survives_a_reload() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = fixture(temp.path(), true);
    let data = temp.path().join("data");

    let (mut engine, _) = load_with_data(&dir, &data);
    let mut host = Recorder::default();
    engine
        .eval_run(&mut host, "winter.storage.set('note', 'hello'); null")
        .expect("set");

    let (mut engine, _) = load_with_data(&dir, &data);
    let mut host = Recorder::default();
    assert_eq!(
        engine.eval(&mut host, "winter.storage.get('note') + ''").expect("get"),
        "hello"
    );
    assert!(data.join("test.fixture").join("storage.json").exists());
}

#[test]
fn storage_is_refused_without_the_capability() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = fixture(temp.path(), false);
    let data = temp.path().join("data");

    let (mut engine, _) = load_with_data(&dir, &data);
    let mut host = Recorder::default();
    assert!(throws(&mut engine, &mut host, "winter.storage.set('note', 'hello')"));
    assert!(throws(&mut engine, &mut host, "winter.storage.get('note')"));
    assert!(!data.join("test.fixture").join("storage.json").exists());
}

#[test]
fn a_write_is_committed_after_the_handler_returns() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = fixture(temp.path(), true);
    let data = temp.path().join("data");

    let (mut engine, _) = load_with_data(&dir, &data);
    let mut host = Recorder::default();
    engine
        .eval_run(
            &mut host,
            "winter.storage.set('note', 'one'); globalThis.__seen = winter.storage.get('note'); null",
        )
        .expect("set");
    // The read inside the handler saw the value from before its own write.
    assert_eq!(engine.eval(&mut host, "globalThis.__seen + ''").expect("read"), "null");
    // The next dispatch sees the committed value.
    assert_eq!(
        engine.eval(&mut host, "winter.storage.get('note') + ''").expect("read"),
        "one"
    );
}
