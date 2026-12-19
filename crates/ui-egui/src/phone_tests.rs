use super::*;
use crate::scenario::{Harness, handle_at, rect_of};
use crate::test_support::click;
use serde_json::json;

/// A phone held upright and on its side, in points at the scale a phone starts with (411 by 891 dp
/// at 1.15).
const PORTRAIT: (f32, f32) = (357.0, 775.0);
const LANDSCAPE: (f32, f32) = (775.0, 357.0);

fn phone(size: (f32, f32)) -> Harness {
    let mut h = Harness::new();
    h.call("ui.resize", json!({"width": size.0, "height": size.1}));
    h.app.set_phone_layout(true, false);
    h.app.home.open = false;
    h.frames(6);
    h
}

fn phone_with_ai(size: (f32, f32)) -> Harness {
    let mut h = phone(size);
    h.app.preferences.ai_features = true;
    h.app.preferences.ai_toolbar_button = true;
    h.frames(2);
    h
}

/// The phone layout's places this frame.
fn frame(h: &Harness) -> Frame {
    h.app.phone.frame().expect("the phone layout is laid out")
}

fn settle(h: &mut Harness) {
    // A drawer slides for SLIDE seconds; the harness runs at 60 frames a second.
    h.frames(20);
}

/// A sketched rectangle and the Extrude editor open on it.
fn extruding(h: &mut Harness) {
    h.app.run("sketch.create", json!({"plane":"XY"})).unwrap();
    h.app.run("sketch.rectangle.two_point", json!({"p0":[0,0],"p1":[30,20]})).unwrap();
    h.app.run("sketch.finish", json!({})).unwrap();
    h.step(&json!({"start":"solid.extrude"})).unwrap();
    h.frames(8);
    if h.app.dialog.as_ref().is_some_and(|d| d.items().is_empty()) {
        h.step(&json!({"click": {"world": [15, 10, 0]}})).unwrap();
        h.frames(4);
    }
    assert!(h.app.dialog.is_some(), "Extrude is open");
}

#[test]
fn phone_sized_windows_are_androids_compact_classes() {
    assert!(phone_sized(411.0, 891.0), "a phone held upright");
    assert!(phone_sized(891.0, 411.0), "a phone on its side");
    assert!(phone_sized(599.0, 1000.0) && !phone_sized(600.0, 1000.0), "600 dp wide is a tablet's");
    assert!(phone_sized(1000.0, 479.0) && !phone_sized(1000.0, 480.0), "480 dp tall is a tablet's");
    assert!(!phone_sized(1316.0, 823.0) && !phone_sized(823.0, 1316.0), "a tablet either way round");
    assert!(!phone_sized(658.0, 823.0) && !phone_sized(1316.0, 500.0), "a tablet's split screen, side by side or stacked");
    for (width, height) in [(f32::NAN, 400.0), (400.0, f32::INFINITY), (0.0, 400.0), (-1.0, 300.0)] {
        assert!(!phone_sized(width, height), "{width} by {height}: no reading");
    }
}

#[test]
fn the_view_takes_the_window_beside_the_tool_bar_with_no_docked_panel_ribbon_or_navigation_bar() {
    let h = phone(PORTRAIT);
    let f = frame(&h);
    assert!(!f.landscape);
    assert!((f.bar.height() - BAR).abs() < 0.01 && f.bar.bottom() == f.domain.bottom(), "the bar along the bottom: {f:?}");
    assert_eq!(h.app.viewport.rect, Some(f.view), "the view draws in all the rest");
    assert_eq!(f.view.width(), f.domain.width());
    assert!(rect_of("browser:card").is_none() && rect_of("history:card").is_none(), "no docked panel");
    assert!(rect_of("toolbar").is_none(), "no ribbon");
    assert!(h.app.viewport.layout.as_ref().is_some_and(|l| !l.navigation.is_positive()), "no navigation bar");
    for handle in ["phone:browser", "phone:history", "phone:more", "phone:tool:sketch.create", "phone:tool:solid.extrude"] {
        assert!(handle_at(handle).is_some(), "{handle} is drawn");
    }
    assert!(handle_at("phone:options").is_none(), "no sketch, no sketch options");
    let more = rect_of("phone:more").expect("More");
    assert!(more.width() >= TARGET && more.height() >= TARGET, "a fingertip's target: {more:?}");
}

