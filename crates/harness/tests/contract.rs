//! The extension contract, driven through a headless shell with a real terminal.
//!
//! These are the cases a shell's toolkit makes hard to reach: the bytes a
//! program writes become rows, runs, a cursor and input modes, and the queued
//! verbs reach the pane, the tab strip and the window's refusal rules. The engine
//! and the bootstrap are the ones a shell runs; only the window is missing
//! (ADR 090).

use std::path::PathBuf;

use extensions::Event;
use extensions::ui::{Event as PanelEvent, EventKind};
use harness::Harness;

fn fixture(entry: &str) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().join("fixture");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("extension.toml"),
        "id = \"test.fixture\"\nname = \"Fixture\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n",
    )
    .expect("manifest");
    std::fs::write(dir.join("main.js"), entry).expect("entry");
    (temp, dir)
}

/// A second extension under the same root, so a discovery root has more than one
/// entry.
fn sibling(root: &std::path::Path, name: &str, id: &str, entry: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("extension.toml"),
        format!("id = \"{id}\"\nname = \"{name}\"\nversion = \"1.0.0\"\napi = 1\nentry = \"main.js\"\n"),
    )
    .expect("manifest");
    std::fs::write(dir.join("main.js"), entry).expect("entry");
}

fn eval(harness: &mut Harness, code: &str) -> String {
    harness.eval(code).unwrap_or_else(|error| panic!("{code}: {error}"))
}

/// The value of the input named `id`, wherever the tree nests it.
fn input_value(node: &extensions::ui::Node, id: &str) -> Option<String> {
    match node {
        extensions::ui::Node::Input(input) if input.id == id => Some(input.value.clone()),
        extensions::ui::Node::Stack(stack) => stack.children.iter().find_map(|child| input_value(child, id)),
        _ => None,
    }
}

fn json(harness: &mut Harness, code: &str) -> serde_json::Value {
    let text = eval(harness, code);
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{code} answered {text:?}: {error}"))
}

fn panes(harness: &mut Harness) -> Vec<serde_json::Value> {
    json(harness, "JSON.stringify(winter.workspace.panes())")
        .as_array()
        .expect("panes")
        .clone()
}

