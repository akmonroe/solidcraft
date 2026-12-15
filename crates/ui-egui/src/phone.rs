//! The phone layout. A host whose window is phone-sized ([`phone_sized`]: under 600 dp wide or
//! 480 dp tall, Android's compact window classes, so a phone in either orientation and a narrow
//! split screen) says so every frame ([`SolveApp::set_phone_layout`]). The view then takes the
//! window under the application bar. The ribbon becomes the tool bar along the bottom (down the
//! left in landscape, where height is short), whose last button opens every tool of the tab
//! (`toolbar::phone`). The Browser, History, Assistant, and the sketch's options open as drawers and sheets
//! from buttons at the view's edge; tapping outside, a swipe toward their edge, their close button
//! and Back close them. Feature editors are sheets: along the bottom in portrait, where a swipe
//! down folds one to its title and actions, and along the right in landscape. Docked panels, the
//! navigation bar and the status bar are not shown; the panel layout itself is kept, so a wider
//! window has it back as it was.

use egui::{Pos2, Rect, Sense, pos2, vec2};
use solidcraft_theme::Tokens;

use crate::SolveApp;
use crate::frame::Side;
use crate::ui_kit::{Container, Surface};

/// Android's compact window classes: under 600 dp wide (a phone held upright, a narrow split
/// screen) or under 480 dp tall (a phone on its side).
pub fn phone_sized(width_dp: f32, height_dp: f32) -> bool {
    let usable = |v: f32| v.is_finite() && v > 0.0;
    usable(width_dp) && usable(height_dp) && (width_dp < 600.0 || height_dp < 480.0)
}

/// A fingertip's target (48 dp at the phone's interface scale of one).
pub(crate) const TARGET: f32 = 48.0;
/// The tool bar's height along the bottom: a target and its label.
pub(crate) const BAR: f32 = 58.0;
/// The tool bar's width down the left in landscape.
pub(crate) const RAIL: f32 = 64.0;
/// The widest a side drawer gets; narrower screens give it most of their width.
const SIDE_WIDTH: f32 = 340.0;
/// The History sheet in landscape: its one-row strip.
const STRIP_HEIGHT: f32 = 104.0;
/// How long a drawer takes to slide in or out, in seconds.
const SLIDE: f32 = 0.18;

/// What opens from the view's edge or the tool bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawer {
    Browser,
    History,
    /// The sketch's options (the Sketch options panel of a wider window).
    Options,
    /// Every tool of the tab, from the tool bar's More.
    Tools,
    /// The AI Assistant chat (the Assistant panel of a wider window).
    Assistant,
}

impl Drawer {
    fn handle(self) -> &'static str {
        match self {
            Self::Browser => "phone:browser",
            Self::History => "phone:history",
            Self::Options => "phone:options",
            Self::Tools => "phone:more",
            Self::Assistant => "phone:assistant",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Browser => tr!("ui.browser_title"),
            Self::History => tr!("ui.history_title"),
            Self::Options => tr!("ui.palette_sketch_options"),
            Self::Tools => tr!("ui.app_bar_more"),
            Self::Assistant => tr!("ui.assistant"),
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Browser => "list",
            Self::History => "timeline_1d",
            Self::Options => "nav_settings",
            Self::Tools => "dots",
            Self::Assistant => "assistant",
        }
    }
}

/// The edge a drawer slides in from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Left,
    Right,
    Bottom,
}

/// The phone layout's state: whether it is on, and its drawers. Not saved.
#[derive(Default)]
pub struct State {
    on: bool,
    keyboard: bool,
    /// The drawer asked for.
    open: Option<Drawer>,
    /// The drawer drawn: the open one, or the one still sliding out after it closed.
    shown: Option<Drawer>,
    /// How far a swipe on the drawer's title has pulled it toward its edge, in points.
    pull: f32,
    /// The editor, tool and sketch the open drawer was opened over: a drawer closes when they change.
    context: Option<(Option<u64>, Option<&'static str>, bool)>,
    /// This frame's places.
    frame: Option<Frame>,
}

impl State {
    pub fn active(&self) -> bool {
        self.on
    }

