//! The phone layout's tool bar (`crate::phone`): the open tab's ribbon buttons that fit, each a
//! fingertip's target with its name under it, the button that leaves the sketch or the edit
//! pinned at the end, and More, whose sheet holds every tool of every tab. The buttons are the
//! ribbon's own ([`RibbonPanels`]): the same commands, families, states and actions.

use egui::{FontId, Rect, Sense, Stroke, pos2, vec2};
use solidcraft_theme::Tokens;

use super::{PanelButton, RibbonPanels, builtin_ribbon_tabs, dispatch_ribbon_menu, exit_panel, panel_shown, ribbon_label, tab_sections};
use crate::SolveApp;
use crate::phone::{Drawer, Frame, TARGET};
use crate::ui_kit::{self, BackingTooltipExt as _, Container, Surface};

/// The groups a tab's bar takes its buttons from first, and how many from each: what a part is
/// started with. The tab's other buttons follow in the ribbon's order while there is room.
const FIRST: &[(&str, &[(&str, usize)])] = &[
    ("MODEL", &[("SKETCH", 1), ("CREATE", 3), ("MODIFY", 2)]),
    ("SKETCH", &[("CREATE", 3), ("CONSTRAIN", 1), ("MODIFY", 1)]),
];

/// The least room a button of the bar takes along it.
const SLOT: f32 = 56.0;
/// A tile of the More sheet.
const TILE: egui::Vec2 = egui::vec2(76.0, 72.0);

/// The buttons of the tab in the order the bar offers them, as (panel, button) indices, without
/// the exit group's.
fn order(tab: &str, panels: &RibbonPanels<'_>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let first = FIRST.iter().find(|(name, _)| *name == tab).map_or(&[][..], |(_, first)| *first);
    for (group, count) in first {
        if let Some(index) = panels.panels.iter().position(|p| p.panel == *group) {
            let shown = panels.panels.get(index).map_or(0, |p| p.large.len());
            out.extend((0..shown.min(*count)).map(|button| (index, button)));
        }
    }
    for (index, panel) in panels.panels.iter().enumerate() {
        if exit_panel(tab, panel.panel) {
            continue;
        }
        for button in 0..panel.large.len() {
            if !out.contains(&(index, button)) {
                out.push((index, button));
            }
        }
    }
    out
}

/// The button that leaves what is open (Finish Sketch, Finish Editing), when the tab has one now.
fn exit_button<'p, 'n>(app: &SolveApp, tab: &str, panels: &'p RibbonPanels<'n>) -> Option<&'p PanelButton<'n>> {
    let panel = panels.panels.last().filter(|p| panels.exit && exit_panel(tab, p.panel) && panel_shown(app, tab, p.panel))?;
    panel.large.first()
}

pub(crate) fn bar(app: &mut SolveApp, ui: &mut egui::Ui, frame: &Frame) {
    crate::workspace::sync_context(app);
    let t = Tokens::get();
    let r = frame.bar;
    let host = Container::new(ui.ctx(), Surface::Chrome);
    Container::paint_frame(ui.painter(), host.edge_frame(t.toolbar), r);
    let seam = if frame.landscape { [r.right_top(), r.right_bottom()] } else { [r.left_top(), r.right_top()] };
    ui.painter().line_segment(seam, Stroke::new(1.0, t.border));
    // The bar's free space is the bar's: a tap there is not a pick in the view.
    let _ = ui.interact(r, ui.scope_id().with("sc_phone_bar"), Sense::click());
    crate::scenario::publish_rect("phone:bar", r);
    let tab = app.ui.tab.clone();
    let catalog = app.ribbon_catalog(ui.ctx());
    let sections = catalog.as_ref().map(|m| tab_sections(&m.root, &tab)).unwrap_or_default();
    let painter = ui.painter().clone();
    let panels = RibbonPanels::new(app, ui, &tab, sections, &painter);
    let (length, step) = if frame.landscape { (r.height(), TARGET + Tokens::get().space_4) } else { (r.width(), SLOT) };
    let slots = ((length / step).floor() as usize).max(1);
    let size = length / slots as f32;
    let place = |i: usize| {
        if frame.landscape {
            Rect::from_min_size(pos2(r.left(), r.top() + i as f32 * size), vec2(r.width(), size))
        } else {
            Rect::from_min_size(pos2(r.left() + i as f32 * size, r.top()), vec2(size, r.height()))
        }
    };
    let exit = exit_button(app, &tab, &panels);
    let room = slots.saturating_sub(1 + usize::from(exit.is_some()));
    let buttons: Vec<&PanelButton<'_>> =
        order(&tab, &panels).into_iter().filter_map(|(p, b)| panels.panels.get(p).and_then(|p| p.large.get(b))).take(room).collect();
    let mut run = None;
    for (i, button) in buttons.iter().chain(exit.iter()).enumerate() {
        let rect = place(i);
        let accent = exit.is_some_and(|e| std::ptr::eq(e, *button));
        let look = Look { icon: button.icon, label: &button.label, enabled: button.enabled, on: button.pressed, accent };
        let response = slot(ui, rect, &look);
        let tip = button.disabled.as_deref().map_or_else(|| button.name.clone(), |why| format!("{}\n{why}", button.name));
        let response = response.backing_on_hover_text(tip);
        for id in [button.pinned.id, button.selected.id] {
            crate::scenario::publish_target(&format!("phone:tool:{id}"), rect);
            crate::scenario::publish_target(&format!("toolbar:{id}"), rect);
        }
        if response.clicked() && button.enabled {
            run = Some((button.node.id.clone(), rect));
        }
    }
    let more = place(slots - 1);
    let look = Look { icon: Drawer::Tools.icon(), label: tr!("ui.app_bar_more"), enabled: true, on: app.phone.open() == Some(Drawer::Tools), accent: false };
    let more_clicked = slot(ui, more, &look).clicked();
    crate::scenario::publish_target("phone:more", more);
    drop(panels);
    if let Some((node, rect)) = run {
        app.activate_ribbon_node(ui.ctx(), &node, Some(rect));
    }
    if more_clicked {
        crate::phone::toggle(app, Drawer::Tools);
    }
}

