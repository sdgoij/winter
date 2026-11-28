//! The extension panels: a card over the panes, built from `extensions::ui`.
//!
//! The tree is the extension's; this module turns it into GTK widgets and sends
//! each interaction back through the shell, which delivers it to the extension
//! that owns the panel. The card reuses the palette's look
//! (`.winter-palette`), so a panel sits on the same surface as the command
//! palette without a second stylesheet.
//!
//! An `image` node is drawn from the asset bytes the engine hands over with the
//! tree; validation refuses a name the manifest does not declare (ADR 090).

use std::cell::RefCell;
use std::rc::Weak;
use std::sync::Arc;

use gtk::prelude::*;
use gtk4 as gtk;

use extensions::ui;

use super::Shell;

/// Builds a panel's card, anchored where the panel asked and hidden nowhere:
/// the caller adds it to the overlay.
pub(crate) fn card(panel_id: &str, panel: &ui::Panel, assets: &ui::Assets, owner: &Weak<RefCell<Shell>>) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("card");
    card.add_css_class("winter-palette");
    card.set_width_request(panel.width.unwrap_or(360) as i32);
    card.append(&content(panel, panel_id, assets, owner));

    let (halign, valign, top, bottom, start, end) = match panel.anchor {
        ui::Anchor::TopLeft => (gtk::Align::Start, gtk::Align::Start, 48, 0, 16, 0),
        ui::Anchor::TopRight => (gtk::Align::End, gtk::Align::Start, 48, 0, 0, 16),
        ui::Anchor::BottomLeft => (gtk::Align::Start, gtk::Align::End, 0, 16, 16, 0),
        ui::Anchor::BottomRight => (gtk::Align::End, gtk::Align::End, 0, 16, 0, 16),
        ui::Anchor::Center => (gtk::Align::Center, gtk::Align::Center, 0, 0, 0, 0),
    };
    card.set_halign(halign);
    card.set_valign(valign);
    card.set_margin_top(top);
    card.set_margin_bottom(bottom);
    card.set_margin_start(start);
    card.set_margin_end(end);
    card
}

/// Builds a side panel, docked in a column beside the panes rather than over
/// them. The caller adds it to the left or right column. The scroller caps the
/// content width so a long label wraps at the width the panel asked for.
pub(crate) fn side(
    panel_id: &str,
    panel: &ui::Panel,
    assets: &ui::Assets,
    owner: &Weak<RefCell<Shell>>,
) -> gtk::Widget {
    let width = panel.width.unwrap_or(ui::SIDE_WIDTH) as i32;
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("card");
    card.add_css_class("winter-palette");
    card.set_hexpand(true);
    card.append(&content(panel, panel_id, assets, owner));
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(true)
        .max_content_width(width)
        .child(&card)
        .build();
    scroller.set_width_request(width);
    scroller.set_hexpand(false);
    scroller.set_vexpand(true);
    scroller.upcast()
}

/// The title and the tree, shared by both slots.
fn content(panel: &ui::Panel, panel_id: &str, assets: &ui::Assets, owner: &Weak<RefCell<Shell>>) -> gtk::Box {
    let extension = panel_id
        .split_once(":panel")
        .map_or(panel_id, |(extension, _)| extension);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    if let Some(title) = &panel.title {
        let heading = gtk::Label::new(Some(title));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        content.append(&heading);
    }
    content.append(&widget(&panel.root, panel_id, extension, assets, owner));
    content
}