#[test]
fn a_real_terminal_answers_the_capability_reads() {
    let (_temp, dir) = fixture("// no handlers\n");
    let mut harness = Harness::start(&dir, 20, 4);

    harness.feed(b"hello\r\n");
    let view = json(&mut harness, "JSON.stringify(winter.terminal.snapshot())");
    assert_eq!(view["cursor"]["column"].as_i64(), Some(0));
    assert_eq!(view["cursor"]["row"].as_i64(), Some(1));
    assert_eq!(view["cursor"]["visible"].as_bool(), Some(true));
    assert_eq!(view["scroll"]["document"].as_i64(), Some(4));
    assert_eq!(view["scroll"]["visible"].as_i64(), Some(4));

    let rows = json(&mut harness, "JSON.stringify(winter.terminal.rows(0, 2))");
    let first = rows[0]["text"].as_str().expect("text");
    assert!(first.starts_with("hello"), "{first:?}");
    let blank = " ".repeat(20);
    assert_eq!(rows[1]["text"].as_str(), Some(blank.as_str()));
    assert_eq!(rows[1]["wrapped"].as_bool(), Some(false));

    // An OSC 8 link is resolved in the run the cells carry.
    harness.feed(b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n");
    let rows = json(&mut harness, "JSON.stringify(winter.terminal.rows(1, 1))");
    assert_eq!(
        rows[0]["segments"][0]["hyperlink"].as_str(),
        Some("https://example.com")
    );

    harness.feed(b"\x1b[?2004h");
    let view = json(&mut harness, "JSON.stringify(winter.terminal.snapshot())");
    assert_eq!(view["modes"]["bracketedPaste"].as_bool(), Some(true));
}

#[test]
fn the_capability_writes_reach_the_shell() {
    let (_temp, dir) = fixture("// no handlers\n");
    let mut harness = Harness::start(&dir, 20, 4);

    assert_eq!(
        eval(&mut harness, "winter.actions.supports('splitVertical') + ''"),
        "true"
    );
    assert_eq!(eval(&mut harness, "winter.actions.supports('find') + ''"), "false");

    harness.eval_run("winter.workspace.split('down'); null").expect("split");
    let open = panes(&mut harness);
    assert_eq!(open.len(), 2);
    assert_eq!(open[1]["focused"].as_bool(), Some(true));
    let id = open[1]["id"].as_str().expect("id").to_string();

    // The new pane is a real terminal: feed it, focus it by id, read it back.
    assert!(harness.feed_pane(id.parse().expect("numeric id"), b"second\r\n"));
    harness
        .eval_run(&format!("winter.workspace.focus('{id}'); null"))
        .expect("focus");
    let rows = json(&mut harness, "JSON.stringify(winter.terminal.rows(0, 1))");
    assert!(
        rows[0]["text"].as_str().is_some_and(|text| text.starts_with("second")),
        "{rows}"
    );

    // An action this shell does not run is declined and logged.
    harness.eval_run("winter.actions.run('find'); null").expect("run");
    let logs = harness.logs();
    assert!(
        logs.iter().any(|line| line.contains("does not run the action `find`")),
        "{logs:?}"
    );
}

#[test]
fn closing_the_last_tab_is_refused() {
    let (_temp, dir) = fixture("// no handlers\n");
    let mut harness = Harness::start(&dir, 20, 4);

    harness.eval_run("winter.actions.run('closeTab'); null").expect("close");
    let logs = harness.logs();
    assert!(logs.iter().any(|line| line.contains("closeTab")), "{logs:?}");
    assert_eq!(panes(&mut harness).len(), 1);
    assert_eq!(eval(&mut harness, "winter.tabs.list().length + ''"), "1");
}

#[test]
fn commands_and_events_reach_the_engine() {
    let (_temp, dir) = fixture(
        r#"
        winter.commands.add("go", "Go", () => {
          winter.app.log("ran");
        });
        winter.events.on("bell", () => {
          winter.app.log("bell");
        });
        "#,
    );
    let mut harness = Harness::start(&dir, 20, 4);

    assert!(harness.command("test.fixture:go"));
    harness.event(&Event::Bell);

    let logs = harness.logs();
    assert!(logs.iter().any(|line| line == "test.fixture: ran"), "{logs:?}");
    assert!(logs.iter().any(|line| line == "test.fixture: bell"), "{logs:?}");
}

#[test]
fn a_failed_extension_does_not_stop_the_harness() {
    let temp = tempfile::tempdir().expect("tempdir");
    sibling(temp.path(), "broken", "test.broken", "throw new Error(\"no\");\n");
    sibling(temp.path(), "good", "test.good", "// nothing\n");

    let mut harness = Harness::start(temp.path(), 20, 4);
    let logs = harness.logs();
    assert!(logs.iter().any(|line| line.contains("test.broken")), "{logs:?}");
    // The working extension still answers, and the window is still there.
    assert_eq!(eval(&mut harness, "winter.tabs.list().length + ''"), "1");
}

#[test]
fn a_panel_reaches_the_headless_shell_and_its_event_round_trips() {
    let (_temp, dir) = fixture(
        r#"
        winter.commands.add("open", "Open", () => {
          globalThis.__panel = winter.ui.panel({
            title: "Git",
            width: 320,
            onEvent: (event) => winter.app.log("event " + event.kind + ":" + event.id),
          });
          globalThis.__panel.render({
            type: "stack",
            direction: "column",
            children: [
              { type: "label", text: "Branch: main" },
              { type: "button", id: "refresh", label: "Refresh" },
            ],
          });
        });
        "#,
    );
    let mut harness = Harness::start(&dir, 20, 4);

    assert!(harness.command("test.fixture:open"));
    let panel = harness.panels().get("test.fixture:panel1").expect("the panel");
    assert_eq!(panel.title.as_deref(), Some("Git"));
    assert_eq!(panel.width, Some(320));

    assert!(harness.panel_event(
        "test.fixture:panel1",
        &PanelEvent {
            kind: EventKind::Invoke,
            id: "refresh".to_string(),
            value: None,
        },
    ));
    let logs = harness.logs();
    assert!(
        logs.iter().any(|line| line == "test.fixture: event invoke:refresh"),
        "{logs:?}"
    );
}

#[test]
fn an_invalid_panel_is_refused_by_the_headless_shell() {
    let (_temp, dir) = fixture("// no handlers\n");
    let mut harness = Harness::start(&dir, 20, 4);

    harness
        .eval_run(r#"winter.ui.panel({}).render({ type: "label", text: "x", size: 2 }); null"#)
        .expect("eval");

    assert!(harness.panels().is_empty());
    let logs = harness.logs();
    assert!(
        logs.iter().any(|line| line.contains("the panel was refused")),
        "{logs:?}"
    );
}

#[test]
fn a_side_panel_carries_its_edge() {
    let (_temp, dir) = fixture(
        r#"
        winter.commands.add("side", "Side", () => {
          winter.ui.panel({ slot: "side", edge: "left", width: 200 })
            .render({ type: "label", text: "Side" });
        });
        "#,
    );
    let mut harness = Harness::start(&dir, 20, 4);
    assert!(harness.command("test.fixture:side"));
    let panel = harness.panels().get("test.fixture:panel1").expect("the side panel");
    assert_eq!(panel.slot, extensions::ui::Slot::Side);
    assert_eq!(panel.edge, extensions::ui::Edge::Left);
    assert_eq!(panel.width, Some(200));
}

#[test]
fn the_packaged_panel_demo_opens_and_answers() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let mut harness = Harness::start(&root, 40, 10);

    assert!(harness.command("winter.panel-demo:panel-demo"));
    let panel = harness
        .panels()
        .get("winter.panel-demo:panel1")
        .expect("the demo's card");
    assert_eq!(panel.title.as_deref(), Some("Panel demo"));
    assert_eq!(panel.width, Some(340));

    // The image node's bytes crossed with the tree, not just its name.
    let icon = std::fs::read(root.join("winter.panel-demo/icon.png")).expect("the demo icon");
    let assets = harness
        .panel_assets("winter.panel-demo:panel1")
        .expect("the panel's assets");
    assert_eq!(assets.get("icon").map(|bytes| &bytes[..]), Some(icon.as_slice()));

    // A click rebuilds the same card with the counter advanced.
    assert!(harness.panel_event(
        "winter.panel-demo:panel1",
        &PanelEvent {
            kind: EventKind::Invoke,
            id: "count".to_string(),
            value: None,
        },
    ));
    assert!(harness.panels().contains_key("winter.panel-demo:panel1"));

    // The same command closes it.
    assert!(harness.command("winter.panel-demo:panel-demo"));
    assert!(harness.panels().is_empty());
}

#[test]
fn the_panel_demo_remembers_its_note() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let data = tempfile::tempdir().expect("data");
    let mut harness = Harness::start_with_data(&root, data.path(), 40, 10);

    assert!(harness.command("winter.panel-demo:panel-demo"));
    assert!(harness.panel_event(
        "winter.panel-demo:panel1",
        &PanelEvent {
            kind: EventKind::Change,
            id: "note".to_string(),
            value: Some("remember me".to_string()),
        },
    ));

    // A new engine on the same data reads the note back into the card.
    let mut harness = Harness::start_with_data(&root, data.path(), 40, 10);
    assert!(harness.command("winter.panel-demo:panel-demo"));
    let panel = harness
        .panels()
        .get("winter.panel-demo:panel1")
        .expect("the demo's card");
    assert_eq!(input_value(&panel.root, "note").as_deref(), Some("remember me"));
}

#[test]
fn the_panel_demo_opens_a_side_dock() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let mut harness = Harness::start(&root, 40, 10);
    assert!(harness.command("winter.panel-demo:side-demo"));
    let panel = harness.panels().get("winter.panel-demo:panel1").expect("the side dock");
    assert_eq!(panel.slot, extensions::ui::Slot::Side);
    assert_eq!(panel.edge, extensions::ui::Edge::Right);
    assert_eq!(panel.width, Some(240));
}