#[test]
fn on_its_side_the_tool_bar_runs_down_the_left() {
    let h = phone(LANDSCAPE);
    let f = frame(&h);
    assert!(f.landscape);
    assert!((f.bar.width() - RAIL).abs() < 0.01 && f.bar.left() == f.domain.left() && f.bar.height() == f.domain.height(), "{f:?}");
    assert_eq!(f.view.left(), f.bar.right());
    let more = rect_of("phone:more").expect("More");
    assert!(f.bar.contains_rect(more) && more.height() >= TARGET, "More at the rail's foot: {more:?}");
}

#[test]
fn a_drawer_opens_from_its_edge_button_and_closes_by_a_tap_outside_back_or_a_swipe() {
    let mut h = phone(PORTRAIT);
    click(&mut h, "phone:browser");
    settle(&mut h);
    assert_eq!(h.app.phone.open(), Some(Drawer::Browser));
    let f = frame(&h);
    let drawer = rect_of("phone:drawer").expect("the Browser drawer");
    assert_eq!(drawer.left(), f.view.left(), "all the way in from the left");
    assert!(handle_at("row:Origin").is_some(), "the Browser's rows are in it");
    h.step(&json!({"click": [f.view.right() - 10.0, f.view.center().y]})).unwrap();
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None, "a tap outside closes it");
    assert!(rect_of("phone:drawer").is_none(), "and it slid out");

    click(&mut h, "phone:history");
    settle(&mut h);
    assert_eq!(h.app.phone.open(), Some(Drawer::History));
    let sheet = rect_of("phone:drawer").expect("the History sheet");
    assert_eq!(sheet.bottom(), f.view.bottom(), "up from the bottom");
    h.step(&json!({"key": "Escape"})).unwrap();
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None, "Back closes it");

    click(&mut h, "phone:browser");
    settle(&mut h);
    let title = pos2(drawer.center().x, drawer.top() + TARGET / 2.0);
    h.step(&json!({"drag": [[title.x, title.y], [title.x - 200.0, title.y]], "steps": 8})).unwrap();
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None, "a swipe toward its edge closes it");
}

#[test]
fn a_tap_in_the_view_under_an_open_drawer_closes_it_and_picks_nothing() {
    let mut h = phone(PORTRAIT);
    h.app.run("solid.box", json!({"length":40,"width":40,"height":40})).unwrap();
    h.call("ui.view", json!({"view":"fit"}));
    h.frames(4);
    click(&mut h, "phone:browser");
    settle(&mut h);
    let f = frame(&h);
    let at = pos2(f.view.right() - 30.0, f.view.center().y);
    h.step(&json!({"click": [at.x, at.y]})).unwrap();
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None);
    assert!(h.app.session.selection.is_empty(), "the tap was the scrim's, not a pick: {} picked", h.app.session.selection.len());
}

#[test]
fn the_tool_bar_starts_the_ribbons_commands_and_more_holds_every_tab() {
    let mut h = phone(PORTRAIT);
    click(&mut h, "phone:tool:sketch.create");
    h.frames(4);
    assert!(matches!(h.app.dialog.as_ref().map(|d| &d.kind), Some(crate::dialogs::Kind::Sketch)), "New Sketch asks for its plane");
    h.step(&json!({"key": "Escape"})).unwrap();
    h.frames(4);
    click(&mut h, "phone:more");
    settle(&mut h);
    assert_eq!(h.app.phone.open(), Some(Drawer::Tools));
    assert!(handle_at("phone:tile:solid.revolve").is_some(), "the Model tab's tools: {:?}", crate::scenario::handles("phone:tile"));
    click(&mut h, "phone:tab:SURFACE");
    h.frames(2);
    assert_eq!(h.app.ui.tab, "SURFACE");
    assert_eq!(h.app.phone.open(), Some(Drawer::Tools), "a tab keeps the sheet open");
    click(&mut h, "phone:tab:MODEL");
    h.frames(2);
    click(&mut h, "phone:tile:sketch.create");
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None, "a tool picked closes the sheet");
    assert!(matches!(h.app.dialog.as_ref().map(|d| &d.kind), Some(crate::dialogs::Kind::Sketch)), "and starts it");
}

