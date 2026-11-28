//! Loading, imports, registration and the fixtures the crate ships.
//!
//! A loader rule is proven here: a specifier resolves from the importing file, a
//! bare or climbing one is refused, registration closes after the freeze, and a
//! broken extension is skipped without stopping the rest.

use super::super::*;
use super::support::*;

#[test]
fn a_broken_extension_is_reported_and_the_rest_load() {
    let temp = tempfile::tempdir().expect("temp");
    let broken = temp.path().join("a.broken");
    std::fs::create_dir_all(&broken).expect("dir");
    write(
        &broken,
        "extension.toml",
        "id = \"a.broken\"\nname = \"Broken\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n",
    );
    write(&broken, "main.js", "this is not javascript");

    let good = temp.path().join("b.good");
    std::fs::create_dir_all(&good).expect("dir");
    write(
        &good,
        "extension.toml",
        "id = \"b.good\"\nname = \"Good\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n",
    );
    write(
        &good,
        "main.js",
        "winter.commands.add(\"greet\", \"Greet\", () => {});\n",
    );

    let report = discover(&Options {
        roots: vec![temp.path().to_path_buf()],
        disabled: Vec::new(),
    });
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);

    let (engine, failures) = Engine::load_all(&report);

    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "a.broken");
    assert_eq!(engine.commands().len(), 1);
}

#[test]
fn a_sibling_module_is_imported_from_the_extension_root() {
    let (_temp, dir) = extension(
        r#"
            import { shout } from "./lib/util.js";
            winter.commands.add("shout", "Shout", () => winter.app.log(shout("ok")));
            "#,
        &[(
            "lib/util.js",
            "export function shout(text) { return text.toUpperCase(); }\n",
        )],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();
    assert!(engine.run(&mut host, "test.fixture:shout"));
    assert_eq!(engine.take_logs(), ["test.fixture: OK"]);
}

#[test]
fn an_import_of_a_file_the_extension_does_not_ship_is_refused() {
    let (_temp, dir) = extension(
        r#"
            import { value } from "./util.js";
            winter.app.log(String(value));
            "#,
        &[("lib/util.js", "export const value = 1;\n")],
    );
    // The entry is at the root, so `./util.js` means the root's file, and
    // the only `util.js` is in `lib/`. The error says what it did ship.
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    let mut engine = Engine::default();
    let error = engine.load(&report.loaded[0]).expect_err("the root has no util.js");
    assert!(error.message.contains("does not ship"), "{}", error.message);
}

#[test]
fn a_nested_import_of_a_sibling_resolves() {
    let (_temp, dir) = extension(
        r#"
            import { value } from "./lib/entry.js";
            winter.app.log(String(value));
            "#,
        &[
            (
                "lib/entry.js",
                "import { value } from \"./util.js\";\nexport { value };\n",
            ),
            ("lib/util.js", "export const value = 1;\n"),
        ],
    );
    // `./util.js` from `lib/entry.js` is `lib/util.js`, not the root's.
    let (_engine, logs) = load(&dir);
    assert_eq!(logs, ["test.fixture: 1"]);
}

#[test]
fn two_importers_of_a_sibling_share_one_record() {
    let (_temp, dir) = extension(
        r#"
            import { a } from "./lib/a.js";
            import { b } from "./lib/b.js";
            winter.app.log(String(a + b));
            "#,
        &[
            (
                "lib/util.js",
                "winter.app.log(\"evaluated\");\nexport const value = 1;\n",
            ),
            (
                "lib/a.js",
                "import { value } from \"./util.js\";\nexport const a = value;\n",
            ),
            (
                "lib/b.js",
                "import { value } from \"./util.js\";\nexport const b = value;\n",
            ),
        ],
    );
    // Both importers resolve `./util.js` to the same key, so the module is
    // evaluated once and its side effect is seen once.
    let (_engine, logs) = load(&dir);
    let evaluated = logs.iter().filter(|line| line.ends_with("evaluated")).count();
    assert_eq!(evaluated, 1, "{logs:?}");
    assert!(logs.iter().any(|line| line == "test.fixture: 2"), "{logs:?}");
}

#[test]
fn a_specifier_that_climbs_out_of_the_root_is_refused() {
    let (_temp, dir) = extension(
        r#"
            import { value } from "./lib/a.js";
            winter.app.log(String(value));
            "#,
        &[(
            "lib/a.js",
            "import { value } from \"../../outside.js\";\nexport { value };\n",
        )],
    );
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    let mut engine = Engine::default();
    let error = engine
        .load(&report.loaded[0])
        .expect_err("two levels up from lib/ leaves the root");
    assert!(error.message.contains("climbs out"), "{}", error.message);
}

#[test]
fn a_bare_specifier_is_refused_with_the_rule() {
    let (_temp, dir) = extension(
        r#"
            import { value } from "winter";
            winter.app.log(String(value));
            "#,
        &[],
    );
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    let mut engine = Engine::default();
    let error = engine.load(&report.loaded[0]).expect_err("bare");
    assert!(error.message.contains("bare specifier"), "{}", error.message);
}

#[test]
fn an_import_of_the_entry_is_refused() {
    let (_temp, dir) = extension(
        r#"
            import { value } from "./lib/a.js";
            winter.app.log(String(value));
            "#,
        &[("lib/a.js", "import { value } from \"../main.js\";\nexport { value };\n")],
    );
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    let mut engine = Engine::default();
    let error = engine.load(&report.loaded[0]).expect_err("the entry is not a source");
    assert!(error.message.contains("entry cannot be imported"), "{}", error.message);
}

#[test]
fn a_top_level_await_that_settles_loads() {
    let (_temp, dir) = extension(
        r#"
            const ready = await Promise.resolve(41);
            winter.commands.add("answer", "Answer", () => winter.app.log(String(ready + 1)));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    assert_eq!(engine.commands().len(), 1);
    let mut host = Recorder::default();
    engine.run(&mut host, "test.fixture:answer");
    assert_eq!(engine.take_logs(), ["test.fixture: 42"]);
}

#[test]
fn a_throwing_handler_is_logged_and_the_next_extension_still_runs() {
    let temp = tempfile::tempdir().expect("tempdir");
    for (dir, id, body) in [
        ("a.throws", "a.throws", r#"throw new Error("boom");"#),
        (
            "b.logs",
            "b.logs",
            r#"winter.events.on("settingsReloaded", () => winter.app.log("alive"));"#,
        ),
    ] {
        let path = temp.path().join(dir);
        std::fs::create_dir_all(&path).expect("dir");
        write(
            &path,
            "extension.toml",
            &format!("id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n"),
        );
        write(&path, "main.js", body);
    }
    let report = discover(&Options {
        roots: vec![temp.path().to_path_buf()],
        disabled: Vec::new(),
    });
    assert_eq!(report.loaded.len(), 2);
    let mut engine = Engine::default();
    let error = engine.load(&report.loaded[0]).expect_err("the entry throws");
    assert!(!error.message.is_empty());
    engine.load(&report.loaded[1]).expect("the second extension loads");
    engine.freeze();

    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line == "b.logs: alive"), "{logs:?}");
}

#[test]
fn a_throw_inside_a_handler_is_caught_for_that_handler_only() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("paneFocused", () => { throw new Error("nope"); });
            winter.events.on("paneFocused", () => winter.app.log("second"));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::PaneFocused);
    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line.contains("nope")), "{logs:?}");
    assert!(logs.iter().any(|line| line.ends_with(": second")), "{logs:?}");
}

