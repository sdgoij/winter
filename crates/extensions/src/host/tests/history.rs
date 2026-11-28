//! The scrollback: the bounded walk in the snapshot and the continuation a
//! handler asks for when it needs more (ADR 086).

use super::super::*;
use super::support::*;

#[test]
fn a_handler_reads_the_scrollback_it_asks_for() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => {
              winter.app.log("history: " + winter.panes.history(2).split("\n").join("|"));
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder {
        history: "one\ntwo\nthree\nfour".to_string(),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line == "test.fixture: history: three|four"),
        "{logs:?}"
    );
}

#[test]
fn a_handler_that_asks_for_more_history_than_the_snapshot_holds_gets_what_it_has() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => {
              winter.app.log("history: [" + winter.panes.history(500) + "]");
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder {
        history: "only".to_string(),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line == "test.fixture: history: [only]"),
        "{logs:?}"
    );
}

#[test]
fn a_handler_can_ask_for_more_history_than_the_snapshot_holds() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => {
              winter.panes.history(500, (text) => {
                const rows = text === "" ? [] : text.split("\n");
                winter.app.log("rows: " + rows.length);
                winter.app.notify("History", "continued");
              });
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);

    // More rows than the snapshot gathers, so the answer is a continuation
    // the host serves after the handler returns.
    let long: Vec<String> = (0..300).map(|row| format!("row {row}")).collect();
    let mut host = Recorder {
        history: long.join("\n"),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::SettingsReloaded);

    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line == "test.fixture: rows: 300"), "{logs:?}");
    // And what the continuation queued reached the shell like any other call.
    assert_eq!(host.notified, [("History".to_string(), "continued".to_string())]);
}

#[test]
fn a_history_continuation_may_ask_again() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("settingsReloaded", () => {
              winter.panes.history(500, () => {
                winter.panes.history(600, (text) => {
                  winter.app.log("second: " + text.split("\n").length);
                });
              });
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let long: Vec<String> = (0..300).map(|row| format!("row {row}")).collect();
    let mut host = Recorder {
        history: long.join("\n"),
        ..Recorder::default()
    };
    engine.emit(&mut host, &Event::SettingsReloaded);
    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line == "test.fixture: second: 300"), "{logs:?}");
}