    pub(crate) fn open(&self) -> Option<Drawer> {
        self.open
    }

    pub(crate) fn frame(&self) -> Option<Frame> {
        self.frame.filter(|_| self.on)
    }
}

/// Where the shell puts the view and the tool bar under the application bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    /// Everything below the application bar.
    pub domain: Rect,
    /// The tool bar; nothing while the system keyboard is up.
    pub bar: Rect,
    pub view: Rect,
    /// Wider than tall: the tool bar runs down the left and editors are sheets on the right.
    pub landscape: bool,
}

impl Frame {
    pub(crate) fn new(domain: Rect, keyboard: bool) -> Self {
        let landscape = domain.width() > domain.height();
        if keyboard {
            // Typing needs the room the bar takes more than the bar.
            return Self { domain, bar: Rect::NOTHING, view: domain, landscape };
        }
        let (bar, view) = if landscape {
            let right = (domain.left() + RAIL).min(domain.right());
            (Rect::from_min_max(domain.min, pos2(right, domain.bottom())), Rect::from_min_max(pos2(right, domain.top()), domain.max))
        } else {
            let top = (domain.bottom() - BAR).max(domain.top());
            (Rect::from_min_max(pos2(domain.left(), top), domain.max), Rect::from_min_max(domain.min, pos2(domain.right(), top)))
        };
        Self { domain, bar, view, landscape }
    }

    fn edge(&self, drawer: Drawer) -> Edge {
        match drawer {
            Drawer::Browser => Edge::Left,
            Drawer::Options => Edge::Right,
            Drawer::History => Edge::Bottom,
            Drawer::Tools if self.landscape => Edge::Left,
            Drawer::Tools => Edge::Bottom,
            Drawer::Assistant if self.landscape => Edge::Left,
            Drawer::Assistant => Edge::Bottom,
        }
    }

    /// The room `drawer` takes when it is all the way in.
    pub(crate) fn drawer(&self, drawer: Drawer) -> Rect {
        let view = self.view;
        let side = (view.width() * 0.86).min(SIDE_WIDTH);
        let bottom = |height: f32| Rect::from_min_max(pos2(view.left(), view.bottom() - height.min(view.height()).max(0.0)), view.max);
        match drawer {
            Drawer::Browser => Rect::from_min_size(view.min, vec2(side, view.height())),
            Drawer::Options => Rect::from_min_max(pos2(view.right() - side, view.top()), view.max),
            Drawer::History if self.landscape => bottom(STRIP_HEIGHT),
            Drawer::History => bottom(view.height() * 0.5),
            Drawer::Tools if self.landscape => Rect::from_min_size(view.min, vec2((view.width() * 0.6).min(SIDE_WIDTH * 1.25), view.height())),
            Drawer::Tools => bottom(view.height() * 0.7),
            Drawer::Assistant if self.landscape => Rect::from_min_size(view.min, vec2((view.width() * 0.6).min(SIDE_WIDTH * 1.25), view.height())),
            // While the system keyboard is up the tool bar is gone (`bar` is empty) and the
            // content rect already ends above the IME: use most of that room so the prompt and
            // the latest messages stay in view instead of a short sheet under the keyboard.
            Drawer::Assistant => bottom(view.height() * if self.bar == Rect::NOTHING { 0.92 } else { 0.7 }),
        }
    }

    /// `drawer`'s room moved `away` points toward its edge.
    fn slid(&self, drawer: Drawer, away: f32) -> Rect {
        let rect = self.drawer(drawer);
        match self.edge(drawer) {
            Edge::Left => rect.translate(vec2(-away, 0.0)),
            Edge::Right => rect.translate(vec2(away, 0.0)),
            Edge::Bottom => rect.translate(vec2(0.0, away)),
        }
    }

    /// How far `drawer` travels from out of sight to all the way in.
    fn travel(&self, drawer: Drawer) -> f32 {
        let rect = self.drawer(drawer);
        if self.edge(drawer) == Edge::Bottom { rect.height() } else { rect.width() }
    }

