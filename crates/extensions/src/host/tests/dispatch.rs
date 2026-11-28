//! Commands, events, the snapshot, the queued writes and the scrollback.
//!
//! These are the observations and the handover: what a handler sees, what it
//! queues, and what the engine applies after it returns (ADR 086).

use super::super::*;
use super::support::*;

#[test]
fn a_registered_command_runs_and_reaches_the_shell() {
    let (_temp, dir) = extension(
        r#"
            winter.commands.add("greet", "Greet", () => winter.app.notify("Winter", "hi"));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let commands = engine.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].key, "test.fixture:greet");
    assert_eq!(commands[0].label, "Greet");

    let mut host = Recorder::default();
    assert!(engine.run(&mut host, "test.fixture:greet"));
    assert_eq!(host.notified, [("Winter".to_string(), "hi".to_string())]);
}

#[test]
fn a_handler_reads_one_snapshot_of_the_shell() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("commandFinished", (event) => {
              winter.panes.send(winter.panes.text() + event.row + ":" + event.error + "\n");
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder {
        text: "prompt$ ".to_string(),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::CommandFinished { row: 7, error: true });
    assert_eq!(host.sent, ["prompt$ 7:true\n"]);
}

#[test]
fn the_clipboard_the_tab_strip_and_the_url_opener_are_writes() {
    let (_temp, dir) = extension(
        r#"
            winter.commands.add("all", "All", () => {
              winter.app.clipboard.write("copied");
              winter.tabs.select(2);
              winter.tabs.open();
              winter.tabs.close(1);
              winter.app.openUrl("https://example.com");
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();
    assert!(engine.run(&mut host, "test.fixture:all"));
    assert_eq!(host.copied, ["copied"]);
    assert_eq!(host.selected, [2]);
    assert_eq!(host.opened_tabs, 1);
    assert_eq!(host.closed, [1]);
    assert_eq!(host.opened, ["https://example.com"]);
}

#[test]
fn the_event_names_and_payloads_are_the_api() {
    assert_eq!(Event::Bell.name(), "bell");
    assert_eq!(Event::Bell.payload(), "{}");

    let note = Event::Notification {
        title: "Build".to_string(),
        body: "done".to_string(),
    };
    assert_eq!(note.name(), "notification");
    assert!(note.payload().contains("\"title\":\"Build\""), "{}", note.payload());
    assert!(note.payload().contains("\"body\":\"done\""), "{}", note.payload());

    let exited = Event::PaneExited {
        tab: 2,
        pane: "7".to_string(),
    };
    assert_eq!(exited.name(), "paneExited");
    assert!(
        exited.payload().contains("\"tab\":2") && exited.payload().contains("\"pane\":\"7\""),
        "{}",
        exited.payload()
    );

    let split = Event::PaneSplit {
        tab: 0,
        pane: "8".to_string(),
    };
    assert_eq!(split.name(), "paneSplit");
    assert!(
        split.payload().contains("\"tab\":0") && split.payload().contains("\"pane\":\"8\""),
        "{}",
        split.payload()
    );
}

#[test]
fn a_handler_is_called_for_the_bell_and_pane_events() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("bell", () => winter.app.log("bell"));
            winter.events.on("paneSplit", (event) => winter.app.log("split " + event.pane));
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::Bell);
    engine.emit(
        &mut host,
        &Event::PaneSplit {
            tab: 0,
            pane: "8".to_string(),
        },
    );
    assert_eq!(engine.take_logs(), ["test.fixture: bell", "test.fixture: split 8"]);
}

#[test]
fn one_extension_runs_another_extension_s_command() {
    let temp = tempfile::tempdir().expect("tempdir");
    for (id, body) in [
        (
            "a.caller",
            r#"winter.commands.add("call", "Call", () => winter.commands.run("b.callee:work"));"#,
        ),
        (
            "b.callee",
            r#"winter.commands.add("work", "Work", () => winter.app.log("ran"));"#,
        ),
    ] {
        let path = temp.path().join(id);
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
    let mut engine = Engine::default();
    for loaded in &report.loaded {
        engine.load(loaded).expect("load");
    }
    engine.freeze();
    let _ = engine.take_logs();

    let mut host = Recorder::default();
    assert!(engine.run(&mut host, "a.caller:call"));
    assert_eq!(engine.take_logs(), ["b.callee: ran"]);
}

#[test]
fn the_dispatcher_is_not_writable_and_not_enumerable() {
    let (_temp, dir) = extension(
        r#"
            const descriptor = Object.getOwnPropertyDescriptor(winter, "__dispatch");
            winter.app.log("hidden:" + descriptor.enumerable + ":" + descriptor.writable);
            "#,
        &[],
    );
    let (mut engine, logs) = load(&dir);
    assert!(
        logs.iter().any(|line| line.ends_with(": hidden:false:false")),
        "{logs:?}"
    );
    let mut host = Recorder::default();
    engine.emit(&mut host, &Event::PaneFocused);
}