#[test]
fn in_a_sketch_the_bar_ends_with_finish_and_the_options_drawer_holds_the_sketch_options() {
    let mut h = phone(PORTRAIT);
    h.app.run("sketch.create", json!({"plane":"XY"})).unwrap();
    h.frames(6);
    assert_eq!(h.app.ui.tab, "SKETCH");
    let finish = rect_of("phone:tool:sketch.finish").expect("Finish Sketch on the bar");
    let more = rect_of("phone:more").expect("More");
    assert!((finish.right() - more.left()).abs() < 0.5, "just before More: {finish:?} {more:?}");
    for tool in ["sketch.line", "sketch.dimension"] {
        assert!(handle_at(&format!("phone:tool:{tool}")).is_some(), "{tool} on the bar: {:?}", crate::scenario::handles("phone:tool:"));
    }
    click(&mut h, "phone:options");
    settle(&mut h);
    assert_eq!(h.app.phone.open(), Some(Drawer::Options));
    assert_eq!(rect_of("phone:drawer").map(|r| r.right()), Some(frame(&h).view.right()), "in from the right");
    click(&mut h, "phone:drawer:close");
    settle(&mut h);
    click(&mut h, "phone:tool:sketch.finish");
    h.frames(4);
    assert!(!crate::sketch_palette::editing(&h.app), "Finish Sketch finished it");
    assert!(handle_at("phone:options").is_none(), "and the sketch options went with it");
}

#[test]
fn a_feature_editor_is_a_bottom_sheet_a_swipe_folds_and_on_its_side_a_sheet_at_the_right() {
    let mut h = phone(PORTRAIT);
    extruding(&mut h);
    h.frames(4);
    let f = frame(&h);
    let margin = Tokens::get().space_8;
    let sheet = h.app.viewport.dialog_rect.expect("the Extrude sheet");
    assert!((sheet.bottom() - (f.view.bottom() - margin)).abs() < 1.5, "on the bottom: {sheet:?} in {f:?}");
    assert!((sheet.left() - (f.view.left() + margin)).abs() < 1.5, "a margin in from the left: {sheet:?}");
    assert!(sheet.right() <= f.view.right() - margin && sheet.right() >= f.view.right() - margin - 3.0, "and the right: {sheet:?}");
    assert!(sheet.height() <= f.view.height() * 0.56, "leaving the model in view: {sheet:?}");
    let scene = h.app.viewport.rect.expect("the view");
    assert!(scene.bottom() <= sheet.top() + 0.5 && scene.top() == f.view.top(), "the view draws above the sheet: {scene:?} {sheet:?}");
    let title = handle_at("dialog:title").expect("its title");
    h.step(&json!({"drag": [[title.x, title.y], [title.x, title.y + 80.0]], "steps": 8})).unwrap();
    h.frames(6);
    assert!(h.app.dialog.as_ref().is_some_and(|d| d.collapsed), "a swipe down folds it");
    let folded = h.app.viewport.dialog_rect.expect("the folded sheet");
    assert!(folded.height() < sheet.height() && (folded.bottom() - sheet.bottom()).abs() < 1.5, "to its title, still on the bottom: {folded:?}");
    let title = handle_at("dialog:title").expect("its title");
    h.step(&json!({"drag": [[title.x, title.y], [title.x, title.y - 80.0]], "steps": 8})).unwrap();
    h.frames(6);
    assert!(h.app.dialog.as_ref().is_some_and(|d| !d.collapsed), "and up unfolds it");

    h.call("ui.resize", json!({"width": LANDSCAPE.0, "height": LANDSCAPE.1}));
    h.frames(8);
    let f = frame(&h);
    let sheet = h.app.viewport.dialog_rect.expect("the Extrude sheet");
    assert!(f.landscape && sheet.right() <= f.view.right() && sheet.right() > f.view.right() - 2.0 * margin - 1.0, "at the right: {sheet:?} {f:?}");
    assert!(sheet.width() <= f.view.width() * 0.56, "half the view: {sheet:?}");
    let scene = h.app.viewport.rect.expect("the view");
    assert!(scene.right() <= sheet.left() + 0.5 && scene.left() == f.view.left(), "and the view beside it: {scene:?} {sheet:?}");
}

