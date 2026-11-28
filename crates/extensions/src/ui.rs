//! The declarative UI an extension describes, and the rules a tree must keep.
//!
//! This module is data and validation only: it names no toolkit and links no
//! engine, so a shell can render its tree with its own widgets and the loader can
//! test the rules without one (ADR 090). A node is a plain JSON object with a
//! `type`, an optional `id`, and the fields its kind has; an unknown type or an
//! unknown field is refused rather than ignored, so a typo is reported instead of
//! silently drawing nothing.
//!
//! The caps are the contract, not a suggestion: a tree deeper than
//! [`DEPTH_MAX`], larger than [`NODES_MAX`], or carrying a string over
//! [`STRING_MAX`] is refused as a whole, because a shell that starts drawing half
//! a panel cannot undo it. Layout is in DIPs; styling is a token, never a colour,
//! so every shell paints its own theme.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// How deep a tree may nest, counting the root as one.
pub const DEPTH_MAX: usize = 16;
/// How many nodes one panel may hold.
pub const NODES_MAX: usize = 1000;
/// The longest string, in bytes, a node or the title may carry.
pub const STRING_MAX: usize = 4096;
/// The longest identifier, in bytes, a node may carry.
pub const ID_MAX: usize = 64;
/// How many entries a `select` or `list` may show.
pub const ITEMS_MAX: usize = 200;
/// The largest gap or padding a stack may ask for, in DIPs.
pub const SPACE_MAX: u32 = 64;

/// The bytes of the assets a panel names, by the opaque name its manifest
/// declares.
///
/// The engine copies them out of the extension's realm once, when it hands the
/// tree over, so a shell can draw an `image` without a second lookup and without
/// reaching back into the extension (ADR 090).
#[derive(Debug, Clone, Default)]
pub struct Assets {
    items: HashMap<String, Arc<[u8]>>,
}

impl Assets {
    /// A set with no assets.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `bytes` under `name`.
    pub fn insert(&mut self, name: String, bytes: Arc<[u8]>) {
        self.items.insert(name, bytes);
    }

    /// The bytes `name` holds, if the manifest declared it.
    pub fn get(&self, name: &str) -> Option<&Arc<[u8]>> {
        self.items.get(name)
    }

    /// Whether the manifest declared `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.items.contains_key(name)
    }
}
/// The narrowest and widest panel, in DIPs.
pub const WIDTH_MIN: u32 = 80;
/// The widest panel, in DIPs.
pub const WIDTH_MAX: u32 = 1200;
/// The narrowest and widest a side panel may be, in DIPs.
pub const SIDE_MIN: u32 = 160;
/// The widest a side panel may be, in DIPs.
pub const SIDE_MAX: u32 = 800;
/// The width a side panel takes when it names none, in DIPs.
pub const SIDE_WIDTH: u32 = 280;
/// How many panels one extension may have open at once.
pub const PANELS_MAX: usize = 4;

/// Where a shell shows a panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Slot {
    /// A card over the panes, like the command palette.
    #[default]
    Overlay,
    /// A docked column beside the panes, which takes its width from the grid.
    Side,
}

/// Which edge a side panel docks against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Edge {
    /// The left edge.
    Left,
    /// The right edge.
    #[default]
    Right,
}

/// Where an overlay sits in the pane area.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Anchor {
    /// Top left.
    TopLeft,
    /// Top right.
    #[default]
    TopRight,
    /// Bottom left.
    BottomLeft,
    /// Bottom right.
    BottomRight,
    /// Centred.
    Center,
}

/// How a stack lays its children out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    /// One above another.
    #[default]
    Column,
    /// One beside another.
    Row,
}

/// How a row lays its children out across the axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    /// Against the start of the axis.
    #[default]
    Start,
    /// Centred.
    Center,
    /// Against the end of the axis.
    End,
}

/// Which theme token a label or button is painted with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    /// The pane's ordinary foreground.
    #[default]
    Normal,
    /// The secondary foreground.
    Muted,
    /// The accent colour.
    Accent,
    /// The error colour.
    Danger,
}

/// How a label's text is weighted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Weight {
    /// The regular face.
    #[default]
    Normal,
    /// The strong face.
    Strong,
}

