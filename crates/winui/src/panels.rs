//! The extension panels: a card over the pane, built from `extensions::ui`.
//!
//! The view is rebuilt every frame from the `Panel`s the shell holds, so a
//! `render` that changes a value updates the existing controls instead of
//! replacing them. Each interaction sends a [`Message::PanelEvent`] to the same
//! update loop the palette uses, and a button that names an extension command
//! sends [`Message::PanelCommand`].
//!
//! An `image` node is drawn from the asset bytes the engine hands over with the
//! tree; validation refuses a name the manifest does not declare (ADR 090).

use std::rc::Rc;
use std::sync::Arc;

use extensions::ui;
use windows_reactor::*;

use crate::app::Message;

/// Builds a panel's card, anchored where the panel asked.
pub(super) fn card(panel_id: &str, panel: &ui::Panel, assets: &ui::Assets, sender: &LocalSender<Message>) -> View {
    let extension = panel_id
        .split_once(":panel")
        .map_or(panel_id, |(extension, _)| extension);

    let (horizontal, vertical, margin) = match panel.anchor {
        ui::Anchor::TopLeft => (
            HorizontalAlignment::Left,
            VerticalAlignment::Top,
            Thickness::new(16.0, 48.0, 0.0, 0.0),
        ),
        ui::Anchor::TopRight => (
            HorizontalAlignment::Right,
            VerticalAlignment::Top,
            Thickness::new(0.0, 48.0, 16.0, 0.0),
        ),
        ui::Anchor::BottomLeft => (
            HorizontalAlignment::Left,
            VerticalAlignment::Bottom,
            Thickness::new(16.0, 0.0, 0.0, 16.0),
        ),
        ui::Anchor::BottomRight => (
            HorizontalAlignment::Right,
            VerticalAlignment::Bottom,
            Thickness::new(0.0, 0.0, 16.0, 16.0),
        ),
        ui::Anchor::Center => (
            HorizontalAlignment::Center,
            VerticalAlignment::Center,
            Thickness::new(0.0, 0.0, 0.0, 0.0),
        ),
    };

    let focus_in = sender.clone();
    let focus_out = sender.clone();
    owns_pointer(
        Border::new()
            .background(Color::rgb(38, 38, 42))
            .border_brush(Color::rgb(78, 78, 86))
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CornerRadius::uniform(8.0))
            .width(panel.width.unwrap_or(360) as f64)
            .padding(Thickness::uniform(12.0))
            .horizontal_alignment(horizontal)
            .vertical_alignment(vertical)
            .margin(margin)
            .content(body(panel, panel_id, extension, assets, sender))
            // `GotFocus`/`LostFocus` bubble, so one pair on the card tracks a
            // descendant control: the pane's preview handler needs to know when a
            // field owns the keyboard instead of the terminal.
            .on_got_focus(move |_| {
                let _ = focus_in.send(Message::PanelFocus(true));
            })
            .on_lost_focus(move |_| {
                let _ = focus_out.send(Message::PanelFocus(false));
            }),
        panel_id,
        sender,
    )
    .into()
}

/// Builds a side panel, a column beside the panes rather than a card over them.
///
/// The caller gives it a grid column; the shell's pane shrinks by this width, so
/// the grid re-fits through the swap chain's own metrics.
pub(super) fn side(panel_id: &str, panel: &ui::Panel, assets: &ui::Assets, sender: &LocalSender<Message>) -> Border {
    let extension = panel_id
        .split_once(":panel")
        .map_or(panel_id, |(extension, _)| extension);
    owns_pointer(
        Border::new()
            .background(Color::rgb(30, 30, 33))
            .width(f64::from(panel.width.unwrap_or(ui::SIDE_WIDTH)))
            .padding(Thickness::uniform(12.0))
            .content(body(panel, panel_id, extension, assets, sender)),
        panel_id,
        sender,
    )
}

/// Makes `border` own pointer events over an extension panel.
///
/// The panel's handler runs before the pane's (the event bubbles up the same
/// tree), so reporting the event's window position lets the pane recognise the
/// same press, move or release and leave it alone. The exit ends the wheel's
/// claim on the panel's dock.
pub(super) fn owns_pointer(border: Border, id: &str, sender: &LocalSender<Message>) -> Border {
    let enter = sender.clone();
    let moved = sender.clone();
    let pressed = sender.clone();
    let released = sender.clone();
    let leave = sender.clone();
    let id_enter = id.to_string();
    let id_moved = id.to_string();
    let id_pressed = id.to_string();
    let id_released = id.to_string();
    let id_leave = id.to_string();

    border
        .on_pointer_entered(move |info: PointerEventInfo| {
            let _ = enter.send(pointer_message(&id_enter, &info));
        })
        .on_pointer_moved(move |info: PointerEventInfo| {
            let _ = moved.send(pointer_message(&id_moved, &info));
        })
        .on_pointer_pressed(move |info: PointerEventInfo| {
            let _ = pressed.send(pointer_message(&id_pressed, &info));
        })
        .on_pointer_released(move |info: PointerEventInfo| {
            let _ = released.send(pointer_message(&id_released, &info));
        })
        .on_pointer_exited(move |_| {
            let _ = leave.send(Message::PanelLeave(id_leave.clone()));
        })
}