#[test]
fn a_wider_window_has_the_tablet_layout_back_as_it_was() {
    let mut h = phone(PORTRAIT);
    click(&mut h, "phone:browser");
    settle(&mut h);
    h.app.set_phone_layout(false, false);
    h.call("ui.resize", json!({"width": 1280, "height": 800}));
    h.frames(8);
    assert!(h.app.phone.frame().is_none() && h.app.phone.open().is_none());
    assert!(rect_of("browser:card").is_some() && rect_of("toolbar").is_some(), "the docked Browser and the ribbon");
    assert!(handle_at("phone:more").is_none() && rect_of("phone:drawer").is_none());
    assert!(h.app.ui.show_browser && h.app.ui.show_timeline, "the panels' own visibility is untouched");
}

/// Touch events for `fingers`, with egui's pointer on the first finger as a touch screen moves it.
fn touches(pointer: Option<(Pos2, Option<bool>)>, fingers: &[(u64, egui::TouchPhase, Pos2)]) -> Vec<egui::Event> {
    let mut events = Vec::new();
    if let Some((at, pressed)) = pointer {
        events.push(egui::Event::PointerMoved(at));
        if let Some(pressed) = pressed {
            events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        }
    }
    events.extend(fingers.iter().map(|&(id, phase, pos)| egui::Event::Touch {
        device_id: egui::TouchDeviceId(1),
        id: egui::TouchId(id),
        phase,
        pos,
        force: None,
    }));
    events
}

/// One finger orbits the view; two pan it and pinch it, also after resting longer than a long
/// press at the start (which egui takes for a right-click: it opened the view's menu, and the menu
/// left the fingers no navigation).
#[test]
fn fingers_orbit_pan_and_pinch_the_view_and_two_at_rest_open_no_menu() {
    use egui::TouchPhase::{End, Move, Start};
    let mut h = phone(PORTRAIT);
    h.app.preferences.touchscreen_navigation = true;
    h.app.run("solid.box", json!({"length":40,"width":40,"height":40})).unwrap();
    h.call("ui.view", json!({"view":"fit"}));
    h.frames(4);
    let c = frame(&h).view.center();

    let before = h.app.cam;
    h.frame_with(touches(Some((c, Some(true))), &[(1, Start, c)]));
    for k in 1..=6 {
        let p = c + vec2(10.0 * k as f32, 0.0);
        h.frame_with(touches(Some((p, None)), &[(1, Move, p)]));
    }
    let p = c + vec2(60.0, 0.0);
    h.frame_with(touches(Some((p, Some(false))), &[(1, End, p)]));
    assert!((h.app.cam.yaw, h.app.cam.pitch) != (before.yaw, before.pitch), "one finger orbits");
    h.frames(20);

    let (a, b) = (c - vec2(60.0, 0.0), c + vec2(60.0, 0.0));
    h.frame_with(touches(Some((a, Some(true))), &[(1, Start, a), (2, Start, b)]));
    for _ in 0..70 {
        h.frame_with(touches(Some((a, None)), &[(1, Move, a), (2, Move, b)]));
    }
    assert!(h.app.viewport.context_menu.is_none(), "two fingers at rest are no long press");
    let rested = h.app.cam;
    let mut d = vec2(0.0, 0.0);
    for _ in 0..5 {
        d += vec2(8.0, 4.0);
        h.frame_with(touches(Some((a + d, None)), &[(1, Move, a + d), (2, Move, b + d)]));
    }
    assert!(h.app.cam.target != rested.target && h.app.cam.distance == rested.distance, "two fingers moved together pan");
    let panned = h.app.cam;
    for k in 1..=5 {
        let s = vec2(10.0 * k as f32, 0.0);
        h.frame_with(touches(Some((a + d - s, None)), &[(1, Move, a + d - s), (2, Move, b + d + s)]));
    }
    assert!(h.app.cam.distance < panned.distance, "spread apart they zoom in: {} then {}", panned.distance, h.app.cam.distance);
    let s = vec2(50.0, 0.0);
    h.frame_with(touches(Some((a + d - s, Some(false))), &[(1, End, a + d - s), (2, End, b + d + s)]));
    h.frames(2);
    assert!(h.app.viewport.context_menu.is_none(), "and lifted, still no menu");
}