/// One panel, as an extension described it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    /// Where the shell shows it.
    #[serde(default)]
    pub slot: Slot,
    /// Where the overlay sits.
    #[serde(default)]
    pub anchor: Anchor,
    /// Which edge a side slot docks against; ignored for an overlay.
    #[serde(default)]
    pub edge: Edge,
    /// A heading the shell may draw above the tree.
    #[serde(default)]
    pub title: Option<String>,
    /// The card's width in DIPs, or the shell's choice when absent.
    #[serde(default)]
    pub width: Option<u32>,
    /// The tree itself.
    pub root: Node,
}

/// One node in a panel's tree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Node {
    /// A row or a column of children.
    Stack(Stack),
    /// Read-only text.
    Label(Label),
    /// A button; either raises an event for its `id` or runs a `command`.
    Button(Button),
    /// A checkbox.
    Toggle(Toggle),
    /// A single-line text field.
    Input(Input),
    /// A drop-down list.
    Select(Select),
    /// A vertical list of items.
    List(List),
    /// A horizontal hairline.
    Divider(Divider),
    /// Empty space that grows on the main axis.
    Spacer(Spacer),
    /// A declared asset painted as an image.
    Image(Image),
    /// Text that opens a URL.
    Link(Link),
}

impl Node {
    /// The node's identifier, if it has one.
    pub fn id(&self) -> Option<&str> {
        match self {
            Node::Stack(node) => node.id.as_deref(),
            Node::Label(node) => node.id.as_deref(),
            Node::Button(node) => node.id.as_deref(),
            Node::Toggle(node) => Some(&node.id),
            Node::Input(node) => Some(&node.id),
            Node::Select(node) => Some(&node.id),
            Node::List(node) => Some(&node.id),
            Node::Divider(node) => node.id.as_deref(),
            Node::Spacer(node) => node.id.as_deref(),
            Node::Image(node) => node.id.as_deref(),
            Node::Link(node) => node.id.as_deref(),
        }
    }
}

/// A row or a column of children.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stack {
    /// An identifier, if the panel addresses the container.
    #[serde(default)]
    pub id: Option<String>,
    /// The main axis.
    #[serde(default)]
    pub direction: Direction,
    /// Space between children, in DIPs.
    #[serde(default)]
    pub gap: u32,
    /// Space inside the stack, in DIPs.
    #[serde(default)]
    pub padding: u32,
    /// Where the children sit across the axis.
    #[serde(default)]
    pub align: Align,
    /// Whether the stack takes the free space of its parent.
    #[serde(default)]
    pub grow: bool,
    /// The children.
    #[serde(default)]
    pub children: Vec<Node>,
}

/// Read-only text.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Label {
    /// An identifier, if the panel addresses it.
    #[serde(default)]
    pub id: Option<String>,
    /// The text.
    pub text: String,
    /// The theme token.
    #[serde(default)]
    pub tone: Tone,
    /// The weight.
    #[serde(default)]
    pub weight: Weight,
    /// Whether the text may be selected.
    #[serde(default)]
    pub selectable: bool,
}

/// A button.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Button {
    /// The identifier an `invoke` event names. Required unless `command` is set.
    #[serde(default)]
    pub id: Option<String>,
    /// The button's text.
    pub label: String,
    /// An extension command to run instead of raising an event.
    #[serde(default)]
    pub command: Option<String>,
    /// The theme token.
    #[serde(default)]
    pub tone: Tone,
}

/// A checkbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Toggle {
    /// The identifier a `change` event names.
    pub id: String,
    /// The label beside the box.
    pub label: String,
    /// Whether it starts checked.
    #[serde(default)]
    pub value: bool,
}

/// A single-line text field.
///
/// A shell reports a `change` when the field is committed (at latest on Enter),
/// not on every keystroke, because a tree rebuild while the user is still typing
/// would move the caret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    /// The identifier a `change` event names.
    pub id: String,
    /// The current text.
    #[serde(default)]
    pub value: String,
    /// The placeholder shown while empty.
    #[serde(default)]
    pub placeholder: Option<String>,
}

/// One choice in a `select`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Choice {
    /// The value a `change` event reports.
    pub value: String,
    /// The text the field shows.
    pub label: String,
}

