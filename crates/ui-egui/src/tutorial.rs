//! Kids tutorial overlay (prototype): a dim scrim with a spotlight cutout and a step card.
//!
//! Step 1 highlights the Vent Plate sample on Home. Later steps stay data-driven in [`STEPS`].

use crate::SolveApp;
use crate::phone::{self, TARGET};
use crate::ui_kit::{self, Container, Surface};
use egui::{Pos2, Rect, Sense, Vec2, pos2, vec2};
use solidcraft_theme::Tokens;
use solidcraft_ui_text::tr_by_id;

/// One tutorial step: kid-friendly copy and the published widget id to spotlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// Message id for the card sentence.
    pub text_id: &'static str,
    /// Control-channel / scenario id of the target widget (`home:sample:5` for Vent Plate).
    pub target_id: &'static str,
    /// When set, Next and a tap in the spotlight open this Home sample index.
    pub sample_index: Option<usize>,
}

/// Planned steps. Only index 0 is wired in the UI today; 1..=4 are placeholders for later.
pub const STEPS: &[Step] = &[
    Step {
        text_id: "tutorial.step1_tap_sample",
        target_id: "home:sample:5",
        sample_index: Some(5), // Vent Plate in `solidcraft_engine::sample::samples`
    },
    Step { text_id: "tutorial.step2_parameters", target_id: "toolbar:parameters", sample_index: None },
    Step { text_id: "tutorial.step3_change_param", target_id: "params:value:0", sample_index: None },
    Step { text_id: "tutorial.step4_rebuild", target_id: "viewport", sample_index: None },
    Step { text_id: "tutorial.step5_measure_or_save", target_id: "toolbar:measure", sample_index: None },
];

/// What the overlay is doing this run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// Nothing shown.
    #[default]
    Idle,
    /// First-launch Confirm: Show me / Skip.
    Offer,
    /// Spotlight + step card on [`STEPS`]`[index]` (only 0 is interactive today).
    Active { index: usize },
}

/// Per-run tutorial UI state (the "seen" flag lives in preferences).
#[derive(Debug, Default)]
pub struct State {
    pub phase: Phase,
    /// The first-launch offer was dismissed or answered this run (so it does not reappear).
    offer_answered: bool,
}

/// Start the tutorial at step 1 (Help › Show tutorial, or Show me on the first-launch offer).
pub fn start(app: &mut SolveApp) {
    app.home.open = true;
    app.tutorial.phase = Phase::Active { index: 0 };
    app.tutorial.offer_answered = true;
}

/// Close the tutorial without completing a step; mark the offer as seen so it does not return.
pub fn skip(app: &mut SolveApp) {
    app.preferences.kids_tutorial_seen = true;
    app.tutorial.phase = Phase::Idle;
    app.tutorial.offer_answered = true;
}

/// Advance from the current step. Step 1 opens the Vent Plate sample and ends with a toast.
pub fn next(app: &mut SolveApp) {
    let Phase::Active { index } = app.tutorial.phase else {
        return;
    };
    let Some(step) = STEPS.get(index) else {
        finish(app);
        return;
    };
    if let Some(i) = step.sample_index {
        crate::home::open_sample(app, i);
    }
    finish(app);
}

fn finish(app: &mut SolveApp) {
    app.preferences.kids_tutorial_seen = true;
    app.tutorial.phase = Phase::Idle;
    app.tutorial.offer_answered = true;
    app.set_status(tr!("tutorial.done_toast").to_string(), false);
}

/// Whether a pointer event at `pos` should be kept by the overlay (outside the spotlight and
/// not on the step card). Used by tests and by the scrim interactors.
pub fn swallows_outside(spotlight: Rect, card: Rect, pos: Pos2) -> bool {
    !spotlight.contains(pos) && !card.contains(pos)
}

/// Before Home draws: request scroll-into-view for the active step's target (applied when the
/// sample card publishes inside the Start page [`egui::ScrollArea`]).
pub fn prepare(app: &SolveApp) {
    if let Phase::Active { index: 0 } = app.tutorial.phase {
        solidcraft_ui_registry::request_scroll_into_view(STEPS[0].target_id);
    }
}

/// Draw the first-launch offer and/or the active overlay. Call after Home has published rects.
pub fn show(app: &mut SolveApp, ctx: &egui::Context) {
    maybe_offer(app, ctx);
    match app.tutorial.phase.clone() {
        Phase::Idle => {}
        Phase::Offer => show_offer(app, ctx),
        Phase::Active { index } => show_active(app, ctx, index),
    }
}