    /// The column of edge buttons at the view's top left, `count` of them.
    fn edge_buttons(&self, count: usize) -> Rect {
        let gap = Tokens::get().space_4;
        let height = count as f32 * TARGET + count.saturating_sub(1) as f32 * gap;
        Rect::from_min_size(self.view.min + vec2(gap, gap), vec2(TARGET, height))
    }
}

/// Where a feature editor goes in the phone layout: a sheet along the bottom in portrait, along
/// the right in landscape.
pub(crate) struct EditorPlace {
    pub side: Side,
    pub anchor: Pos2,
    pub viewport: Rect,
    pub width: f32,
    /// A bottom sheet's most height.
    pub sheet: Option<f32>,
}

pub(crate) fn editor_place(app: &SolveApp) -> Option<EditorPlace> {
    let frame = app.phone.frame()?;
    let t = Tokens::get();
    let margin = t.space_8;
    // The card keeps the shell's gap from its viewport's bottom, and on the right its inset, itself.
    let gap = Container::for_layout(app.ui.layout, Surface::Feature).gap();
    let view = frame.view;
    let bottom = view.bottom() - (margin - gap).max(0.0);
    let viewport = if frame.landscape {
        Rect::from_min_max(pos2(view.left(), view.top() + margin), pos2(view.right(), bottom))
    } else {
        Rect::from_min_max(pos2(view.left() + margin, view.top() + margin), pos2(view.right() - margin, bottom))
    };
    if !viewport.is_positive() {
        return None;
    }
    Some(if frame.landscape {
        let width = (view.width() * 0.5).max(t.form_card_width).min(SIDE_WIDTH * 1.1).min(viewport.width());
        EditorPlace { side: Side::Right, anchor: viewport.right_top(), viewport, width, sheet: None }
    } else {
        let sheet = (view.height() * 0.55).max(TARGET * 4.0).min(viewport.height());
        EditorPlace { side: Side::Left, anchor: viewport.left_top(), viewport, width: viewport.width(), sheet: Some(sheet) }
    })
}

/// The 3D view's room: the frame's view less a feature editor's sheet, so the model the editor
/// works on stays in sight above it (beside it on a phone on its side). The sheet is placed from
/// the frame, not from this room, so the two never chase each other.
pub(crate) fn scene(app: &SolveApp, frame: &Frame) -> Rect {
    let mut view = frame.view;
    let sheet = app.dialog.as_ref().and(app.viewport.dialog_rect).filter(|r| r.is_positive() && r.is_finite() && r.intersects(view));
    if let Some(sheet) = sheet {
        if frame.landscape {
            view.max.x = sheet.left().max(view.left() + view.width() * 0.3);
        } else {
            view.max.y = sheet.top().max(view.top() + view.height() * 0.3);
        }
    }
    view
}

/// The host's word for this frame: the window is phone-sized, and the system keyboard is up.
pub(crate) fn set(app: &mut SolveApp, on: bool, keyboard: bool) {
    if app.phone.on != on {
        app.phone.open = None;
        app.phone.shown = None;
        app.phone.pull = 0.0;
        app.phone.frame = None;
    }
    app.phone.on = on;
    app.phone.keyboard = on && keyboard;
}

/// Open `drawer`, or close it when it is the one open.
pub(crate) fn toggle(app: &mut SolveApp, drawer: Drawer) {
    if app.phone.open == Some(drawer) {
        close(app);
    } else {
        open(app, drawer);
    }
}

/// Show `drawer` without closing when the same drawer is already open.
pub(crate) fn reveal(app: &mut SolveApp, drawer: Drawer) {
    if app.phone.open == Some(drawer) {
        if drawer == Drawer::Assistant {
            app.agent_chat.open = true;
        }
        return;
    }
    open(app, drawer);
}

/// Whether the application bar's Assistant control should look open on the phone layout.
pub(crate) fn assistant_app_bar_open(app: &SolveApp) -> bool {
    if app.phone.on && crate::agent_chat::shown(app) && !app.preferences.agent_chat_popped {
        app.phone.open == Some(Drawer::Assistant)
    } else {
        app.agent_chat.open
    }
}

