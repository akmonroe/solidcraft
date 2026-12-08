//! The window's pointer events with the tool behind each, for the app's raw input stream
//! (`solidcraft_ui_egui::input_sources`, docs/input-sources.md). egui-winit makes egui's own
//! events from the same window events; this keeps what they drop: whether a touch is a finger or
//! a pen, a pen's pressure and tilt, a mouse's buttons. The tool comes from Android itself
//! (`MotionEvent.getToolType`, through SolidCraft's winit: `touch_reading`, `cursor_reading`).

use std::time::Instant;

use egui::Pos2;
use solidcraft_ui_egui::input_sources::{MAX_CONTACTS, Phase, PointerEvent, PointerFrame, Source, Tilt};
use winit::event::{ElementState, Force, MouseButton, TouchPhase, WindowEvent};
use winit::platform::android::{PointerReading, PointerTool, cursor_reading, touch_reading};

/// The cursor's id in the stream (a mouse, or a pen hovering); touches use Android's own ids.
const CURSOR: i64 = -1;

pub struct Pointers {
    frame: PointerFrame,
    start: Instant,
    cursor: Option<Pos2>,
    /// The mouse buttons held, as a web `buttons` bitmask.
    buttons: u16,
    /// The touches down now, first first: the first is the primary one.
    touches: Vec<u64>,
}

impl Default for Pointers {
    fn default() -> Self {
        Self { frame: PointerFrame::default(), start: Instant::now(), cursor: None, buttons: 0, touches: Vec::new() }
    }
}

/// The stream's source for an Android tool. A palm is a touch the device took for a palm; the
/// app's own palm rejection still decides what it does.
fn source(tool: PointerTool) -> Source {
    match tool {
        PointerTool::Finger | PointerTool::Palm => Source::Touch,
        PointerTool::Stylus => Source::Pen,
        PointerTool::Eraser => Source::Eraser,
        PointerTool::Mouse => Source::Mouse,
        PointerTool::Unknown => Source::Unknown,
    }
}

/// A touch's pressure, 0 to 1: Android reports it as a share of the most (winit's `Normalized`).
fn pressure(force: Force) -> f32 {
    let share = match force {
        Force::Normalized(share) => share,
        Force::Calibrated { force, max_possible_force, .. } if max_possible_force > 0.0 => force / max_possible_force,
        Force::Calibrated { .. } => 0.0,
    };
    share.clamp(0.0, 1.0) as f32
}

/// A pen's tilt as the stream has it: its altitude above the screen, and its azimuth from +x
/// toward +y (down the screen). Android's tilt is the angle away from upright, and a device
/// without the axis reports 0: only a tilt above 0 is a reading.
fn tilt(reading: &PointerReading) -> Tilt {
    let Some(tilt) = reading.tilt.filter(|t| *t > 0.0 && *t <= std::f32::consts::FRAC_PI_2) else { return Tilt::default() };
    let azimuth = reading.orientation.map(|o| (o - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU));
    Tilt { altitude: Some(std::f32::consts::FRAC_PI_2 - tilt), azimuth, ..Tilt::default() }
}

/// A mouse button's bit in a web `buttons` bitmask and its web `button` number.
fn button_bits(button: MouseButton) -> Option<(u16, u8)> {
    Some(match button {
        MouseButton::Left => (1, 0),
        MouseButton::Right => (2, 2),
        MouseButton::Middle => (4, 1),
        MouseButton::Back => (8, 3),
        MouseButton::Forward => (16, 4),
        MouseButton::Other(_) => return None,
    })
}

/// Physical pixels to points; `None` for a scale or position that is not a usable number.
fn points(x: f64, y: f64, pixels_per_point: f32) -> Option<Pos2> {
    let pos = egui::pos2(x as f32, y as f32) / pixels_per_point;
    (pixels_per_point.is_finite() && pixels_per_point > 0.0 && pos.is_finite()).then_some(pos)
}

impl Pointers {
    /// Note one window event.
    pub fn note(&mut self, event: &WindowEvent, pixels_per_point: f32) {
        let time = self.start.elapsed().as_secs_f64();
        let cursor_source = || cursor_reading().map_or(Source::Unknown, |r| source(r.tool));
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let Some(pos) = points(position.x, position.y, pixels_per_point) else { return };
                self.cursor = Some(pos);
                let mut e = PointerEvent::new(cursor_source(), CURSOR, Phase::Move, pos, time);
                e.buttons = self.buttons;
                if let Some(reading) = cursor_reading() {
                    e.sample.tilt = tilt(&reading);
                }
                self.frame.push(e);
            }
            WindowEvent::CursorEntered { .. } | WindowEvent::CursorLeft { .. } => {
                let phase = if matches!(event, WindowEvent::CursorEntered { .. }) { Phase::Enter } else { Phase::Leave };
                if let Some(pos) = self.cursor {
                    self.frame.push(PointerEvent { buttons: self.buttons, ..PointerEvent::new(cursor_source(), CURSOR, phase, pos, time) });
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let bits = button_bits(*button);
                let pressed = *state == ElementState::Pressed;
                if let Some((bit, _)) = bits {
                    if pressed {
                        self.buttons |= bit;
                    } else {
                        self.buttons &= !bit;
                    }
                }
                let Some(pos) = self.cursor else { return };
                let phase = if pressed { Phase::Down } else { Phase::Up };
                let e = PointerEvent {
                    buttons: self.buttons,
                    button: bits.map(|(_, n)| n),
                    ..PointerEvent::new(cursor_source(), CURSOR, phase, pos, time)
                };
                self.frame.push(e);
            }
            WindowEvent::Touch(touch) => {
                let Some(pos) = points(touch.location.x, touch.location.y, pixels_per_point) else { return };
                let reading = touch_reading(touch.id).unwrap_or_default();
                let source = source(reading.tool);
                let phase = match touch.phase {
                    TouchPhase::Started => Phase::Down,
                    TouchPhase::Moved => Phase::Move,
                    TouchPhase::Ended => Phase::Up,
                    TouchPhase::Cancelled => Phase::Cancel,
                };
                if phase == Phase::Down && !self.touches.contains(&touch.id) && self.touches.len() < MAX_CONTACTS {
                    self.touches.push(touch.id);
                }
                let is_primary = self.touches.first() == Some(&touch.id);
                if matches!(phase, Phase::Up | Phase::Cancel) {
                    self.touches.retain(|t| *t != touch.id);
                }
                if matches!(source, Source::Pen | Source::Eraser) {
                    self.frame.note_touch_source(egui::TouchId::from(touch.id), source);
                }
                let id = i64::from_ne_bytes(touch.id.to_ne_bytes());
                let mut e = PointerEvent::new(source, id, phase, pos, time);
                e.is_primary = is_primary;
                let down = u16::from(matches!(phase, Phase::Down | Phase::Move));
                // A pen's eraser end, or its eraser held, is the eraser bit (32), as on the web.
                e.buttons = if source == Source::Eraser { down * 32 } else { down };
                e.button = matches!(phase, Phase::Down | Phase::Up).then_some(if source == Source::Eraser { 5 } else { 0 });
                e.sample.pressure = touch.force.map(pressure);
                e.sample.tilt = tilt(&reading);
                self.frame.push(e);
            }
            WindowEvent::Focused(false) => {
                self.buttons = 0;
                self.touches.clear();
                self.frame.lost = true;
            }
            _ => {}
        }
    }

    /// The events since the last frame, once.
    pub fn take(&mut self) -> PointerFrame {
        std::mem::take(&mut self.frame)
    }
}