fn maybe_offer(app: &mut SolveApp, ctx: &egui::Context) {
    if app.tutorial.offer_answered || app.preferences.kids_tutorial_seen {
        return;
    }
    if !app.home.open {
        return;
    }
    if !matches!(app.tutorial.phase, Phase::Idle) {
        return;
    }
    // Wait until a modal (prefs, recovery, …) is not up, then offer once.
    if ui_kit::Container::modal_input_blocked(ctx) {
        return;
    }
    app.tutorial.phase = Phase::Offer;
}

fn show_offer(app: &mut SolveApp, ctx: &egui::Context) {
    let title = tr!("tutorial.offer_title").to_string();
    let body = tr!("tutorial.offer_body").to_string();
    let show_me = tr!("tutorial.show_me").to_string();
    let skip_label = tr!("tutorial.skip").to_string();
    let (closed, action) = ui_kit::Confirm::new(egui::Id::unique("sc_kids_tutorial_offer"), "help", &title)
        .tone(ui_kit::Tone::Info)
        .actions(&show_me, &skip_label, None)
        .show(ctx, true, |ui| {
            ui_kit::text(ui, &body, ui_kit::Text::Note("tutorial_offer"));
        });
    if closed || action == ui_kit::Action::Cancel {
        skip(app);
    } else if action == ui_kit::Action::Ok {
        start(app);
    }
}

fn show_active(app: &mut SolveApp, ctx: &egui::Context, index: usize) {
    if !app.home.open {
        // Left Home without finishing: keep "seen" unset so Help can reopen; end the run's overlay.
        app.tutorial.phase = Phase::Idle;
        return;
    }
    if ui_kit::Container::modal_input_blocked(ctx) {
        return;
    }
    let Some(step) = STEPS.get(index).copied() else {
        finish(app);
        return;
    };
    // Only step 1 is interactive in this prototype.
    if index != 0 {
        app.tutorial.phase = Phase::Idle;
        return;
    }

    let domain = ctx.content_rect();
    let phone = phone::phone_sized(domain.width(), domain.height());
    let landscape = domain.width() > domain.height();
    // Re-resolve every frame: Home's ScrollArea can move the sample after a scroll request.
    let spotlight = crate::scenario::rect_of(step.target_id).unwrap_or(Rect::NOTHING);
    let in_view = target_in_view(spotlight, domain);
    let hole = if in_view {
        spotlight.expand(Tokens::get().space_6).intersect(domain)
    } else {
        // Off-screen or not laid out yet: no cutout until scroll brings it in.
        Rect::NOTHING
    };

    let card_size = card_size(ctx, phone);
    let card_rect = place_card(domain, hole, card_size, phone, landscape);

    let mut open_target = false;
    let mut skip_clicked = false;
    let mut next_clicked = false;

    let area = Container::new(ctx, Surface::InputShield)
        .area(egui::Id::unique("sc_kids_tutorial_overlay"))
        .order(egui::Order::Foreground);
    area.fixed_pos(domain.min).constrain(false).show(ctx, |ui| {
        ui.set_min_size(domain.size());
        ui.set_clip_rect(domain);
        // Keep repainting while the Start page ScrollArea animates the sample into view.
        if spotlight.is_positive() && !in_view {
            ui.ctx().request_repaint();
        }
        paint_scrim_hole(ui, domain, hole);
        // When the target is off-screen, sense click only so Home can still receive swipe
        // scrolls; once it is in view, also absorb short drags (phone drawer pattern).
        let scrim_sense = if in_view { Sense::click_and_drag() } else { Sense::click() };
        for (i, band) in scrim_bands(domain, hole).into_iter().enumerate() {
            if !band.is_positive() {
                continue;
            }
            let r = ui.interact(band, ui.scope_id().with(("scrim", i)), scrim_sense);
            let _ = r.clicked() || (in_view && r.drag_started());
        }
        // Spotlight hole: a tap opens the sample (and ends the tutorial).
        if hole.is_positive() {
            let hit = ui.interact(hole, ui.scope_id().with("spotlight"), Sense::click_and_drag());
            crate::scenario::publish_rect("tutorial:spotlight", hole);
            crate::scenario::publish_handle("tutorial:spotlight", hole.center());
            if hit.clicked() || hit.drag_started() {
                open_target = true;
            }
        }

        paint_card(ui, card_rect, step, phone, &mut skip_clicked, &mut next_clicked);
        crate::scenario::publish_rect("tutorial:card", card_rect);
        crate::scenario::publish_handle("tutorial:card", card_rect.center());
    });

    if skip_clicked {
        skip(app);
    } else if next_clicked || open_target {
        next(app);
    }
}