fn open(app: &mut SolveApp, drawer: Drawer) {
    if app.phone.open == Some(Drawer::Assistant) {
        app.agent_chat.open = false;
    }
    app.phone.open = Some(drawer);
    app.phone.shown = Some(drawer);
    app.phone.pull = 0.0;
    app.phone.context = Some(context(app));
    if drawer == Drawer::Assistant {
        app.agent_chat.open = true;
    }
}

pub(crate) fn close(app: &mut SolveApp) {
    if app.phone.open == Some(Drawer::Assistant) {
        app.agent_chat.open = false;
        // The prompt had the IME; restore the tool bar as soon as the sheet closes so a lagging
        // keyboard inset cannot leave the bar empty through history, rotate and resume.
        app.phone.keyboard = false;
    }
    app.phone.open = None;
}

/// The Assistant drawer is shown (open or sliding).
pub(crate) fn assistant_drawer_shown(app: &SolveApp) -> bool {
    app.phone.on && matches!(app.phone.shown, Some(Drawer::Assistant))
}

fn context(app: &SolveApp) -> (Option<u64>, Option<&'static str>, bool) {
    (app.dialog.as_ref().map(|d| d.opened), app.tool.as_ref().map(|t| t.cmd), crate::sketch_palette::editing(app))
}

/// Which drawers have something to show now: the Browser, History and the sketch's options.
fn available(app: &SolveApp, drawer: Drawer) -> bool {
    let [browser, history, options] = crate::panel_runtime::phone_contents(app);
    match drawer {
        Drawer::Browser => browser,
        Drawer::History => history,
        Drawer::Options => options,
        Drawer::Tools => true,
        Drawer::Assistant => crate::agent_chat::shown(app),
    }
}

const EDGE_DRAWERS: [Drawer; 4] = [Drawer::Browser, Drawer::History, Drawer::Options, Drawer::Assistant];

/// Lay this frame out under the application bar, before the view draws: what the chrome covers
/// is registered first, so the view's navigation and picking leave it alone. Returns the frame.
pub(crate) fn prepare(app: &mut SolveApp, ctx: &egui::Context, domain: Rect) -> Frame {
    let frame = Frame::new(domain, app.phone.keyboard);
    app.phone.frame = Some(frame);
    // A drawer whose content went away, or opened over an editor, tool or sketch that has since
    // changed, closes: the sketch a plane picked in the Browser starts in view.
    if let Some(open) = app.phone.open
        && (!available(app, open) || app.phone.context != Some(context(app)))
    {
        close(app);
    }
    // Back closes a menu open in the drawer first, then the drawer.
    let menu = egui::Popup::is_any_open(ctx) || crate::ui_kit::Menu::any_open(ctx) || app.viewport.context_menu.is_some();
    if app.phone.open.is_some() && !menu && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        app.esc_handled = true;
        close(app);
    }
    let shown = slide(ctx, app.phone.shown, app.phone.open.is_some());
    if shown <= 0.0 && app.phone.open.is_none() {
        app.phone.shown = None;
        app.phone.pull = 0.0;
    }
    crate::shell::register_panel(app, "phone:bar", Some(frame.bar));
    let edges = EDGE_DRAWERS.iter().filter(|d| available(app, **d)).count();
    crate::shell::register_panel(app, "phone:edge", (edges > 0).then(|| frame.edge_buttons(edges)));
    crate::shell::register_panel(app, "phone:drawer", app.phone.shown.map(|_| frame.domain));
    frame
}

/// How far in the shown drawer is, from 0 (out of sight) to 1.
fn slide(ctx: &egui::Context, shown: Option<Drawer>, open: bool) -> f32 {
    match shown {
        Some(_) => ctx.animate_bool_with_time(egui::Id::unique("sc_phone_drawer"), open, SLIDE),
        None => {
            // Start the next drawer from out of sight.
            ctx.animate_bool_with_time(egui::Id::unique("sc_phone_drawer"), false, 0.0);
            0.0
        }
    }
}