/// How a button of the bar looks.
struct Look<'a> {
    icon: &'a str,
    label: &'a str,
    enabled: bool,
    on: bool,
    /// The exit: filled with the accent, as the ribbon's exit group stands apart.
    accent: bool,
}

/// One button of the bar: its icon over its name, cut to the button's width.
fn slot(ui: &mut egui::Ui, rect: Rect, look: &Look<'_>) -> egui::Response {
    let t = Tokens::get();
    let sense = if look.enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, ui.scope_id().with(("sc_phone_slot", rect.min.x.to_bits(), rect.min.y.to_bits())), sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, look.enabled, look.on, look.label));
    let card = rect.shrink2(vec2(t.space_2, t.space_4));
    let painter = ui.painter();
    let ink = if look.accent { t.on_accent } else { t.text };
    if look.accent {
        painter.rect_filled(card, t.radius_lg, t.accent);
    } else if look.on {
        painter.rect_filled(card, t.radius_lg, t.selected_bg);
    } else if look.enabled && (response.hovered() || response.is_pointer_button_down_on()) {
        painter.rect_filled(card, t.radius_lg, t.hover);
    }
    let opacity = if look.enabled { 1.0 } else { 0.4 };
    let icon = Rect::from_center_size(pos2(card.center().x, card.top() + t.space_4 + t.space_12), vec2(t.space_24, t.space_24));
    ui_kit::icons::paint_icon(painter, icon, look.icon, opacity);
    // The name may run past the highlight to the button's edges: "New Sketch" fits a phone's button.
    let galley = name(painter, look.label, rect.width() - t.space_2, 1, ink);
    let at = pos2(card.center().x - galley.size().x / 2.0, icon.bottom() + t.space_3);
    painter.with_clip_rect(rect).galley(at, galley, ink.gamma_multiply(opacity));
    response
}

/// `text` laid out in at most `rows` rows `width` wide, the rest cut with an ellipsis.
fn name(painter: &egui::Painter, text: &str, width: f32, rows: usize, ink: egui::Color32) -> std::sync::Arc<egui::Galley> {
    let t = Tokens::get();
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(FontId::proportional(t.font_small), ink));
    job.wrap = egui::text::TextWrapping { max_width: width.max(1.0), max_rows: rows, break_anywhere: rows == 1, overflow_character: Some('…') };
    painter.layout_job(job)
}