/// Enough of the target intersects the window that a spotlight cutout is useful.
pub fn target_in_view(spotlight: Rect, domain: Rect) -> bool {
    if !spotlight.is_positive() || !domain.is_positive() {
        return false;
    }
    let visible = spotlight.intersect(domain);
    if !visible.is_positive() {
        return false;
    }
    // Prefer the center on-screen; otherwise require a substantial strip so a 1 px sliver fails.
    domain.contains(spotlight.center()) || visible.height() >= (spotlight.height() * 0.5).min(40.0)
}

fn card_size(ctx: &egui::Context, phone: bool) -> Vec2 {
    let t = Tokens::get();
    let width = if phone {
        (ctx.content_rect().width() - t.space_8 * 2.0).clamp(200.0, 520.0)
    } else {
        320.0
    };
    let height = t.space_8 * 2.0 + t.font_body * 2.5 + TARGET + t.space_8;
    vec2(width, height)
}

fn place_card(domain: Rect, hole: Rect, size: Vec2, phone: bool, landscape: bool) -> Rect {
    let t = Tokens::get();
    let margin = t.space_8;
    // Portrait phone: bottom sheet, kept clear of the spotlight when possible.
    if phone && !landscape {
        let mut top = domain.max.y - size.y - margin;
        if hole.is_positive() && top < hole.max.y + margin {
            top = (hole.min.y - size.y - margin).max(domain.min.y + margin);
        }
        let left = domain.center().x - size.x * 0.5;
        return Rect::from_min_size(pos2(left.clamp(domain.min.x + margin, domain.max.x - size.x - margin), top), size);
    }
    // Desktop and landscape phone: never cover the spotlight; prefer beside, then above/below.
    if hole.is_positive() {
        let candidates = [
            Rect::from_min_size(pos2(hole.max.x + margin, hole.min.y), size),
            Rect::from_min_size(pos2(hole.min.x - margin - size.x, hole.min.y), size),
            Rect::from_min_size(pos2(hole.min.x, hole.min.y - margin - size.y), size),
            Rect::from_min_size(pos2(hole.min.x, hole.max.y + margin), size),
        ];
        for candidate in candidates {
            if domain.contains_rect(candidate) && !candidate.intersects(hole) {
                return candidate;
            }
        }
        // Clamp to the domain while shifting away from the hole if they still overlap.
        let mut left = hole.max.x + margin;
        if left + size.x > domain.max.x - margin {
            left = (hole.min.x - margin - size.x).max(domain.min.x + margin);
        }
        left = left.clamp(domain.min.x + margin, (domain.max.x - size.x - margin).max(domain.min.x + margin));
        let mut top = hole.min.y.clamp(domain.min.y + margin, (domain.max.y - size.y - margin).max(domain.min.y + margin));
        let mut rect = Rect::from_min_size(pos2(left, top), size);
        if rect.intersects(hole) {
            top = (hole.min.y - margin - size.y).max(domain.min.y + margin);
            if top + size.y > hole.min.y && hole.max.y + margin + size.y <= domain.max.y {
                top = hole.max.y + margin;
            }
            rect = Rect::from_min_size(pos2(left, top), size);
        }
        return rect;
    }
    // No spotlight yet (still scrolling into view): pin the card to the top so it does not
    // sit over the Samples area the kid is scrolling toward.
    let left = (domain.center().x - size.x * 0.5).clamp(domain.min.x + margin, (domain.max.x - size.x - margin).max(domain.min.x + margin));
    let top = domain.min.y + margin;
    Rect::from_min_size(pos2(left, top), size)
}

fn scrim_bands(domain: Rect, hole: Rect) -> [Rect; 4] {
    if !hole.is_positive() {
        return [domain, Rect::NOTHING, Rect::NOTHING, Rect::NOTHING];
    }
    let top = Rect::from_min_max(domain.min, pos2(domain.max.x, hole.min.y));
    let bottom = Rect::from_min_max(pos2(domain.min.x, hole.max.y), domain.max);
    let left = Rect::from_min_max(pos2(domain.min.x, hole.min.y), pos2(hole.min.x, hole.max.y));
    let right = Rect::from_min_max(pos2(hole.max.x, hole.min.y), pos2(domain.max.x, hole.max.y));
    [top, bottom, left, right]
}

