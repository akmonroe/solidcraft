//! The on-screen keyboard: what it types, as egui events, and when it shows.
//!
//! The Activity's text view takes the keyboard's input (`android/java`, `TextInput`) and hands it
//! over as [`Typed`] events: committed text, the text being composed and the keys the keyboard
//! sends as edits. Hardware keys don't come this way: they reach winit's key events directly.
//!
//! When it shows is the app's to say, as on the web: egui's text-input request, which the shared
//! UI holds back from a field a finger or a pen hasn't tapped and while a value field's number pad
//! is up (`solidcraft_ui_egui::touch_keyboard`). [`Visibility`] follows that request.

use serde::Deserialize;

/// One thing the keyboard typed, as the Activity reports it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Typed {
    /// Text to insert where the cursor is.
    Commit { text: String },
    /// Text being composed (a word before the keyboard settles on it), shown in place.
    Compose { text: String },
    /// The keyboard's own edits: `backspace`, `delete`, `enter`, `left`, `right`, `home`, `end`,
    /// `tab`.
    Key { key: String },
}

/// Bounds a keyboard's commits: no single commit may flood a field.
const MAX_COMMIT: usize = 4096;

/// The egui events for what the keyboard typed, with the modifier keys held now. `composing`
/// says whether text is being composed (shown in place), and is updated.
pub fn events(typed: Typed, modifiers: egui::Modifiers, composing: &mut bool) -> Vec<egui::Event> {
    let mut out = Vec::new();
    match typed {
        Typed::Commit { text } => {
            let text: String = text.chars().filter(|c| !c.is_control() || *c == '\n').take(MAX_COMMIT).collect();
            if *composing {
                out.push(egui::Event::Ime(egui::ImeEvent::Commit(text)));
                *composing = false;
            } else {
                // A line break is the Enter key: a one-line field confirms with it.
                for (i, line) in text.split('\n').enumerate() {
                    if i > 0 {
                        out.extend(key(egui::Key::Enter, modifiers));
                    }
                    if !line.is_empty() {
                        out.push(egui::Event::Text(line.to_string()));
                    }
                }
            }
        }
        Typed::Compose { text } => {
            let text: String = text.chars().filter(|c| !c.is_control()).take(MAX_COMMIT).collect();
            *composing = !text.is_empty();
            out.push(egui::Event::Ime(egui::ImeEvent::Preedit { text, active_range_chars: None }));
        }
        Typed::Key { key: name } => {
            let pressed = match name.as_str() {
                "backspace" => Some(egui::Key::Backspace),
                "delete" => Some(egui::Key::Delete),
                "enter" => Some(egui::Key::Enter),
                "left" => Some(egui::Key::ArrowLeft),
                "right" => Some(egui::Key::ArrowRight),
                "home" => Some(egui::Key::Home),
                "end" => Some(egui::Key::End),
                "tab" => Some(egui::Key::Tab),
                _ => None,
            };
            if let Some(k) = pressed {
                out.extend(key(k, modifiers));
            }
        }
    }
    out
}

/// A key pressed and released.
fn key(key: egui::Key, modifiers: egui::Modifiers) -> [egui::Event; 2] {
    let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    [event(true), event(false)]
}

/// Whether the keyboard should be up, from frame to frame: as the app asks, except that a request
/// that stops for a moment (the focus going from one field to the next) keeps it up, and once the
/// user closes it while a field still asks, it stays closed until that field is tapped again.
#[derive(Debug, Default)]
pub struct Visibility {
    shown: bool,
    /// When a field last asked for the keyboard (seconds).
    asked: Option<f64>,
    /// The user closed the keyboard while a field was asking for it.
    dismissed: bool,
    /// Where the pointer went down or up lately, and when (seconds): the field may take the
    /// request a frame after its tap.
    recent: Vec<(egui::Pos2, f64)>,
}