/// One node, as a widget.
fn widget(
    node: &ui::Node,
    panel_id: &str,
    extension: &str,
    assets: &ui::Assets,
    owner: &Weak<RefCell<Shell>>,
) -> gtk::Widget {
    match node {
        ui::Node::Stack(stack) => {
            let orientation = match stack.direction {
                ui::Direction::Column => gtk::Orientation::Vertical,
                ui::Direction::Row => gtk::Orientation::Horizontal,
            };
            let arm = gtk::Box::new(orientation, stack.gap as i32);
            arm.set_margin_top(stack.padding as i32);
            arm.set_margin_bottom(stack.padding as i32);
            arm.set_margin_start(stack.padding as i32);
            arm.set_margin_end(stack.padding as i32);
            match stack.direction {
                ui::Direction::Column => {
                    arm.set_vexpand(stack.grow);
                    for child in &stack.children {
                        let child_widget = widget(child, panel_id, extension, assets, owner);
                        child_widget.set_halign(align(stack.align));
                        arm.append(&child_widget);
                    }
                }
                ui::Direction::Row => {
                    arm.set_hexpand(stack.grow);
                    for child in &stack.children {
                        let child_widget = widget(child, panel_id, extension, assets, owner);
                        child_widget.set_valign(align(stack.align));
                        arm.append(&child_widget);
                    }
                }
            }
            arm.upcast()
        }
        ui::Node::Label(label) => {
            let widget = gtk::Label::new(Some(&label.text));
            widget.set_xalign(0.0);
            widget.set_wrap(true);
            // A side dock is a fixed width, so a long unbroken word (a path, a
            // URL) must be allowed to break rather than widen the dock. The
            // natural width inherits this wrap mode, so the dock can shrink.
            widget.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            widget.set_selectable(label.selectable);
            tone(&widget, label.tone);
            if label.weight == ui::Weight::Strong {
                widget.add_css_class("heading");
            }
            widget.upcast()
        }
        ui::Node::Button(button) => {
            let widget = gtk::Button::with_label(&button.label);
            widget.add_css_class("flat");
            tone(&widget, button.tone);
            if let Some(command) = &button.command {
                let key = format!("{extension}:{command}");
                let owner = Weak::clone(owner);
                widget.connect_clicked(move |_| {
                    if let Some(shell) = owner.upgrade() {
                        shell.borrow_mut().run_extension(&key);
                    }
                });
            } else if let Some(id) = &button.id {
                let panel = panel_id.to_string();
                let id = id.clone();
                let owner = Weak::clone(owner);
                widget.connect_clicked(move |_| {
                    invoke(&owner, &panel, ui::EventKind::Invoke, &id, None);
                });
            }
            widget.upcast()
        }
        ui::Node::Toggle(toggle) => {
            let widget = gtk::CheckButton::with_label(&toggle.label);
            // Set the state before the handler so opening the panel is not a
            // change.
            widget.set_active(toggle.value);
            let panel = panel_id.to_string();
            let id = toggle.id.clone();
            let owner = Weak::clone(owner);
            widget.connect_toggled(move |button| {
                let value = button.is_active().to_string();
                invoke(&owner, &panel, ui::EventKind::Change, &id, Some(value));
            });
            widget.upcast()
        }
        ui::Node::Input(input) => {
            let widget = gtk::Entry::new();
            widget.set_text(&input.value);
            if let Some(placeholder) = &input.placeholder {
                widget.set_placeholder_text(Some(placeholder));
            }
            // Enter commits: rebuilding the card on every keystroke would move
            // the caret, and the shell has no diff to keep it in place.
            let panel = panel_id.to_string();
            let id = input.id.clone();
            let owner = Weak::clone(owner);
            widget.connect_activate(move |entry| {
                invoke(
                    &owner,
                    &panel,
                    ui::EventKind::Change,
                    &id,
                    Some(entry.text().to_string()),
                );
            });
            widget.upcast()
        }
        ui::Node::Select(select) => {
            let labels: Vec<&str> = select.options.iter().map(|option| option.label.as_str()).collect();
            let widget = gtk::DropDown::from_strings(&labels);
            if let Some(index) = select
                .value
                .as_ref()
                .and_then(|value| select.options.iter().position(|option| &option.value == value))
            {
                widget.set_selected(index as u32);
            }
            let panel = panel_id.to_string();
            let id = select.id.clone();
            let options = select.options.clone();
            let owner = Weak::clone(owner);
            widget.connect_selected_notify(move |dropdown| {
                let Some(option) = options.get(dropdown.selected() as usize) else {
                    return;
                };
                invoke(&owner, &panel, ui::EventKind::Change, &id, Some(option.value.clone()));
            });
            widget.upcast()
        }
        ui::Node::List(list) => {
            let widget = gtk::ListBox::new();
            widget.set_selection_mode(gtk::SelectionMode::Single);
            widget.add_css_class("winter-panel-list");
            for item in &list.items {
                let row = gtk::ListBoxRow::new();
                let label = gtk::Label::new(Some(&item.label));
                label.set_xalign(0.0);
                row.set_child(Some(&label));
                widget.append(&row);
            }
            if let Some(selected) = list.selected {
                widget.select_row(widget.row_at_index(selected as i32).as_ref());
            }
            let panel = panel_id.to_string();
            let id = list.id.clone();
            let items: Vec<String> = list.items.iter().map(|item| item.id.clone()).collect();
            let owner = Weak::clone(owner);
            widget.connect_row_selected(move |_, row| {
                let Some(row) = row else {
                    return;
                };
                let Some(value) = items.get(row.index() as usize) else {
                    return;
                };
                invoke(&owner, &panel, ui::EventKind::Select, &id, Some(value.clone()));
            });
            widget.upcast()
        }
        ui::Node::Divider(_) => gtk::Separator::new(gtk::Orientation::Horizontal).upcast(),
        ui::Node::Spacer(_) => {
            let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            widget.set_hexpand(true);
            widget.set_vexpand(true);
            widget.upcast()
        }
        ui::Node::Image(image) => {
            let Some(bytes) = assets.get(&image.asset) else {
                return missing_image(&image.asset);
            };
            let bytes = gtk::glib::Bytes::from_owned(Arc::clone(bytes));
            let Ok(texture) = gtk::gdk::Texture::from_bytes(&bytes) else {
                return missing_image(&image.asset);
            };
            let picture = gtk::Picture::for_paintable(&texture);
            picture.set_can_shrink(true);
            if let Some(width) = image.width {
                picture.set_width_request(width as i32);
            }
            if let Some(height) = image.height {
                picture.set_height_request(height as i32);
            }
            picture.upcast()
        }
        ui::Node::Link(link) => gtk::LinkButton::with_label(&link.href, &link.label).upcast(),
    }
}

