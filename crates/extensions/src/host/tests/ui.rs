//! The declarative UI: validation, the panel cap and the event path (ADR 090).

use super::support::*;
use crate::ui::{Event, EventKind};

const RENDER: &str = r#"
(function () {
  const panel = winter.ui.panel({ title: "Git", width: 320 });
  globalThis.__panel = panel;
  panel.render({
    type: "stack",
    direction: "column",
    gap: 6,
    padding: 12,
    children: [
      { type: "label", text: "Branch: main", weight: "strong" },
      { type: "button", id: "refresh", label: "Refresh" },
    ],
  });
})();
"#;

#[test]
fn a_handler_describes_a_panel_and_the_shell_records_it() {
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    engine.eval_run(&mut host, RENDER).expect("render");

    assert_eq!(host.panels.len(), 1);
    let (id, panel) = &host.panels[0];
    assert_eq!(id, "test.fixture:panel1");
    assert_eq!(panel.title.as_deref(), Some("Git"));
    assert_eq!(panel.width, Some(320));
    match &panel.root {
        crate::ui::Node::Stack(stack) => {
            assert_eq!(stack.children.len(), 2);
            assert!(matches!(stack.children[0], crate::ui::Node::Label(_)));
            assert!(matches!(stack.children[1], crate::ui::Node::Button(_)));
        }
        other => panic!("expected a stack, got {other:?}"),
    }
}

#[test]
fn closing_the_panel_reaches_the_shell() {
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    engine.eval_run(&mut host, RENDER).expect("render");
    engine
        .eval_run(&mut host, "globalThis.__panel.close(); null")
        .expect("close");

    assert_eq!(host.closed_panels, ["test.fixture:panel1"]);
    assert!(host.panels.is_empty());
}

#[test]
fn an_invalid_tree_is_refused_and_logged() {
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    // An unknown field is a parse error; a button with no id or command is a
    // validation error. Neither may reach the shell.
    engine
        .eval_run(
            &mut host,
            r#"winter.ui.panel({}).render({ type: "label", text: "x", size: 2 }); null"#,
        )
        .expect("eval");
    engine
        .eval_run(
            &mut host,
            r#"winter.ui.panel({}).render({ type: "button", label: "Go" }); null"#,
        )
        .expect("eval");

    assert!(host.panels.is_empty());
    let logs = engine.take_logs();
    assert!(
        logs.iter()
            .filter(|line| line.contains("the panel was refused"))
            .count()
            >= 2,
        "{logs:?}"
    );
}

#[test]
fn a_fifth_panel_is_refused() {
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    engine
        .eval_run(
            &mut host,
            r#"
            for (let i = 0; i < 5; i++) {
              winter.ui.panel({}).render({ type: "label", text: "panel " + i });
            }
            null
            "#,
        )
        .expect("eval");

    assert_eq!(host.panels.len(), crate::ui::PANELS_MAX);
    let logs = engine.take_logs();
    assert!(logs.iter().any(|line| line.contains("panel cap")), "{logs:?}");
}

#[test]
fn a_panel_event_reaches_the_handler_that_asked_for_it() {
    let (_temp, dir) = extension(
        r#"
        winter.commands.add("open", "Open", () => {
          winter.ui.panel({
            onEvent: (event) => winter.app.log("event " + event.kind + ":" + event.id),
          }).render({ type: "button", id: "refresh", label: "Refresh" });
        });
        "#,
        &[],
    );
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    assert!(engine.run(&mut host, "test.fixture:open"));
    let delivered = engine.panel_event(
        &mut host,
        "test.fixture:panel1",
        &Event {
            kind: EventKind::Invoke,
            id: "refresh".to_string(),
            value: None,
        },
    );

    assert!(delivered);
    let logs = engine.take_logs();
    assert!(
        logs.iter().any(|line| line == "test.fixture: event invoke:refresh"),
        "{logs:?}"
    );
}

#[test]
fn an_event_for_a_closed_panel_is_not_delivered() {
    let (_temp, dir) = extension("// no handlers", &[]);
    let (mut engine, _logs) = load(&dir);
    let mut host = Recorder::default();

    assert!(!engine.panel_event(
        &mut host,
        "test.fixture:panel1",
        &Event {
            kind: EventKind::Invoke,
            id: "refresh".to_string(),
            value: None,
        },
    ));
}