/// How far around a field a tap still counts as on it (points): a fingertip is wider than a
/// field's border.
const TAP_SLOP: f32 = 8.0;
/// How long a press or release counts toward the field that asks next.
const TAP_WINDOW: f64 = 0.75;
/// How long the keyboard stays up after the last request: the focus moving between fields leaves
/// a frame or two without one.
pub const GAP: f64 = 0.25;

impl Visibility {
    /// This frame at `now` (seconds): the field asking for the keyboard (`field`: its rect, `None`
    /// when none asks), and where the pointer went down or up. Returns `Some(show)` when the
    /// keyboard should change.
    pub fn frame(&mut self, field: Option<egui::Rect>, taps: &[egui::Pos2], now: f64) -> Option<bool> {
        self.recent.retain(|(_, at)| now - *at <= TAP_WINDOW && *at <= now);
        self.recent.extend(taps.iter().map(|p| (*p, now)));
        self.recent.truncate(16);
        let want = match field {
            Some(rect) => {
                self.asked = Some(now);
                if self.recent.iter().any(|(p, _)| rect.expand(TAP_SLOP).contains(*p)) {
                    self.dismissed = false;
                }
                !self.dismissed
            }
            None => {
                let asking = self.asking(now);
                if !asking {
                    self.dismissed = false;
                }
                self.shown && asking
            }
        };
        (want != self.shown).then(|| {
            self.shown = want;
            want
        })
    }

    fn asking(&self, now: f64) -> bool {
        self.asked.is_some_and(|at| now >= at && now - at < GAP)
    }