#[test]
fn the_assistant_drawer_follows_ai_features_and_the_application_bar_button() {
    let mut h = phone(PORTRAIT);
    h.app.header = crate::toolbar::HeaderLayout::COMPACT;
    h.app.preferences.ai_features = false;
    h.frames(2);
    assert!(handle_at("phone:assistant").is_none(), "no AI, no Assistant drawer button");
    assert!(handle_at("titlebar:assistant").is_none(), "no AI, no application bar button");

    h.app.preferences.ai_features = true;
    h.app.preferences.ai_toolbar_button = true;
    h.frames(4);
    assert!(handle_at("phone:assistant").is_some(), "the edge opens Assistant");
    // A narrow phone may drop the application bar Assistant when End controls do not fit;
    // the edge button still opens the drawer. Prefer the bar button when it is present.
    let open_via = if handle_at("titlebar:assistant").is_some() { "titlebar:assistant" } else { "phone:assistant" };

    click(&mut h, open_via);
    settle(&mut h);
    assert_eq!(h.app.phone.open(), Some(Drawer::Assistant));
    assert!(h.app.agent_chat.open);
    let f = frame(&h);
    let sheet = rect_of("phone:drawer").expect("the Assistant sheet");
    assert_eq!(sheet.bottom(), f.view.bottom(), "up from the bottom for the chat");
    assert!(rect_of("agent_chat:panel").is_some(), "the chat body is in the drawer");
    click(&mut h, open_via);
    settle(&mut h);
    assert_eq!(h.app.phone.open(), None);
    assert!(!h.app.agent_chat.open);
}

#[test]
fn on_its_side_the_assistant_drawer_is_a_wide_side_sheet() {
    let mut h = phone_with_ai(LANDSCAPE);
    click(&mut h, "phone:assistant");
    settle(&mut h);
    let f = frame(&h);
    let drawer = rect_of("phone:drawer").expect("the Assistant drawer");
    assert_eq!(drawer.left(), f.view.left(), "in from the left in landscape");
    assert!(drawer.width() > drawer.height() * 0.5, "wide enough for chat: {drawer:?}");
}

#[test]
fn the_system_keyboard_takes_the_tool_bars_room() {
    let mut h = phone(PORTRAIT);
    h.app.set_phone_layout(true, true);
    h.frames(2);
    let f = frame(&h);
    assert!(!f.bar.is_positive() && f.view == f.domain, "{f:?}");
    assert!(handle_at("phone:more").is_none());
}

#[test]
fn with_the_keyboard_up_the_assistant_drawer_uses_most_of_the_view() {
    let mut h = phone_with_ai(PORTRAIT);
    h.app.set_phone_layout(true, true);
    click(&mut h, "phone:assistant");
    settle(&mut h);
    let f = frame(&h);
    let drawer = rect_of("phone:drawer").expect("the Assistant drawer");
    assert!(drawer.height() >= f.view.height() * 0.9, "prompt stays in view above the IME: drawer {drawer:?} view {:?}", f.view);
    assert_eq!(drawer.bottom(), f.view.bottom(), "drawer sits on the content bottom (above the IME inset)");
}

/// Closing the Assistant while the IME was up must put the tool bar back (history / rotate /
/// resume must not keep seeing an empty bar from a sticky keyboard flag).
#[test]
fn closing_the_assistant_restores_the_tool_bar_after_the_keyboard() {
    let mut h = phone_with_ai(PORTRAIT);
    h.app.set_phone_layout(true, true);
    click(&mut h, "phone:assistant");
    settle(&mut h);
    assert!(!frame(&h).bar.is_positive(), "bar yields to the IME while Assistant is open");
    click(&mut h, "phone:assistant"); // toggle closed
    settle(&mut h);
    h.app.set_phone_layout(true, false);
    h.frames(4);
    let f = frame(&h);
    assert!(f.bar.is_positive(), "tool bar returns once the IME is down: {f:?}");
    assert!(handle_at("phone:more").is_some(), "More is on the restored bar");
}