/// A drop-down list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Select {
    /// The identifier a `change` event names.
    pub id: String,
    /// The value currently picked.
    #[serde(default)]
    pub value: Option<String>,
    /// The choices.
    #[serde(default)]
    pub options: Vec<Choice>,
}

/// One row of a `list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Item {
    /// The value a `select` event reports.
    pub id: String,
    /// The text the row shows.
    pub label: String,
}

/// A vertical list of items.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct List {
    /// The identifier a `select` event names.
    pub id: String,
    /// The row picked, by index.
    #[serde(default)]
    pub selected: Option<usize>,
    /// The rows.
    #[serde(default)]
    pub items: Vec<Item>,
}

/// A horizontal hairline.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Divider {
    /// An identifier, if the panel addresses it.
    #[serde(default)]
    pub id: Option<String>,
}

/// Empty space that grows on the main axis.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Spacer {
    /// An identifier, if the panel addresses it.
    #[serde(default)]
    pub id: Option<String>,
}

/// A declared asset painted as an image.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Image {
    /// An identifier, if the panel addresses it.
    #[serde(default)]
    pub id: Option<String>,
    /// The opaque name of an asset the manifest declares.
    pub asset: String,
    /// The painted width in DIPs.
    #[serde(default)]
    pub width: Option<u32>,
    /// The painted height in DIPs.
    #[serde(default)]
    pub height: Option<u32>,
}

/// Text that opens a URL.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Link {
    /// An identifier, if the panel addresses it.
    #[serde(default)]
    pub id: Option<String>,
    /// The text the user reads.
    pub label: String,
    /// The URL the shell opens.
    pub href: String,
}

/// What a panel asked its handler to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Event {
    /// The kind of interaction.
    pub kind: EventKind,
    /// The node's identifier.
    pub id: String,
    /// A changed value, a picked item or nothing for an invoke.
    #[serde(default)]
    pub value: Option<String>,
}

/// The interactions a panel reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EventKind {
    /// A button was pressed.
    Invoke,
    /// A field or toggle changed.
    Change,
    /// A row in a list was picked.
    Select,
}

/// Why a panel was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    /// A sentence fit for the extension's log.
    pub message: String,
}

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl Panel {
    /// Checks the panel against the contract: the caps, the identifiers, the
    /// interactive nodes' requirements, and the assets the manifest declares.
    pub fn validate(&self, assets: &Assets) -> Result<(), Error> {
        if let Some(title) = &self.title {
            check_string("the title", title)?;
        }
        if let Some(width) = self.width {
            let (min, max) = match self.slot {
                Slot::Overlay => (WIDTH_MIN, WIDTH_MAX),
                Slot::Side => (SIDE_MIN, SIDE_MAX),
            };
            if !(min..=max).contains(&width) {
                return Err(Error::new(format!("the width {width} is outside {min}..={max} DIPs")));
            }
        }
        let mut nodes = 0;
        walk(&self.root, 1, &mut nodes, assets)
    }
}