    /// The keyboard went away by itself (the user closed it): it stays away until the field
    /// asking for it is tapped, or the request ends.
    pub fn closed(&mut self) {
        if self.shown {
            self.shown = false;
            self.dismissed = true;
            self.recent.clear();
        }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Whether the keyboard is up on a request that has stopped: a frame after [`GAP`] puts it away.
    pub fn going(&self, field: Option<egui::Rect>) -> bool {
        self.shown && field.is_none()
    }
}

/// Where the pointer went down or up this frame: mouse-style presses and touches.
pub fn taps(events: &[egui::Event]) -> Vec<egui::Pos2> {
    events
        .iter()
        .filter_map(|e| match e {
            egui::Event::PointerButton { pos, .. } => Some(*pos),
            egui::Event::Touch { pos, phase: egui::TouchPhase::Start | egui::TouchPhase::End, .. } => Some(*pos),
            _ => None,
        })
        .filter(|p| p.is_finite())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Typed {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn committed_text_types_and_a_line_break_is_enter() {
        let mut composing = false;
        let typed = events(parse(r#"{"kind":"commit","text":"12.5"}"#), egui::Modifiers::NONE, &mut composing);
        assert_eq!(typed, vec![egui::Event::Text("12.5".into())]);
        let typed = events(Typed::Commit { text: "a\nb".into() }, egui::Modifiers::NONE, &mut composing);
        assert!(
            matches!(typed.as_slice(), [egui::Event::Text(a), egui::Event::Key { key: egui::Key::Enter, pressed: true, .. }, egui::Event::Key { pressed: false, .. }, egui::Event::Text(b)] if a == "a" && b == "b")
        );
        let typed = events(Typed::Commit { text: "x\u{7}y".into() }, egui::Modifiers::NONE, &mut composing);
        assert_eq!(typed, vec![egui::Event::Text("xy".into())], "control characters are dropped");
    }

    #[test]
    fn composed_text_is_shown_in_place_until_committed() {
        let mut composing = false;
        let typed = events(Typed::Compose { text: "wo".into() }, egui::Modifiers::NONE, &mut composing);
        assert_eq!(typed, vec![egui::Event::Ime(egui::ImeEvent::Preedit { text: "wo".into(), active_range_chars: None })]);
        assert!(composing);
        let typed = events(Typed::Commit { text: "word".into() }, egui::Modifiers::NONE, &mut composing);
        assert_eq!(typed, vec![egui::Event::Ime(egui::ImeEvent::Commit("word".into()))]);
        assert!(!composing);
    }

    #[test]
    fn keyboard_edits_are_key_presses_and_unknown_ones_nothing() {
        let mut composing = false;
        let typed = events(parse(r#"{"kind":"key","key":"backspace"}"#), egui::Modifiers::NONE, &mut composing);
        assert!(matches!(
            typed.as_slice(),
            [egui::Event::Key { key: egui::Key::Backspace, pressed: true, .. }, egui::Event::Key { key: egui::Key::Backspace, pressed: false, .. }]
        ));
        assert!(events(Typed::Key { key: "launch".into() }, egui::Modifiers::NONE, &mut composing).is_empty());
    }

    #[test]
    fn the_keyboard_follows_the_request_and_outlasts_a_moment_without_one() {
        let field = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(80.0, 24.0));
        let mut v = Visibility::default();
        assert_eq!(v.frame(None, &[], 0.0), None, "no field asks");
        assert_eq!(v.frame(Some(field), &[], 0.1), Some(true), "a field asks (the shared UI held it back until it was tapped)");
        assert_eq!(v.frame(Some(field.translate(egui::vec2(0.0, 40.0))), &[], 0.2), None, "another field asks: it stays up");
        assert_eq!(v.frame(None, &[], 0.3), None, "the focus between two fields");
        assert!(v.going(None));
        assert_eq!(v.frame(Some(field), &[], 0.35), None);
        assert_eq!(v.frame(None, &[], 0.4), None);
        assert_eq!(v.frame(None, &[], 0.4 + GAP), Some(false), "nothing has asked for a while: it goes");
        assert!(!v.going(None));
    }

    #[test]
    fn a_keyboard_the_user_closed_stays_closed_until_the_field_is_tapped() {
        let field = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(80.0, 24.0));
        let mut v = Visibility::default();
        v.frame(Some(field), &[], 0.0);
        v.closed();
        assert!(!v.shown());
        assert_eq!(v.frame(Some(field), &[], 0.1), None, "closed by the user while the field still asks");
        assert_eq!(v.frame(Some(field), &[egui::pos2(400.0, 400.0)], 0.2), None, "a tap elsewhere is not on the field");
        assert_eq!(v.frame(Some(field), &[egui::pos2(104.0, 128.0)], 0.3), Some(true), "a tap on the field, within a fingertip");
        v.closed();
        assert_eq!(v.frame(Some(field), &[], 0.35), None, "the tap before the close does not bring it back");
        assert_eq!(v.frame(None, &[egui::pos2(110.0, 110.0)], 0.4), None, "pressed before the field asks again");
        assert_eq!(v.frame(Some(field), &[], 0.45), Some(true), "the tap a frame before counts");
        v.closed();
        v.frame(None, &[], 0.5);
        assert_eq!(v.frame(None, &[], 0.5 + GAP), None);
        assert_eq!(v.frame(Some(field), &[], 3.0), Some(true), "a new request after none: the keyboard comes back");
        let mut fresh = Visibility::default();
        fresh.closed();
        assert_eq!(fresh.frame(Some(field), &[], 0.0), Some(true), "closing a keyboard that was not up changes nothing");
    }

    #[test]
    fn taps_are_where_pointers_went_down_or_up() {
        let events = [
            egui::Event::PointerButton {
                pos: egui::pos2(1.0, 2.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: egui::pos2(3.0, 4.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(1),
                phase: egui::TouchPhase::Start,
                pos: egui::pos2(5.0, 6.0),
                force: None,
            },
            egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(1),
                phase: egui::TouchPhase::Move,
                pos: egui::pos2(7.0, 8.0),
                force: None,
            },
            egui::Event::PointerMoved(egui::pos2(f32::NAN, 0.0)),
        ];
        assert_eq!(taps(&events), vec![egui::pos2(1.0, 2.0), egui::pos2(3.0, 4.0), egui::pos2(5.0, 6.0)]);
    }
}