/// More's sheet: the tabs, then every tool of the open tab, group by group. Returns whether a tool
/// was picked (the sheet then closes).
pub(crate) fn sheet(app: &mut SolveApp, ui: &mut egui::Ui) -> bool {
    crate::workspace::sync_context(app);
    let t = Tokens::get();
    let mut picked_tab = None;
    let mut workspace = None;
    egui::ScrollArea::horizontal().id_salt("sc_phone_tabs").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = t.space_4;
            let at = chip(ui, tr!("ui.ribbon_workspace"), false, "phone:workspace");
            if at.clicked() {
                workspace = Some(at.rect);
            }
            for tab in builtin_ribbon_tabs(app) {
                let label = ribbon_label(app, tab);
                if chip(ui, &label, app.ui.tab == tab, &format!("phone:tab:{tab}")).clicked() {
                    picked_tab = Some(tab);
                }
            }
        });
    });
    if let Some(tab) = picked_tab {
        app.ui.tab = tab.to_string();
        ui.ctx().request_repaint();
    }
    if let Some(rect) = workspace {
        crate::context_menu::toggle_for(app, rect, rect.left_bottom(), crate::context_menu::Target::Workspace);
        return true;
    }
    let tab = app.ui.tab.clone();
    let catalog = app.ribbon_catalog(ui.ctx());
    let sections = catalog.as_ref().map(|m| tab_sections(&m.root, &tab)).unwrap_or_default();
    let painter = ui.painter().clone();
    let panels = RibbonPanels::new(app, ui, &tab, sections, &painter);
    let mut picked = None;
    egui::ScrollArea::vertical().id_salt(("sc_phone_tools", tab.as_str())).auto_shrink([false, false]).show(ui, |ui| {
        for panel in &panels.panels {
            if !panel_shown(app, &tab, panel.panel) {
                continue;
            }
            ui.push_id(&panel.key, |ui| {
                let mut items = Vec::new();
                tiles(&panel.menu_items(app, &tab, false, &[]), &mut items);
                if items.is_empty() {
                    return;
                }
                ui.add_space(t.space_8);
                ui.label(egui::RichText::new(&panel.label).size(t.font_caption).color(t.text_dim));
                let columns = ((ui.available_width() / TILE.x).floor() as usize).max(1);
                let width = ui.available_width() / columns as f32;
                for row in items.chunks(columns) {
                    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), TILE.y), Sense::hover());
                    for (i, item) in row.iter().enumerate() {
                        let rect = Rect::from_min_size(pos2(line.left() + i as f32 * width, line.top()), vec2(width, TILE.y));
                        if tile(ui, rect, item).clicked() && item.enabled {
                            picked = Some((item.clone(), rect));
                        }
                    }
                }
            });
        }
    });
    drop(panels);
    if let Some((item, rect)) = picked {
        dispatch_ribbon_menu(app, ui, &item, Some(rect));
        return true;
    }
    false
}

/// The rows of a drop-down a tile each: a family's variants each, no headings or separators.
fn tiles(items: &[ui_kit::Item], out: &mut Vec<ui_kit::Item>) {
    for item in items {
        if item.is_sep() || item.is_heading() || item.id == "unavailable" {
            continue;
        }
        if item.children.is_empty() {
            out.push(item.clone());
        } else {
            tiles(&item.children, out);
        }
    }
}

/// A tile of the More sheet: a tool's icon over its name in up to two lines.
fn tile(ui: &mut egui::Ui, rect: Rect, item: &ui_kit::Item) -> egui::Response {
    let t = Tokens::get();
    let sense = if item.enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, ui.scope_id().with(("sc_phone_tile", item.id.as_str())), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, item.enabled, &item.label));
    let card = rect.shrink(t.space_2);
    let painter = ui.painter();
    if item.checked == Some(true) {
        painter.rect_filled(card, t.radius_lg, t.selected_bg);
    } else if item.enabled && (response.hovered() || response.is_pointer_button_down_on()) {
        painter.rect_filled(card, t.radius_lg, t.hover);
    }
    let opacity = if item.enabled { 1.0 } else { 0.4 };
    let icon = Rect::from_center_size(pos2(card.center().x, card.top() + t.space_8 + t.space_14), vec2(t.space_24 + t.space_4, t.space_24 + t.space_4));
    ui_kit::icons::paint_icon(painter, icon, &item.icon, opacity);
    let galley = name(painter, &item.label, card.width() - t.space_4, 2, t.text);
    let at = pos2(card.center().x - galley.size().x / 2.0, icon.bottom() + t.space_4);
    painter.with_clip_rect(card).galley(at, galley, t.text.gamma_multiply(opacity));
    crate::scenario::publish_target(&format!("phone:tile:{}", item.id), rect);
    response
}

/// A tab of More's sheet as a chip.
fn chip(ui: &mut egui::Ui, label: &str, on: bool, handle: &str) -> egui::Response {
    let t = Tokens::get();
    let font = FontId::proportional(t.font_label);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, if on { t.on_accent } else { t.text });
    let size = vec2(galley.size().x + t.space_12 * 2.0, TARGET - t.space_8);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    let fill = if on {
        t.accent
    } else if response.hovered() || response.is_pointer_button_down_on() {
        t.hover
    } else {
        t.panel_header
    };
    let radius = (size.y / 2.0) as u8;
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, t.text);
    crate::scenario::publish_target(handle, rect);
    response
}