/// Walks one node, counting and checking as it goes.
fn walk(node: &Node, depth: usize, nodes: &mut usize, assets: &Assets) -> Result<(), Error> {
    if depth > DEPTH_MAX {
        return Err(Error::new(format!("the tree nests deeper than {DEPTH_MAX} levels")));
    }
    *nodes += 1;
    if *nodes > NODES_MAX {
        return Err(Error::new(format!("the tree holds more than {NODES_MAX} nodes")));
    }
    if let Some(id) = node.id() {
        check_id(id)?;
    }

    match node {
        Node::Stack(stack) => {
            if stack.gap > SPACE_MAX || stack.padding > SPACE_MAX {
                return Err(Error::new(format!(
                    "a stack's gap and padding must be at most {SPACE_MAX} DIPs"
                )));
            }
            for child in &stack.children {
                walk(child, depth + 1, nodes, assets)?;
            }
        }
        Node::Label(label) => check_string("the label", &label.text)?,
        Node::Button(button) => {
            check_string("the label", &button.label)?;
            match (&button.id, &button.command) {
                (None, None) => {
                    return Err(Error::new("a button needs an `id` for its event or a `command` to run"));
                }
                (Some(id), _) => check_id(id)?,
                (None, Some(command)) => check_string("the command", command)?,
            }
        }
        Node::Toggle(toggle) => check_string("the label", &toggle.label)?,
        Node::Input(input) => {
            check_string("the value", &input.value)?;
            if let Some(placeholder) = &input.placeholder {
                check_string("the placeholder", placeholder)?;
            }
        }
        Node::Select(select) => {
            if select.options.len() > ITEMS_MAX {
                return Err(Error::new(format!("the select offers more than {ITEMS_MAX} choices")));
            }
            for option in &select.options {
                check_string("a choice's value", &option.value)?;
                check_string("a choice's label", &option.label)?;
            }
            if let Some(value) = &select.value {
                check_string("the value", value)?;
            }
        }
        Node::List(list) => {
            if list.items.len() > ITEMS_MAX {
                return Err(Error::new(format!("the list holds more than {ITEMS_MAX} items")));
            }
            for item in &list.items {
                check_id(&item.id)?;
                check_string("an item's label", &item.label)?;
            }
            if let Some(selected) = list.selected
                && selected >= list.items.len()
            {
                return Err(Error::new(format!(
                    "the list picks row {selected}, and it holds {}",
                    list.items.len()
                )));
            }
        }
        Node::Divider(_) | Node::Spacer(_) => {}
        Node::Image(image) => {
            if !assets.contains(&image.asset) {
                return Err(Error::new(format!(
                    "the image `{}` is not an asset the manifest declares",
                    image.asset
                )));
            }
            if let Some(width) = image.width
                && width == 0
            {
                return Err(Error::new("an image's width must be positive"));
            }
            if let Some(height) = image.height
                && height == 0
            {
                return Err(Error::new("an image's height must be positive"));
            }
        }
        Node::Link(link) => {
            check_string("the label", &link.label)?;
            check_string("the href", &link.href)?;
            if link.href.is_empty() {
                return Err(Error::new("a link needs a non-empty `href`"));
            }
        }
    }
    Ok(())
}

fn check_id(id: &str) -> Result<(), Error> {
    if id.is_empty() || id.len() > ID_MAX {
        return Err(Error::new(format!(
            "an identifier must be 1..={ID_MAX} bytes, not {}",
            id.len()
        )));
    }
    Ok(())
}

