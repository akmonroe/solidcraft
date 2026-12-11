//! What covers the edges of the screen: the system bars, a display cutout and the on-screen
//! keyboard, as the Activity reports them (in pixels) and as egui's safe area takes them (in
//! points). The app draws across the whole window and lays itself out inside the safe area
//! (`egui::Context::content_rect`), so nothing is under a bar, and a field being typed in is above
//! the keyboard.

use serde::Deserialize;

/// The window's insets in pixels: system bars and cutout on each side, and the keyboard's height
/// from the bottom (0 while it is hidden).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Insets {
    #[serde(default)]
    pub left: f32,
    #[serde(default)]
    pub top: f32,
    #[serde(default)]
    pub right: f32,
    #[serde(default)]
    pub bottom: f32,
    #[serde(default)]
    pub keyboard: f32,
}

/// The most of the window's height the keyboard may take from the layout: on a short window (a
/// phone in landscape) the app keeps a usable strip above it.
const MAX_KEYBOARD_SHARE: f32 = 0.6;

impl Insets {
    /// The safe area in points for a window `height_px` pixels tall at `pixels_per_point`. A
    /// reading that is not a usable number counts as 0; the keyboard covers at most
    /// [`MAX_KEYBOARD_SHARE`] of the window when the height is known. When it is not yet known
    /// (a first frame before the surface size arrives), the keyboard height is still honoured so
    /// the prompt is not left under the IME for that frame.
    pub fn safe_area(&self, pixels_per_point: f32, height_px: f32) -> egui::SafeAreaInsets {
        let usable = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let scale = if pixels_per_point.is_finite() && pixels_per_point > 0.0 { pixels_per_point } else { 1.0 };
        let keyboard = usable(self.keyboard);
        let bars = usable(self.bottom);
        let bottom = if height_px.is_finite() && height_px > 0.0 {
            bars.max(keyboard.min(height_px * MAX_KEYBOARD_SHARE))
        } else {
            bars.max(keyboard)
        };
        egui::SafeAreaInsets(egui::epaint::MarginF32 {
            left: usable(self.left) / scale,
            right: usable(self.right) / scale,
            top: usable(self.top) / scale,
            bottom: bottom / scale,
        })
    }

    /// Whether the keyboard is up.
    pub fn keyboard_up(&self) -> bool {
        self.keyboard.is_finite() && self.keyboard > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_and_the_keyboard_become_points_of_safe_area() {
        let insets: Insets = serde_json::from_str(r#"{"left":0,"top":48,"right":96,"bottom":72,"keyboard":0}"#).unwrap();
        let area = insets.safe_area(2.0, 1320.0).0;
        assert_eq!((area.left, area.top, area.right, area.bottom), (0.0, 24.0, 48.0, 36.0));
        let typing = Insets { keyboard: 600.0, ..insets };
        assert!(typing.keyboard_up());
        assert_eq!(typing.safe_area(2.0, 1320.0).0.bottom, 300.0, "the keyboard is above the navigation bar");
    }

    #[test]
    fn hostile_readings_count_as_nothing_and_the_keyboard_leaves_room() {
        let insets = Insets { left: f32::NAN, top: -5.0, right: f32::INFINITY, bottom: 10.0, keyboard: 5000.0 };
        let area = insets.safe_area(0.0, 1000.0).0;
        assert_eq!((area.left, area.top, area.right), (0.0, 0.0, 0.0));
        assert_eq!(area.bottom, 600.0, "at most 60% of the window, at a scale of 1 for an unusable one");
        let partial: Insets = serde_json::from_str(r#"{"top":10}"#).unwrap();
        assert_eq!(partial, Insets { top: 10.0, ..Insets::default() });
    }

    #[test]
    fn unknown_window_height_still_honours_the_keyboard() {
        let insets = Insets { bottom: 72.0, keyboard: 600.0, ..Insets::default() };
        assert_eq!(insets.safe_area(2.0, 0.0).0.bottom, 300.0);
        assert_eq!(insets.safe_area(2.0, f32::NAN).0.bottom, 300.0);
    }
}