#[test]
fn registration_closes_after_freeze() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => winter.commands.add("late", "Late", () => {}));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    assert!(engine.commands().is_empty());
    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line.contains("registration is closed")),
        "{logs:?}"
    );
    assert!(engine.commands().is_empty());
}

#[test]
fn a_duplicate_command_id_fails_the_extension() {
    let (_temp, dir) = extension(
        r#"
            winter.commands.add("same", "One", () => {});
            winter.commands.add("same", "Two", () => {});
            "#,
        &[],
    );
    let report = discover(&Options {
        roots: vec![dir.to_path_buf()],
        disabled: Vec::new(),
    });
    let mut engine = Engine::default();
    let error = engine.load(&report.loaded[0]).expect_err("duplicate id");
    assert!(error.message.contains("already registered"), "{}", error.message);
}

#[test]
fn console_output_carries_the_extension_id() {
    let (_temp, dir) = extension(r#"console.log("hello");"#, &[]);
    let (_engine, logs) = load(&dir);
    assert!(logs.iter().any(|line| line == "test.fixture: hello"), "{logs:?}");
}

#[test]
fn an_undeclared_asset_is_refused_by_name() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => winter.app.log(winter.assets.get("nope")));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line.contains("is not declared")), "{logs:?}");
}

#[test]
fn the_identity_and_api_are_visible_to_the_extension() {
    let (_temp, dir) = extension(
        r#"
            winter.app.log(winter.extension.id + "@" + winter.extension.version + " api " + winter.api);
            "#,
        &[],
    );
    let (_engine, logs) = load(&dir);
    assert!(
        logs.iter().any(|line| line.ends_with("test.fixture@1.0.0 api 1")),
        "{logs:?}"
    );
}

/// The wasm fixture's source, compiled by the tests that need its bytes.
#[test]
fn the_shipped_fixtures_load() {
    // The compiled fixture lives with the crate; the published script ones live
    // in the repository's `extensions/` directory.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let published = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let report = discover(&Options {
        roots: vec![fixtures, published],
        disabled: Vec::new(),
    });
    assert_eq!(report.loaded.len(), 3, "{:?}", report.skipped);
    // The published demo asks for storage, so it needs a data directory the
    // way a shell gives it one.
    let data = tempfile::tempdir().expect("data");
    let (mut engine, failures) = Engine::load_all_in(&report, Some(data.path().to_path_buf()));
    assert!(failures.is_empty(), "{failures:?}");
    let mut keys: Vec<String> = engine.commands().into_iter().map(|command| command.key).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "winter.failed-command:where-am-i".to_string(),
            "winter.panel-demo:panel-demo".to_string(),
            "winter.panel-demo:side-demo".to_string(),
            "winter.wasm-fixture:hello-wasm".to_string()
        ]
    );
    // The script fixture logs its asset's bytes at load, so the shipped
    // example proves that path too.
    let logs = engine.take_logs();
    assert!(
        logs.iter()
            .any(|line| line == "winter.failed-command: asset: hello from a script asset"),
        "{logs:?}"
    );
}