/// The message that marks a pointer event as a panel's, by window position.
fn pointer_message(id: &str, info: &PointerEventInfo) -> Message {
    Message::PanelPointer {
        id: id.to_string(),
        x: info.window_x,
        y: info.window_y,
    }
}

/// The title and the tree, shared by both slots.
fn body(
    panel: &ui::Panel,
    panel_id: &str,
    extension: &str,
    assets: &ui::Assets,
    sender: &LocalSender<Message>,
) -> View {
    let mut children: Vec<View> = Vec::new();
    if let Some(title) = &panel.title {
        children.push(
            TextBlock::new()
                .text(title.as_str())
                .font_size(15.0)
                .font_weight(FontWeight::BOLD)
                .into(),
        );
    }
    children.push(widget(&panel.root, panel_id, extension, assets, sender));
    StackPanel::new().spacing(8.0).children(children).into()
}

fn widget(
    node: &ui::Node,
    panel_id: &str,
    extension: &str,
    assets: &ui::Assets,
    sender: &LocalSender<Message>,
) -> View {
    match node {
        ui::Node::Stack(stack) => {
            let orientation = match stack.direction {
                ui::Direction::Column => Orientation::Vertical,
                ui::Direction::Row => Orientation::Horizontal,
            };
            let children: Vec<View> = stack
                .children
                .iter()
                .map(|child| {
                    aligned(
                        widget(child, panel_id, extension, assets, sender),
                        stack.direction,
                        stack.align,
                    )
                })
                .collect();
            let panel = StackPanel::new()
                .orientation(orientation)
                .spacing(f64::from(stack.gap))
                .children(children);
            if stack.padding > 0 {
                Border::new()
                    .padding(Thickness::uniform(f64::from(stack.padding)))
                    .content(panel)
                    .into()
            } else {
                panel.into()
            }
        }
        ui::Node::Label(label) => {
            let mut block = TextBlock::new()
                .text(label.text.as_str())
                .font_size(13.0)
                .text_wrapping(TextWrapping::Wrap)
                .is_text_selection_enabled(label.selectable);
            if let Some(color) = tone(label.tone) {
                block = block.foreground(color);
            }
            if label.weight == ui::Weight::Strong {
                block = block.font_weight(FontWeight::BOLD);
            }
            block.into()
        }
        ui::Node::Button(button) => {
            let action = Button::new().content(button.label.as_str());
            if let Some(command) = &button.command {
                let key = format!("{extension}:{command}");
                let sender = sender.clone();
                action
                    .on_click(move || {
                        let _ = sender.send(Message::PanelCommand(key.clone()));
                    })
                    .into()
            } else if let Some(id) = &button.id {
                let panel = panel_id.to_string();
                let id = id.clone();
                let sender = sender.clone();
                action
                    .on_click(move || {
                        let _ = sender.send(Message::PanelEvent(
                            panel.clone(),
                            ui::Event {
                                kind: ui::EventKind::Invoke,
                                id: id.clone(),
                                value: None,
                            },
                        ));
                    })
                    .into()
            } else {
                action.into()
            }
        }
        ui::Node::Toggle(toggle) => {
            let panel = panel_id.to_string();
            let id = toggle.id.clone();
            let sender = sender.clone();
            ToggleSwitch::new()
                .header(toggle.label.as_str())
                .is_on(toggle.value)
                .on_toggled(move |on: bool| {
                    let _ = sender.send(Message::PanelEvent(
                        panel.clone(),
                        ui::Event {
                            kind: ui::EventKind::Change,
                            id: id.clone(),
                            value: Some(on.to_string()),
                        },
                    ));
                })
                .into()
        }
        ui::Node::Input(input) => {
            let mut field = TextBox::new().text(input.value.as_str());
            if let Some(placeholder) = &input.placeholder {
                field = field.placeholder_text(placeholder);
            }
            let panel = panel_id.to_string();
            let id = input.id.clone();
            let sender = sender.clone();
            field
                .on_text_changed(move |text: Rc<str>| {
                    let _ = sender.send(Message::PanelEvent(
                        panel.clone(),
                        ui::Event {
                            kind: ui::EventKind::Change,
                            id: id.clone(),
                            value: Some(text.to_string()),
                        },
                    ));
                })
                .into()
        }
        ui::Node::Select(select) => {
            let labels: Vec<String> = select.options.iter().map(|option| option.label.clone()).collect();
            let values: Vec<String> = select.options.iter().map(|option| option.value.clone()).collect();
            let selected = select
                .value
                .as_ref()
                .and_then(|value| select.options.iter().position(|option| &option.value == value));
            let panel = panel_id.to_string();
            let id = select.id.clone();
            let sender = sender.clone();
            ComboBox::new()
                .items_source(labels)
                .selected_index(selected)
                .on_selection_changed(move |index: Option<usize>| {
                    let Some(value) = index.and_then(|index| values.get(index)) else {
                        return;
                    };
                    let _ = sender.send(Message::PanelEvent(
                        panel.clone(),
                        ui::Event {
                            kind: ui::EventKind::Change,
                            id: id.clone(),
                            value: Some(value.clone()),
                        },
                    ));
                })
                .into()
        }
        ui::Node::List(list) => {
            let mut rows: Vec<View> = Vec::with_capacity(list.items.len());
            for (index, item) in list.items.iter().enumerate() {
                let panel = panel_id.to_string();
                let id = list.id.clone();
                let value = item.id.clone();
                let sender = sender.clone();
                let mut row = Button::new().content(item.label.as_str());
                if list.selected == Some(index) {
                    row = row.background(Color::rgb(52, 70, 92));
                }
                rows.push(
                    row.on_click(move || {
                        let _ = sender.send(Message::PanelEvent(
                            panel.clone(),
                            ui::Event {
                                kind: ui::EventKind::Select,
                                id: id.clone(),
                                value: Some(value.clone()),
                            },
                        ));
                    })
                    .into(),
                );
            }
            StackPanel::new()
                .orientation(Orientation::Vertical)
                .spacing(2.0)
                .children(rows)
                .into()
        }
        ui::Node::Divider(_) => Rectangle::new().fill(Color::rgb(78, 78, 86)).height(1.0).into(),
        // A `StackPanel` cannot hand a child the leftover space, so a spacer is
        // a fixed gap on this shell.
        ui::Node::Spacer(_) => Border::new().height(8.0).into(),
        ui::Node::Image(image) => match assets.get(&image.asset) {
            Some(bytes) => {
                let mut view = Image::new().source_data(EncodedImage::new(Arc::clone(bytes)));
                if let Some(width) = image.width {
                    view = view.width(f64::from(width));
                }
                if let Some(height) = image.height {
                    view = view.height(f64::from(height));
                }
                view.into()
            }
            // Validation refuses an undeclared asset, so this is only a defensive
            // fallback for a shell whose handover forgot the bytes.
            None => TextBlock::new()
                .text(format!("image: {}", image.asset))
                .font_size(12.0)
                .foreground(Color::rgb(160, 160, 166))
                .into(),
        },
        ui::Node::Link(link) => {
            let Ok(button) = HyperlinkButton::new().navigate_uri(link.href.as_str()) else {
                return TextBlock::new().text(link.label.as_str()).into();
            };
            button.content(link.label.as_str()).into()
        }
    }
}

/// Aligns a child across a stack's axis: a column aligns horizontally, a row
/// vertically.
fn aligned(view: View, direction: ui::Direction, align: ui::Align) -> View {
    if align == ui::Align::Start {
        return view;
    }
    let border = Border::new().content(view);
    match direction {
        ui::Direction::Column => border
            .horizontal_alignment(match align {
                ui::Align::Center => HorizontalAlignment::Center,
                ui::Align::End => HorizontalAlignment::Right,
                _ => HorizontalAlignment::Left,
            })
            .into(),
        ui::Direction::Row => border
            .vertical_alignment(match align {
                ui::Align::Center => VerticalAlignment::Center,
                ui::Align::End => VerticalAlignment::Bottom,
                _ => VerticalAlignment::Top,
            })
            .into(),
    }
}

fn tone(tone: ui::Tone) -> Option<Color> {
    match tone {
        ui::Tone::Normal => None,
        ui::Tone::Muted => Some(Color::rgb(160, 160, 166)),
        ui::Tone::Accent => Some(Color::rgb(96, 170, 255)),
        ui::Tone::Danger => Some(Color::rgb(220, 80, 80)),
    }
}
