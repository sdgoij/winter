//! The capability modules: actions, the terminal reads and the workspace
//! (ADR 090).
//!
//! Both directions are checked: the paths a handler gets its answer from, and
//! the direct eval seam, so a write or a refusal is asserted without a log line.

use super::super::*;
use super::support::*;

#[test]
fn a_handler_reads_the_workspace_the_screen_and_the_actions() {
    let (_temp, dir) = extension(
        r#"
            winter.events.on("bell", () => {
              const panes = winter.workspace.panes();
              const view = winter.terminal.snapshot();
              const rows = winter.terminal.rows(10, 1);
              winter.app.log(JSON.stringify({
                panes: panes.length,
                tab: panes[0].tab,
                focused: panes[0].focused,
                cursor: view.cursor.column + "," + view.cursor.row,
                tracking: view.modes.mouseTracking,
                wrapped: rows[0].wrapped,
                hyperlink: rows[0].segments[0].hyperlink,
                supported: winter.actions.supports("splitHorizontal"),
              }));
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let pane = PaneInfo {
        id: "7".to_string(),
        tab: 0,
        focused: true,
        title: "shell".to_string(),
        program: "zsh".to_string(),
        columns: 80,
        rows: 24,
    };
    let mut host = Recorder {
        panes: vec![pane.clone()],
        focused: Some(pane),
        cursor: Some(CursorInfo {
            column: 3,
            row: 2,
            visible: true,
        }),
        scroll: Some(ScrollInfo {
            scroll: 0,
            max: 10,
            document: 34,
            visible: 24,
        }),
        modes: Some(ModesInfo {
            mouse_tracking: true,
            bracketed_paste: false,
            application_cursor: false,
            focus_events: false,
            alternate_buffer: false,
        }),
        rows: vec![RowInfo {
            index: 10,
            text: "hi".to_string(),
            wrapped: true,
            segments: vec![SegmentInfo {
                column: 0,
                cells: 2,
                text: "hi".to_string(),
                hyperlink: Some("https://example.com".to_string()),
                bold: false,
                italic: false,
                underline: false,
                inverse: false,
            }],
        }],
        actions: vec!["splitHorizontal".to_string()],
        ..Recorder::default()
    };

    engine.emit(&mut host, &Event::Bell);

    let logs = engine.take_logs();
    let line = logs
        .iter()
        .find(|line| line.starts_with("test.fixture: {"))
        .unwrap_or_else(|| panic!("no report: {logs:?}"));
    assert!(line.contains("\"panes\":1"), "{line}");
    assert!(line.contains("\"tab\":0"), "{line}");
    assert!(line.contains("\"focused\":true"), "{line}");
    assert!(line.contains("\"cursor\":\"3,2\""), "{line}");
    assert!(line.contains("\"tracking\":true"), "{line}");
    assert!(line.contains("\"wrapped\":true"), "{line}");
    assert!(line.contains("\"hyperlink\":\"https://example.com\""), "{line}");
    assert!(line.contains("\"supported\":true"), "{line}");
}

#[test]
fn a_handler_runs_actions_and_focuses_panes_and_the_shell_may_decline() {
    let (_temp, dir) = extension(
        r#"
            winter.commands.add("go", "Go", () => {
              winter.actions.run("splitHorizontal");
              winter.actions.run("notAnAction");
              winter.workspace.split("down");
              winter.workspace.focus("8");
              winter.workspace.focus("99");
            });
            "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder {
        panes: vec![PaneInfo {
            id: "8".to_string(),
            tab: 1,
            focused: false,
            title: "other".to_string(),
            program: "sh".to_string(),
            columns: 40,
            rows: 12,
        }],
        actions: vec!["splitHorizontal".to_string(), "splitVertical".to_string()],
        ..Recorder::default()
    };

    assert!(engine.run(&mut host, "test.fixture:go"));

    assert_eq!(host.ran, ["splitHorizontal", "notAnAction", "splitVertical"]);
    assert_eq!(host.focused_panes, ["8", "99"]);
    let logs = engine.take_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("does not run the action `notAnAction`")),
        "{logs:?}"
    );
    assert!(
        logs.iter().any(|line| line.contains("could not focus the pane `99`")),
        "{logs:?}"
    );
}

#[test]
fn the_capability_surface_answers_and_refuses_directly() {
    // An entry with nothing to register: the cases ask `winter` themselves.
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let pane = PaneInfo {
        id: "7".to_string(),
        tab: 0,
        focused: true,
        title: "shell".to_string(),
        program: "zsh".to_string(),
        columns: 80,
        rows: 24,
    };
    let mut host = Recorder {
        panes: vec![pane.clone()],
        focused: Some(pane),
        cursor: Some(CursorInfo {
            column: 3,
            row: 2,
            visible: true,
        }),
        scroll: Some(ScrollInfo {
            scroll: 0,
            max: 10,
            document: 34,
            visible: 24,
        }),
        modes: Some(ModesInfo {
            mouse_tracking: true,
            bracketed_paste: true,
            application_cursor: false,
            focus_events: false,
            alternate_buffer: false,
        }),
        rows: vec![RowInfo {
            index: 10,
            text: "hi".to_string(),
            wrapped: true,
            segments: vec![SegmentInfo {
                column: 0,
                cells: 2,
                text: "hi".to_string(),
                hyperlink: Some("https://example.com".to_string()),
                bold: true,
                italic: false,
                underline: false,
                inverse: false,
            }],
        }],
        actions: vec!["splitHorizontal".to_string(), "splitVertical".to_string()],
        ..Recorder::default()
    };

    // Reads, as typed JSON rather than a log line to search.
    let panes = json(&mut engine, &mut host, "JSON.stringify(winter.workspace.panes())");
    assert_eq!(panes[0]["tab"].as_u64(), Some(0));
    assert_eq!(panes[0]["focused"].as_bool(), Some(true));

    let view = json(&mut engine, &mut host, "JSON.stringify(winter.terminal.snapshot())");
    assert_eq!(view["cursor"]["column"].as_i64(), Some(3));
    assert_eq!(view["modes"]["mouseTracking"].as_bool(), Some(true));
    assert_eq!(view["modes"]["bracketedPaste"].as_bool(), Some(true));

    let rows = json(&mut engine, &mut host, "JSON.stringify(winter.terminal.rows(10, 1))");
    assert_eq!(rows.as_array().map(Vec::len), Some(1));
    assert_eq!(rows[0]["wrapped"].as_bool(), Some(true));
    assert_eq!(rows[0]["segments"][0]["bold"].as_bool(), Some(true));
    assert_eq!(
        rows[0]["segments"][0]["hyperlink"].as_str(),
        Some("https://example.com")
    );
    // A row outside the visible window is not invented.
    let outside = json(&mut engine, &mut host, "JSON.stringify(winter.terminal.rows(0, 2))");
    assert!(outside.as_array().is_some_and(|rows| rows.is_empty()));

    // What the shell says it runs, and what it does not.
    assert_eq!(
        engine
            .eval(&mut host, "winter.actions.supports('splitHorizontal') + ''")
            .as_deref(),
        Ok("true")
    );
    assert_eq!(
        engine
            .eval(&mut host, "winter.actions.supports('notAnAction') + ''")
            .as_deref(),
        Ok("false")
    );

    // The bootstrap's argument checks, thrown instead of logged.
    assert!(throws(&mut engine, &mut host, "winter.workspace.split('sideways')"));
    assert!(throws(&mut engine, &mut host, "winter.terminal.rows(0, -1)"));
    assert!(throws(&mut engine, &mut host, "winter.workspace.focus('')"));
    assert!(throws(&mut engine, &mut host, "winter.actions.run(7)"));

    // A queued call still goes through the engine's own apply path.
    let _ = engine
        .eval_run(
            &mut host,
            "winter.actions.run('splitHorizontal'); winter.workspace.split('down'); winter.workspace.focus('8'); null",
        )
        .expect("eval");
    assert_eq!(host.ran, ["splitHorizontal", "splitVertical"]);
    assert_eq!(host.focused_panes, ["8"]);

    let _ = engine
        .eval_run(&mut host, "winter.actions.run('notAnAction'); null")
        .expect("eval");
    let logs = engine.take_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("does not run the action `notAnAction`")),
        "{logs:?}"
    );
}
