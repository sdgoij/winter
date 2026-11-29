// The live check for the declarative UI (ADR 090): a card with one of each node,
// driven from the command palette.
//
//   WINTER_EXT=1 WINTER_EXTENSIONS=extensions cargo run -p app
//
// then run "Panel demo: toggle the card". macOS draws the card too, and the
// live check opens it with `WINTER_OPEN_PANEL=1` (ADR 090).
//
// Nothing here changes the terminal except `winter.tabs.select`, which the list
// asks for explicitly; the card is an observation with controls.

let panel = null;

// The note and the toggle survive a restart; the count is the panel's own.
const savedNote = winter.storage.get("note");
const savedButtons = winter.storage.get("buttons");
const state = {
  count: 0,
  note: savedNote === null ? "" : savedNote,
  buttons: savedButtons === "true",
  tone: "accent",
  picked: -1,
};

function tree() {
  const tabs = winter.tabs.list().map((tab) => ({ id: String(tab.index), label: tab.title }));
  const children = [
    { type: "label", text: `Clicks: ${state.count}`, tone: state.tone, weight: "strong" },
    { type: "image", asset: "icon", width: 64, height: 32 },
    { type: "label", text: state.note === "" ? "Type a note below." : state.note, tone: "muted" },
    { type: "divider" },
    { type: "toggle", id: "buttons", label: "Show the buttons", value: state.buttons },
    { type: "input", id: "note", value: state.note, placeholder: "A note, committed on Enter" },
    {
      type: "select",
      id: "tone",
      value: state.tone,
      options: [
        { value: "normal", label: "Normal heading" },
        { value: "accent", label: "Accent heading" },
        { value: "danger", label: "Danger heading" },
      ],
    },
  ];

  const list = { type: "list", id: "tabs", items: tabs };
  if (state.picked >= 0) {
    list.selected = state.picked;
  }
  children.push(list);
  children.push({ type: "link", label: "Winter on GitHub", href: "https://github.com/sdgoij/winter" });

  if (state.buttons) {
    children.push({
      type: "stack",
      direction: "row",
      gap: 6,
      children: [
        { type: "button", id: "count", label: "Count" },
        { type: "button", id: "close", label: "Close" },
      ],
    });
  }

  return { type: "stack", direction: "column", gap: 8, padding: 4, children };
}

function draw() {
  if (panel !== null) {
    panel.render(tree());
  }
}

function closePanel() {
  if (panel !== null) {
    panel.close();
    panel = null;
  }
}

function onEvent(event) {
  if (event.kind === "invoke") {
    if (event.id === "count") {
      state.count = state.count + 1;
      draw();
    } else if (event.id === "close") {
      closePanel();
    }
    return;
  }

  if (event.kind === "change") {
    if (event.id === "buttons") {
      state.buttons = event.value === "true";
      winter.storage.set("buttons", event.value);
      draw();
    } else if (event.id === "note") {
      state.note = event.value;
      winter.storage.set("note", event.value);
      draw();
    } else if (event.id === "tone") {
      state.tone = event.value;
      draw();
    }
    return;
  }

  if (event.kind === "select" && event.id === "tabs") {
    const tabs = winter.tabs.list();
    for (let i = 0; i < tabs.length; i++) {
      if (String(tabs[i].index) === event.value) {
        state.picked = i;
        winter.tabs.select(i);
      }
    }
    draw();
  }
}

winter.commands.add("panel-demo", "Panel demo: toggle the card", () => {
  if (panel !== null) {
    closePanel();
    winter.app.log("panel demo: closed");
    return;
  }
  panel = winter.ui.panel({ title: "Panel demo", width: 340, anchor: "topRight", onEvent: onEvent });
  draw();
  winter.app.log("panel demo: opened; click Count, toggle the buttons, or pick a tab");
});

// A second card, docked beside the panes instead of floating over them. The
// pane shrinks by its width, so the shell re-fits the grid. It docks on the
// right, the edge the tab strip and the first cell still share.
let side = null;

winter.commands.add("side-demo", "Panel demo: toggle the side dock", () => {
  if (side !== null) {
    side.close();
    side = null;
    winter.app.log("panel demo: side dock closed");
    return;
  }
  const pane = winter.panes.focused();
  side = winter.ui.panel({
    slot: "side",
    edge: "right",
    width: 240,
    title: "Side dock",
    onEvent: (event) => {
      if (event.kind === "invoke" && event.id === "close") {
        side.close();
        side = null;
      }
    },
  });
  side.render({
    type: "stack",
    direction: "column",
    gap: 8,
    children: [
      { type: "label", text: pane === null ? "No focused pane." : pane.title, tone: "muted" },
      { type: "label", text: pane === null ? "" : `${pane.columns} x ${pane.rows} cells` },
      { type: "divider" },
      { type: "button", id: "close", label: "Close the dock" },
    ],
  });
  winter.app.log("panel demo: side dock opened");
});