/// The chrome over and around the view, after it has drawn: the tool bar, the edge buttons, and
/// the drawer when one shows.
pub(crate) fn chrome(app: &mut SolveApp, ui: &mut egui::Ui, frame: &Frame) {
    // Preferences and other kit modals paint after this chrome each frame. While a modal layer is
    // up from the previous frame, paint the bar for context but refuse presses so a tap on the
    // dimmed scrim cannot start a tool (Box, …) underneath — the modal backdrop owns that event.
    // Edge buttons and drawers use their own Areas, so they are skipped entirely while a modal is up.
    let modal_up = ui.ctx().memory(|m| m.top_modal_layer().is_some()) || crate::ui_kit::Container::modal_input_blocked(ui.ctx());
    if modal_up {
        if frame.bar.is_positive() {
            ui.add_enabled_ui(false, |ui| crate::toolbar::phone::bar(app, ui, frame));
        }
        return;
    }
    if frame.bar.is_positive() {
        crate::toolbar::phone::bar(app, ui, frame);
    }
    edge_buttons(app, ui.ctx(), frame);
    drawer(app, ui.ctx(), frame);
}

fn edge_buttons(app: &mut SolveApp, ctx: &egui::Context, frame: &Frame) {
    let drawers: Vec<Drawer> = EDGE_DRAWERS.iter().copied().filter(|d| available(app, *d)).collect();
    if drawers.is_empty() {
        return;
    }
    let column = frame.edge_buttons(drawers.len());
    let gap = Tokens::get().space_4;
    let mut clicked = None;
    // Beside the view's own controls (Middle, with the sheet), under Foreground popups and menus.
    Container::new(ctx, Surface::Navigation).area(egui::Id::unique("sc_phone_edge")).fixed_pos(column.min).constrain(false).show(ctx, |ui| {
        // The area is as big as its buttons, so it is the layer on top over them.
        ui.set_min_size(column.size());
        for (i, drawer) in drawers.iter().enumerate() {
            let rect = Rect::from_min_size(column.min + vec2(0.0, i as f32 * (TARGET + gap)), vec2(TARGET, TARGET));
            if round_button(ui, rect, *drawer, app.phone.open == Some(*drawer)).clicked() {
                clicked = Some(*drawer);
            }
        }
    });
    if let Some(drawer) = clicked {
        toggle(app, drawer);
    }
}

/// A round button of the view's edge: `drawer`'s icon, filled while its drawer is open.
fn round_button(ui: &mut egui::Ui, rect: Rect, drawer: Drawer, on: bool) -> egui::Response {
    let t = Tokens::get();
    let response = ui.interact(rect, ui.scope_id().with(drawer.handle()), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, drawer.title()));
    let circle = rect.shrink(t.space_3);
    let fill = if on {
        t.selected_bg
    } else if response.hovered() || response.is_pointer_button_down_on() {
        t.hover
    } else {
        t.panel
    };
    let painter = ui.painter();
    painter.circle(circle.center(), circle.width() / 2.0, fill, egui::Stroke::new(1.0, t.border));
    let icon = Rect::from_center_size(circle.center(), vec2(t.space_24 - t.space_2, t.space_24 - t.space_2));
    crate::ui_kit::icons::paint_icon(painter, icon, drawer.icon(), 1.0);
    crate::scenario::publish_target(drawer.handle(), rect);
    response
}