/// Preferences on a phone: the × and Cancel are at least a fingertip, and both a tap on × and
/// Escape (the system Back key) close the card. Portrait and landscape.
#[test]
fn preferences_closes_by_touch_targets_and_escape_on_a_phone() {
    for size in [PORTRAIT, LANDSCAPE] {
        let mut h = phone(size);
        assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
        h.frames(4);
        assert!(h.app.prefs_window.shell.open, "Preferences opens at {size:?}");
        let close = rect_of("dialog:close").expect("close control");
        assert!(close.width() >= TARGET && close.height() >= TARGET, "× is a fingertip at {size:?}: {close:?}");
        let cancel = rect_of("prefs:cancel").or_else(|| rect_of("dialog:cancel")).expect("Cancel");
        assert!(cancel.height() >= TARGET - 0.5, "Cancel is a fingertip tall at {size:?}: {cancel:?}");
        click(&mut h, "dialog:close");
        h.frames(4);
        assert!(!h.app.prefs_window.shell.open, "× closes Preferences at {size:?}");

        assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
        h.frames(4);
        assert!(h.app.prefs_window.shell.open);
        h.step(&json!({"key": "Escape"})).unwrap();
        h.frames(4);
        assert!(!h.app.prefs_window.shell.open, "Escape (Back) closes Preferences at {size:?}");
    }
}

fn phone_with_production_panels(size: (f32, f32)) -> Harness {
    let mut h = phone(size);
    let _ = h.app.disable_panel_runtime();
    h.app.panel_layout_preferences = Default::default();
    crate::panel_runtime::ensure_production(&mut h.app).unwrap();
    h.frames(6);
    h
}

fn prefs_closed_without_availability_error(h: &Harness) {
    assert!(!h.app.prefs_window.shell.open, "Preferences must be closed");
    assert!(h.app.prefs_window.shell.restore_error().is_none(), "no restore banner trapped on the window");
    if let Some((text, _, error)) = &h.app.status {
        assert!(
            !( *error
                && (text.contains("availability")
                    || text.contains("not prepared")
                    || text.contains("Couldn't restore")
                    || text.contains("restore your layout"))),
            "closing Preferences must not leave an availability restore error: {text}"
        );
    }
}

/// Preferences on a phone: a tap on the modal scrim outside the card closes it the same way
/// Cancel does, in portrait and landscape, and the event never reaches the chrome underneath
/// (a tool on the phone bar must not start).
#[test]
fn preferences_closes_by_scrim_tap_on_a_phone() {
    for size in [PORTRAIT, LANDSCAPE] {
        let mut h = phone(size);
        assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
        h.frames(4);
        assert!(h.app.prefs_window.shell.open, "Preferences opens at {size:?}");
        let card = rect_of("dialog:window").or_else(|| rect_of("prefs:window")).expect("Preferences card");
        let f = frame(&h);
        // Prefer a point above the card; otherwise any domain corner that is not on the card.
        let candidates = [
            pos2(f.domain.center().x, (f.domain.top() + card.top()) * 0.5),
            pos2(f.domain.right() - 4.0, f.domain.top() + 4.0),
            pos2(f.domain.left() + 4.0, f.domain.top() + 4.0),
            pos2(f.domain.right() - 4.0, f.domain.bottom() - 4.0),
            pos2(f.domain.left() + 4.0, f.domain.bottom() - 4.0),
        ];
        let at = *candidates.iter().find(|p| f.domain.contains(**p) && !card.contains(**p)).expect("a scrim point outside the card");
        h.step(&json!({"click": [at.x, at.y]})).unwrap();
        h.frames(4);
        assert!(!h.app.prefs_window.shell.open, "scrim tap closes Preferences at {size:?} (card={card:?} at={at:?})");
        assert!(
            h.app.dialog.is_none(),
            "scrim tap must not fall through to start a tool under Preferences at {size:?}: {:?}",
            h.app.dialog.as_ref().map(|d| format!("{:?}", d.kind))
        );
        prefs_closed_without_availability_error(&h);
    }
}