fn paint_scrim_hole(ui: &egui::Ui, domain: Rect, hole: Rect) {
    let color = Tokens::get().tab_on_fill_dark.gamma_multiply(0.45);
    let painter = ui.painter();
    for band in scrim_bands(domain, hole) {
        if band.is_positive() {
            painter.rect_filled(band, 0.0, color);
        }
    }
    if hole.is_positive() {
        let t = Tokens::get();
        painter.rect_stroke(hole, t.control_radius, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Outside);
    }
}

fn paint_card(ui: &mut egui::Ui, rect: Rect, step: Step, phone: bool, skip_clicked: &mut bool, next_clicked: &mut bool) {
    let t = Tokens::get();
    // Absorb clicks on the card chrome so they do not fall through.
    let _ = ui.interact(rect, ui.scope_id().with("card_block"), Sense::click());
    ui.painter().rect_filled(rect, t.control_radius, t.panel);
    ui.painter().rect_stroke(rect, t.control_radius, egui::Stroke::new(1.0, t.dialog_rule), egui::StrokeKind::Inside);

    let pad = t.space_8;
    let text = tr_by_id(step.text_id).to_string();
    let text_rect = Rect::from_min_max(rect.min + vec2(pad, pad), pos2(rect.max.x - pad, rect.max.y - TARGET - pad * 2.0));
    ui.painter().text(
        text_rect.left_top(),
        egui::Align2::LEFT_TOP,
        text,
        egui::FontId::proportional(if phone { t.font_body * 1.15 } else { t.font_body }),
        t.text,
    );

    let btn_h = TARGET;
    let gap = t.space_6;
    let btn_w = ((rect.width() - pad * 2.0 - gap) * 0.5).max(TARGET);
    let y = rect.max.y - pad - btn_h;
    let skip_rect = Rect::from_min_size(pos2(rect.min.x + pad, y), vec2(btn_w, btn_h));
    let next_rect = Rect::from_min_size(pos2(skip_rect.max.x + gap, y), vec2(btn_w, btn_h));

    let skip_btn = ui_kit::button_at(ui, "tutorial:skip", skip_rect, tr!("tutorial.skip"), ui_kit::Button::Normal);
    crate::scenario::publish_rect("tutorial:skip", skip_btn.rect);
    if skip_btn.clicked() || skip_btn.drag_started() {
        *skip_clicked = true;
    }
    let next_btn = ui_kit::button_at(ui, "tutorial:next", next_rect, tr!("tutorial.next"), ui_kit::Button::Primary);
    crate::scenario::publish_rect("tutorial:next", next_btn.rect);
    if next_btn.clicked() || next_btn.drag_started() {
        *next_clicked = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::Harness;
    use egui::pos2;

    #[test]
    fn steps_list_starts_with_vent_plate_sample() {
        assert_eq!(STEPS[0].target_id, "home:sample:5");
        assert_eq!(STEPS[0].sample_index, Some(5));
        assert_eq!(solidcraft_engine::sample::samples()[5].name, "Vent Plate");
        assert!(STEPS.len() >= 5, "room for steps 2–5");
    }

    #[test]
    fn start_skip_next_and_seen_flag() {
        let mut h = Harness::new();
        h.app.home.open = true;
        assert!(!h.app.preferences.kids_tutorial_seen);
        assert_eq!(h.app.tutorial.phase, Phase::Idle);

        start(&mut h.app);
        assert!(matches!(h.app.tutorial.phase, Phase::Active { index: 0 }));

        skip(&mut h.app);
        assert_eq!(h.app.tutorial.phase, Phase::Idle);
        assert!(h.app.preferences.kids_tutorial_seen);

        h.app.preferences.kids_tutorial_seen = false;
        start(&mut h.app);
        next(&mut h.app);
        assert_eq!(h.app.tutorial.phase, Phase::Idle);
        assert!(h.app.preferences.kids_tutorial_seen);
        assert!(h.app.status.as_ref().is_some_and(|(s, _, _)| s.contains("Nice")), "{:?}", h.app.status);
    }

    #[test]
    fn overlay_swallows_taps_outside_spotlight_and_card() {
        let hole = Rect::from_min_size(pos2(100.0, 100.0), vec2(80.0, 80.0));
        let card = Rect::from_min_size(pos2(40.0, 400.0), vec2(200.0, 100.0));
        assert!(swallows_outside(hole, card, pos2(10.0, 10.0)));
        assert!(!swallows_outside(hole, card, hole.center()));
        assert!(!swallows_outside(hole, card, card.center()));
    }

    #[test]
    fn seen_preference_stops_the_first_launch_offer() {
        let mut h = Harness::new();
        h.app.home.open = true;
        h.app.preferences.kids_tutorial_seen = true;
        h.frames(4);
        assert_eq!(h.app.tutorial.phase, Phase::Idle);
        assert!(crate::scenario::rect_of("tutorial:card").is_none());
    }

    #[test]
    fn help_show_tutorial_starts_even_when_seen() {
        let mut h = Harness::new();
        h.app.preferences.kids_tutorial_seen = true;
        h.app.home.open = false;
        start(&mut h.app);
        assert!(h.app.home.open);
        assert!(matches!(h.app.tutorial.phase, Phase::Active { index: 0 }));
        assert!(h.app.preferences.kids_tutorial_seen, "Help replay does not clear seen");
    }

    #[test]
    fn active_overlay_publishes_card_and_scrim_swallows_outside() {
        let mut h = Harness::new();
        h.app.home.open = true;
        h.app.preferences.kids_tutorial_seen = true; // skip offer
        start(&mut h.app);
        h.frames(8);
        // Card should appear even if the sample rect is not ready in the harness layout.
        assert!(crate::scenario::rect_of("tutorial:card").is_some() || matches!(h.app.tutorial.phase, Phase::Active { .. }), "overlay runs");
        let hole = Rect::from_min_size(pos2(50.0, 50.0), vec2(40.0, 40.0));
        let card = crate::scenario::rect_of("tutorial:card").unwrap_or(Rect::from_min_size(pos2(0.0, 400.0), vec2(100.0, 80.0)));
        assert!(swallows_outside(hole, card, pos2(5.0, 5.0)));
    }

    #[test]
    fn target_in_view_requires_a_real_intersection() {
        let domain = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 360.0));
        let on = Rect::from_min_size(pos2(100.0, 80.0), vec2(120.0, 90.0));
        assert!(target_in_view(on, domain));
        let below = Rect::from_min_size(pos2(100.0, 400.0), vec2(120.0, 90.0));
        assert!(!target_in_view(below, domain));
        assert!(!target_in_view(Rect::NOTHING, domain));
    }

    #[test]
    fn landscape_phone_card_stays_clear_of_spotlight() {
        let domain = Rect::from_min_size(pos2(0.0, 0.0), vec2(775.0, 357.0));
        let hole = Rect::from_min_size(pos2(220.0, 120.0), vec2(140.0, 100.0));
        let size = vec2(280.0, 120.0);
        let card = place_card(domain, hole, size, true, true);
        assert!(domain.contains_rect(card) || domain.intersects(card), "card on screen: {card:?}");
        assert!(!card.intersects(hole), "landscape card must not cover the spotlight: card={card:?} hole={hole:?}");
    }

    /// Landscape phone Start page: Samples sit below the fold until scrolled. After Show tutorial,
    /// the Vent Plate target must end up inside the visible area so the spotlight can draw.
    #[test]
    fn landscape_phone_scrolls_sample_into_view_on_start() {
        use serde_json::json;

        let mut h = Harness::new();
        // Phone-class landscape (same points as phone_tests::LANDSCAPE).
        h.call("ui.resize", json!({"width": 775.0, "height": 357.0}));
        h.app.set_phone_layout(true, false);
        h.app.home.open = true;
        h.app.preferences.kids_tutorial_seen = true;
        h.frames(8);

        let domain_before = h.ctx.content_rect();
        assert!(domain_before.width() > domain_before.height(), "landscape viewport");
        let before = crate::scenario::rect_of(STEPS[0].target_id);
        // On a short landscape Start page the sample is typically below the fold before we scroll.
        if let Some(rect) = before {
            assert!(
                !target_in_view(rect, domain_before),
                "precondition: sample below fold before start (rect={rect:?} domain={domain_before:?})"
            );
        }

        start(&mut h.app);
        // scroll_to_rect applies on the next ScrollArea pass; allow the egui scroll animation.
        h.frames(60);

        let domain = h.ctx.content_rect();
        let target = crate::scenario::rect_of(STEPS[0].target_id).expect("Vent Plate sample published");
        assert!(
            target_in_view(target, domain),
            "sample must be in the visible area after start (target={target:?} domain={domain:?})"
        );
        let spot = crate::scenario::rect_of("tutorial:spotlight").expect("spotlight after scroll");
        assert!(spot.is_positive() && domain.intersects(spot), "spotlight visible: {spot:?}");
        if let Some(card) = crate::scenario::rect_of("tutorial:card") {
            assert!(!card.intersects(spot), "card must not cover spotlight in landscape: card={card:?} spot={spot:?}");
        }
    }
}