/// The shown drawer over a scrim that covers the rest of the layout: the scrim closes it, as do a
/// swipe on its title toward its edge, its close button and Back.
fn drawer(app: &mut SolveApp, ctx: &egui::Context, frame: &Frame) {
    let Some(drawer) = app.phone.shown else { return };
    let shown = slide(ctx, Some(drawer), app.phone.open.is_some());
    if shown <= 0.0 && app.phone.open.is_none() {
        return;
    }
    let t = Tokens::get();
    let travel = frame.travel(drawer);
    let away = (1.0 - shown) * travel + app.phone.pull;
    let room = frame.slid(drawer, away);
    let mut close_now = false;
    let mut pulled = None;
    let area = Container::new(ctx, Surface::InputShield).area(egui::Id::unique("sc_phone_drawer_area")).order(egui::Order::Foreground);
    area.fixed_pos(frame.domain.min).constrain(false).show(ctx, |ui| {
        ui.set_min_size(frame.domain.size());
        ui.set_clip_rect(frame.domain);
        let scrim = ui.interact(frame.domain, ui.scope_id().with("scrim"), Sense::click_and_drag());
        ui.painter().rect_filled(frame.domain, 0.0, t.tab_on_fill_dark.gamma_multiply(0.45 * shown));
        if app.phone.open.is_some() && (scrim.clicked() || scrim.drag_started()) {
            close_now = true;
        }
        // Absorb leftover clicks so they do not pass through to the view. Use click only: a drag
        // sense here steals swipe scrolling from the chat and Preferences ScrollAreas inside.
        let _ = ui.interact(room, ui.scope_id().with("room"), Sense::click());
        crate::scenario::publish_rect("phone:drawer", room);
        let panel = Container::new(ui.ctx(), Surface::Panel);
        let fill = panel.frame(ui.ctx(), t.panel, Side::Left);
        Container::paint_panel_frame(ui.painter(), fill, room);
        let header = Rect::from_min_size(room.min, vec2(room.width(), TARGET));
        let (closed, pull) = drawer_header(app, ui, drawer, header, frame);
        close_now |= closed;
        pulled = pull;
        let body = Rect::from_min_max(pos2(room.left(), header.bottom()), room.max).shrink2(vec2(t.space_4, 0.0));
        let mut content = ui.new_child(egui::UiBuilder::new().id_salt(("sc_phone_drawer_body", drawer.handle())).max_rect(body));
        content.set_clip_rect(body.intersect(frame.domain));
        if app.phone.open.is_some() {
            contents(app, &mut content, drawer, frame, body);
        }
    });
    if let Some(pull) = pulled {
        app.phone.pull = pull;
    }
    if close_now {
        close(app);
    }
    if shown < 1.0 || app.phone.open.is_none() {
        ctx.request_repaint();
    }
}

/// The drawer's title band: its name, a close button and, in History, the playback controls. A
/// drag on it pulls the drawer toward its edge; far enough when let go, it closes. Returns whether
/// it closed and the pull to keep.
fn drawer_header(app: &mut SolveApp, ui: &mut egui::Ui, drawer: Drawer, header: Rect, frame: &Frame) -> (bool, Option<f32>) {
    let t = Tokens::get();
    let edge = frame.edge(drawer);
    let swipe = ui.interact(header, ui.scope_id().with("swipe"), Sense::drag());
    let along = |delta: egui::Vec2| match edge {
        Edge::Left => -delta.x,
        Edge::Right => delta.x,
        Edge::Bottom => delta.y,
    };
    let mut pull = None;
    let mut closed = false;
    if swipe.dragged() {
        pull = Some((app.phone.pull + along(swipe.drag_delta())).max(0.0));
    }
    if swipe.drag_stopped() {
        closed = app.phone.pull > (frame.travel(drawer) * 0.3).min(TARGET * 2.0);
        pull = Some(0.0);
    }
    if edge == Edge::Bottom {
        let grip = Rect::from_center_size(pos2(header.center().x, header.top() + t.space_6), vec2(t.space_24 + t.space_8, t.space_4));
        ui.painter().rect_filled(grip, t.space_2, t.border);
    }
    let close_button = Rect::from_min_size(pos2(header.right() - TARGET, header.top()), vec2(TARGET, TARGET));
    let mut title_right = close_button.left();
    if drawer == Drawer::History {
        title_right = history_controls(app, ui, header, close_button.left());
    }
    let title = Rect::from_min_max(pos2(header.left() + t.space_12, header.top()), pos2(title_right, header.bottom()));
    let galley = ui.painter().layout_no_wrap(drawer.title().to_owned(), egui::FontId::proportional(t.font_heading), t.text);
    let painter = ui.painter().with_clip_rect(title.intersect(ui.clip_rect()));
    painter.galley(pos2(title.left(), title.center().y - galley.size().y / 2.0), galley, t.text);
    let response = ui.interact(close_button, ui.scope_id().with("close"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr!("ui.close")));
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(close_button.shrink(t.space_6), t.radius_md, t.hover);
    }
    crate::ui_kit::icons::paint_icon(ui.painter(), Rect::from_center_size(close_button.center(), vec2(t.space_16, t.space_16)), "close", 1.0);
    crate::scenario::publish_target("phone:drawer:close", close_button);
    closed |= response.clicked();
    (closed, pull)
}