/// Delivers an interaction through the shell, which owns the engine.
fn invoke(owner: &Weak<RefCell<Shell>>, panel: &str, kind: ui::EventKind, id: &str, value: Option<String>) {
    let Some(shell) = owner.upgrade() else {
        return;
    };
    shell.borrow_mut().deliver_panel_event(
        panel,
        ui::Event {
            kind,
            id: id.to_string(),
            value,
        },
    );
}

/// What a shell shows instead of an image whose bytes are missing or cannot be
/// decoded; validation refuses an undeclared asset, so this is defensive.
fn missing_image(asset: &str) -> gtk::Widget {
    let widget = gtk::Label::new(Some(&format!("image: {asset}")));
    widget.add_css_class("dim-label");
    widget.upcast()
}

fn align(align: ui::Align) -> gtk::Align {
    match align {
        ui::Align::Start => gtk::Align::Start,
        ui::Align::Center => gtk::Align::Center,
        ui::Align::End => gtk::Align::End,
    }
}

fn tone(widget: &impl IsA<gtk::Widget>, tone: ui::Tone) {
    match tone {
        ui::Tone::Normal => {}
        ui::Tone::Muted => widget.add_css_class("dim-label"),
        ui::Tone::Accent => widget.add_css_class("accent"),
        ui::Tone::Danger => widget.add_css_class("error"),
    }
}