/// With the Preferences search field focused, a shorter viewport (as when the IME is up) must keep
/// the window open, unfolded, and the search field focused so typing still works.
#[test]
fn preferences_search_stays_open_when_the_viewport_shrinks_for_the_keyboard() {
    let mut h = phone(PORTRAIT);
    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(4);
    click(&mut h, "prefs:search");
    h.frames(3);
    let search = crate::prefs::search_id();
    assert!(h.ctx.memory(|m| m.has_focus(search)), "search has the keyboard");
    h.call("ui.resize", json!({"width": PORTRAIT.0, "height": 280.0}));
    h.frames(6);
    assert!(h.app.prefs_window.shell.open, "Preferences stays open");
    assert!(rect_of("dialog:page_body").is_some(), "the page body is still shown, not folded to the header bar");
    assert!(h.ctx.memory(|m| m.has_focus(search)), "search keeps focus after the shrink");
    let card = rect_of("dialog:window").or_else(|| rect_of("prefs:window")).expect("Preferences card");
    let view = h.ctx.content_rect();
    assert!(card.height() > solidcraft_theme::Tokens::get().form_header_height * 2.0);
    assert!(card.bottom() <= view.bottom() + 1.0, "card stays inside the shrunken content area");
}

/// Add agent stays usable on a phone when the IME shrinks the viewport: the dialog stays open and
/// the focused field keeps the keyboard request.
#[test]
fn add_agent_dialog_stays_open_when_the_viewport_shrinks_for_the_keyboard() {
    #[derive(Default)]
    struct StubSecrets;
    impl crate::agent_chat::backend::Secrets for StubSecrets {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let mut h = phone_with_ai(PORTRAIT);
    h.app.services.secrets = Some(std::sync::Arc::new(StubSecrets));
    assert_eq!(h.call("ui.prefs", json!({"open": "AI"}))["ok"], true);
    h.frames(4);
    click(&mut h, "prefs:ai_add");
    h.frames(4);
    assert!(handle_at("ai_add:add").is_some());
    if let Some(s) = h.app.agent_chat.settings.add.as_mut() {
        s.kind = crate::agent_chat::settings::AddKind::Api;
    }
    h.frames(2);
    click(&mut h, "ai_add:key");
    h.frames(3);
    let key = crate::agent_chat::settings::add_key_field_id();
    assert!(h.ctx.memory(|m| m.has_focus(key)), "API key field focused");
    h.call("ui.resize", json!({"width": PORTRAIT.0, "height": 280.0}));
    h.frames(6);
    assert!(handle_at("ai_add:add").is_some(), "Add agent dialog still drawn");
    assert!(h.ctx.memory(|m| m.has_focus(key)), "API key field keeps focus");
    assert!(
        crate::host_keyboard(&h.ctx).wants_system || h.output.ime.is_some(),
        "the API key field still asks for the system keyboard"
    );
}

/// Web narrow QA (400×850): Preferences must fit inside the viewport and a pointer press outside
/// the card (mouse down → short hold → up, then a touch tap) must close it without starting a tool.
#[test]
fn preferences_fits_and_scrim_closes_at_web_narrow_size() {
    use egui::TouchPhase::{End, Start};
    const NARROW: (f32, f32) = (400.0, 850.0);
    let mut h = phone(NARROW);
    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(6);
    assert!(h.app.prefs_window.shell.open);
    assert!(crate::ui_kit::Container::modal_input_blocked(&h.ctx), "narrow Preferences is a modal");
    let card = rect_of("dialog:window").or_else(|| rect_of("prefs:window")).expect("Preferences card");
    let view = h.ctx.content_rect();
    assert!(card.left() >= view.left() - 0.5, "card is not clipped on the left: card={card:?} view={view:?}");
    assert!(card.right() <= view.right() + 0.5, "card fits in the viewport width: card={card:?} view={view:?}");
    let at = pos2(view.left() + 8.0, view.top() + 8.0);
    assert!(!card.contains(at), "scrim point outside the card");
    // Real pointer sequence: mouse down, a couple of frames, mouse up.
    h.frame_with(vec![
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
    ]);
    h.frames(2);
    h.frame_with(vec![
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
    ]);
    h.frames(4);
    assert!(!h.app.prefs_window.shell.open, "mouse scrim closes Preferences at 400×850 (card={card:?} at={at:?})");
    assert!(h.app.dialog.is_none(), "mouse scrim must not start a tool underneath");
    prefs_closed_without_availability_error(&h);

    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(6);
    let card = rect_of("dialog:window").or_else(|| rect_of("prefs:window")).expect("Preferences card");
    let at = pos2(h.ctx.content_rect().left() + 8.0, h.ctx.content_rect().top() + 8.0);
    assert!(!card.contains(at));
    // Touch tap on the scrim (Start → End), as a narrow phone browser would send.
    h.frame_with(touches(Some((at, Some(true))), &[(1, Start, at)]));
    h.frame_with(touches(Some((at, Some(false))), &[(1, End, at)]));
    h.frames(4);
    assert!(!h.app.prefs_window.shell.open, "touch scrim closes Preferences at 400×850 (card={card:?} at={at:?})");
    assert!(h.app.dialog.is_none(), "touch scrim must not start a tool underneath");
    prefs_closed_without_availability_error(&h);
}

/// Landscape QA: a tap on the dimmed region over the phone bar (outside the Preferences card)
/// closes Preferences like Cancel and must not start Box. When the card covers the bar, a press
/// there belongs to Preferences and still must not start a tool underneath.
#[test]
fn preferences_scrim_over_phone_bar_closes_and_starts_no_tool() {
    let mut h = phone(LANDSCAPE);
    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(6);
    assert!(h.app.prefs_window.shell.open);
    assert!(
        crate::ui_kit::Container::modal_input_blocked(&h.ctx),
        "Preferences on a phone must be a modal so the scrim owns input"
    );
    let card = rect_of("dialog:window").or_else(|| rect_of("prefs:window")).expect("Preferences card");
    let box_tool = handle_at("phone:tool:solid.box").or_else(|| handle_at("toolbar:solid.box"));
    let at = if let Some(at) = box_tool {
        at
    } else {
        rect_of("phone:bar").expect("phone bar").center()
    };
    let on_card = card.contains(at);
    h.step(&json!({"click": [at.x, at.y]})).unwrap();
    h.frames(4);
    if on_card {
        assert!(h.app.dialog.is_none(), "a press on the Preferences card must not start Box underneath");
    } else {
        assert!(!h.app.prefs_window.shell.open, "scrim over the phone bar closes Preferences (at={at:?} card={card:?})");
        assert!(h.app.dialog.is_none(), "Box must not start under the Preferences scrim");
        prefs_closed_without_availability_error(&h);
    }
}

/// Portrait phone with the production panel host (never prepared for docked panels): opening
/// Preferences and closing with ×, Cancel, then Back must always dismiss the window and must not
/// surface the host-environment availability failure that used to trap the dialog.
#[test]
fn preferences_closes_on_phone_portrait_with_production_panels() {
    let mut h = phone_with_production_panels(PORTRAIT);
    assert!(h.app.phone.active(), "phone layout is on");
    assert!(h.app.panel_runtime.is_some(), "production panels are enabled");

    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(4);
    assert!(h.app.prefs_window.shell.open);
    click(&mut h, "dialog:close");
    h.frames(4);
    prefs_closed_without_availability_error(&h);

    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(4);
    assert!(h.app.prefs_window.shell.open);
    let cancel = if handle_at("prefs:cancel").is_some() {
        "prefs:cancel"
    } else {
        "dialog:cancel"
    };
    click(&mut h, cancel);
    h.frames(4);
    prefs_closed_without_availability_error(&h);

    assert_eq!(h.call("ui.prefs", json!({"open": "General"}))["ok"], true);
    h.frames(4);
    assert!(h.app.prefs_window.shell.open);
    h.step(&json!({"key": "Escape"})).unwrap();
    h.frames(4);
    prefs_closed_without_availability_error(&h);
}