/// History's playback controls, right-aligned before `right`; returns where they start.
fn history_controls(app: &mut SolveApp, ui: &mut egui::Ui, header: Rect, right: f32) -> f32 {
    let controls = crate::ui_kit::HistoryTransport::shown(app.preferences.history_play_button);
    let size = TARGET - Tokens::get().space_8;
    let left = right - controls.len() as f32 * size;
    if left < header.left() + TARGET * 2.0 {
        return right;
    }
    let playing = app.timeline_playback.is_some();
    let mut run = None;
    for (i, control) in controls.iter().enumerate() {
        let rect = Rect::from_min_size(pos2(left + i as f32 * size, header.center().y - size / 2.0), vec2(size, size));
        let enabled = crate::timeline::transport_availability(app, *control).is_ok();
        let response = ui.add_enabled_ui(enabled, |ui| control.show(ui, rect, playing, crate::timeline::play_labels(app))).inner;
        if response.clicked() {
            run = Some(*control);
        }
    }
    if let Some(control) = run {
        crate::timeline::run_transport(app, control);
    }
    left
}

fn contents(app: &mut SolveApp, ui: &mut egui::Ui, drawer: Drawer, frame: &Frame, body: Rect) {
    match drawer {
        Drawer::Browser => crate::browser::panel_contents(app, ui),
        Drawer::History if frame.landscape => {
            let strip = Rect::from_min_size(body.min, vec2(body.width(), body.height().min(TARGET + Tokens::get().space_8)));
            let mut strip_ui = ui.new_child(egui::UiBuilder::new().max_rect(strip));
            crate::timeline::panel_inline(app, &mut strip_ui);
        }
        Drawer::History => crate::timeline_left::panel_contents(app, ui),
        Drawer::Options => crate::sketch_palette::shared_body(app, ui),
        Drawer::Tools => {
            if crate::toolbar::phone::sheet(app, ui) {
                close(app);
            }
        }
        Drawer::Assistant => {
            use solidcraft_engine::panels::Flow;
            let ctx = ui.ctx().clone();
            crate::agent_chat::poll(app, &ctx);
            crate::agent_chat::shared_content(app, ui, Flow::Tall);
        }
    }
}

/// The phone layout as `ui.inspect` reports it: null while it is off, else whether the window is on
/// its side, the tool bar's and the view's rectangles, and the open drawer.
pub(crate) fn inspect(app: &SolveApp) -> serde_json::Value {
    let Some(frame) = app.phone.frame() else { return serde_json::Value::Null };
    let rect = |r: Rect| serde_json::json!([r.left(), r.top(), r.width(), r.height()]);
    let drawer = app.phone.open.map(|drawer| drawer.handle().trim_start_matches("phone:"));
    serde_json::json!({
        "landscape": frame.landscape,
        "bar": frame.bar.is_positive().then(|| rect(frame.bar)),
        "view": rect(frame.view),
        "drawer": drawer,
    })
}

/// The phone layout leaves out the navigation bar: fingers move the view, and Fit and the other
/// view commands are in the View tab.
pub(crate) fn navigation_bar_shown(app: &SolveApp) -> bool {
    app.ui.show_navigation_bar && !app.phone.on
}

#[cfg(test)]
#[path = "phone_tests.rs"]
mod tests;