fn check_string(what: &str, text: &str) -> Result<(), Error> {
    if text.len() > STRING_MAX {
        return Err(Error::new(format!(
            "{what} is {} bytes, over the {STRING_MAX}-byte cap",
            text.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assets() -> Assets {
        let mut assets = Assets::new();
        assets.insert("icon".to_string(), Arc::from(&b"png"[..]));
        assets
    }

    fn panel(root: Node) -> Panel {
        Panel {
            slot: Slot::Overlay,
            anchor: Anchor::TopRight,
            edge: Edge::Right,
            title: None,
            width: None,
            root,
        }
    }

    fn stack(children: Vec<Node>) -> Node {
        Node::Stack(Stack {
            id: None,
            direction: Direction::Column,
            gap: 0,
            padding: 0,
            align: Align::Start,
            grow: false,
            children,
        })
    }

    fn label(text: &str) -> Node {
        Node::Label(Label {
            id: None,
            text: text.to_string(),
            tone: Tone::Normal,
            weight: Weight::Normal,
            selectable: false,
        })
    }

    fn button(id: Option<&str>, command: Option<&str>) -> Node {
        Node::Button(Button {
            id: id.map(str::to_string),
            label: "Go".to_string(),
            command: command.map(str::to_string),
            tone: Tone::Normal,
        })
    }

    fn image(asset: &str) -> Node {
        Node::Image(Image {
            id: None,
            asset: asset.to_string(),
            width: None,
            height: None,
        })
    }

    #[test]
    fn a_plain_tree_parses_and_validates() {
        let parsed: Panel = serde_json::from_str(
            r#"{
                "slot": "overlay",
                "anchor": "topRight",
                "width": 320,
                "root": {
                    "type": "stack",
                    "direction": "column",
                    "gap": 6,
                    "padding": 12,
                    "children": [
                        {"type": "label", "text": "Git"},
                        {"type": "button", "id": "refresh", "label": "Refresh"},
                        {"type": "divider"}
                    ]
                }
            }"#,
        )
        .expect("the panel parses");
        parsed.validate(&assets()).expect("the panel is valid");
        assert_eq!(parsed.width, Some(320));
        assert_eq!(parsed.anchor, Anchor::TopRight);
    }

    #[test]
    fn an_unknown_node_or_field_is_refused() {
        assert!(
            serde_json::from_str::<Panel>(r#"{"root":{"type":"hover","text":"x"}}"#).is_err(),
            "an unknown node type must be refused"
        );
        assert!(
            serde_json::from_str::<Panel>(r#"{"root":{"type":"label","text":"x","size":2}}"#).is_err(),
            "an unknown field must be refused"
        );
    }

    #[test]
    fn the_caps_refuse_the_whole_tree() {
        let deep = (0..DEPTH_MAX).fold(label("x"), |child, _| stack(vec![child]));
        assert!(
            panel(deep).validate(&assets()).is_err(),
            "a tree at the depth cap must be refused"
        );

        let wide = stack((0..NODES_MAX).map(|_| label("x")).collect());
        assert!(
            panel(wide).validate(&assets()).is_err(),
            "a tree at the node cap must be refused"
        );

        let long = panel(stack(vec![label(&"x".repeat(STRING_MAX + 1))]));
        assert!(long.validate(&assets()).is_err());
    }

    #[test]
    fn an_interactive_node_needs_a_way_to_answer() {
        assert!(panel(stack(vec![button(None, None)])).validate(&assets()).is_err());
        panel(stack(vec![button(Some("go"), None)]))
            .validate(&assets())
            .expect("an id is enough");
        panel(stack(vec![button(None, Some("go"))]))
            .validate(&assets())
            .expect("a command is enough");
    }

    #[test]
    fn a_list_pick_must_point_at_a_row() {
        let list = |selected| {
            Node::List(List {
                id: "rows".to_string(),
                selected,
                items: vec![Item {
                    id: "one".to_string(),
                    label: "One".to_string(),
                }],
            })
        };
        panel(stack(vec![list(Some(0))]))
            .validate(&assets())
            .expect("row 0 exists");
        assert!(panel(stack(vec![list(Some(1))])).validate(&assets()).is_err());
    }

    #[test]
    fn an_image_must_name_a_declared_asset() {
        panel(stack(vec![image("icon")])).validate(&assets()).expect("declared");
        assert!(panel(stack(vec![image("missing")])).validate(&assets()).is_err());
    }

    #[test]
    fn a_side_panel_has_its_own_width_range_and_edge() {
        let mut side = panel(label("x"));
        side.slot = Slot::Side;

        side.width = Some(SIDE_MIN - 1);
        assert!(side.validate(&assets()).is_err());
        side.width = Some(SIDE_MIN);
        side.validate(&assets()).expect("the narrowest side panel");
        side.width = Some(SIDE_MAX + 1);
        assert!(side.validate(&assets()).is_err());

        let parsed: Panel = serde_json::from_str(r#"{"slot":"side","edge":"left","root":{"type":"label","text":"x"}}"#)
            .expect("a side panel parses");
        assert_eq!(parsed.slot, Slot::Side);
        assert_eq!(parsed.edge, Edge::Left);
    }

    #[test]
    fn a_width_outside_the_range_is_refused() {
        let mut panel = panel(label("x"));
        panel.width = Some(WIDTH_MIN - 1);
        assert!(panel.validate(&assets()).is_err());
        panel.width = Some(WIDTH_MAX + 1);
        assert!(panel.validate(&assets()).is_err());
        panel.width = Some(WIDTH_MIN);
        panel.validate(&assets()).expect("the narrowest is allowed");
    }

    #[test]
    fn an_event_round_trips() {
        let event = Event {
            kind: EventKind::Select,
            id: "rows".to_string(),
            value: Some("two".to_string()),
        };
        let text = serde_json::to_string(&event).expect("serialise");
        assert_eq!(text, r#"{"kind":"select","id":"rows","value":"two"}"#);
        assert_eq!(serde_json::from_str::<Event>(&text).expect("parse"), event);
    }
}
