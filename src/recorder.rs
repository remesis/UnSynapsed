//! Focused editor events and explicitly selected game controls. Never install
//! a keyboard hook or write unfinished recordings to disk.
pub(crate) mod game;
#[cfg(windows)]
pub(crate) mod windows;
use crate::bindings::{Step, key_id};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};

const LIMIT: usize = 8192;

/// Absolute events can be stored onboard. Foreground and start-point events
/// retain their reference frame for the local player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Movement {
    #[default]
    Off,
    Screen,
    Foreground,
    StartPoint,
    Window,
}

impl Movement {
    fn area(self, input: &egui::InputState) -> Option<egui::Rect> {
        match self {
            Self::Off => None,
            Self::Window | Self::Foreground | Self::StartPoint => Some(input.viewport_rect()),
            Self::Screen => {
                let viewport = input.viewport();
                let origin = viewport.inner_rect?.min;
                Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO - origin.to_vec2(),
                    viewport.monitor_size?,
                ))
            }
        }
    }

    pub fn available(self, input: &egui::InputState) -> bool {
        self == Self::Off
            || self
                .area(input)
                .is_some_and(|area| area.is_finite() && area.intersects(input.viewport_rect()))
    }
}

fn cursor(area: egui::Rect, pos: egui::Pos2) -> Option<Step> {
    // A monitor to the left of the primary display can have negative
    // coordinates. Never wrap them into large positive cursor jumps.
    if !area.is_positive() || !area.is_finite() || !area.contains(pos) {
        return None;
    }
    let point = (pos - area.min) / area.size();
    let scale = |n: f32| (n * f32::from(u16::MAX)).round() as u16;
    Some(Step::Cursor(scale(point.x), scale(point.y)))
}

pub(crate) fn usage(key: Key) -> Option<u8> {
    // egui spells these differently from our USB usage table.
    match key {
        Key::PageUp => key_id("Page Up"),
        Key::PageDown => key_id("Page Down"),
        Key::Minus => key_id("-"),
        Key::Quote => key_id("'"),
        _ => key_id(key.name()).or_else(|| key_id(key.symbol_or_name())),
    }
}

/// The native egui backend converts the press of a clipboard shortcut
/// into an edit command. Translate just that command, never its contents.
/// Ignore menu-driven paste when there is no physical modifier.
pub(crate) fn edit_key(event: &Event, m: Modifiers) -> Option<Key> {
    match event {
        Event::Copy if m.command || m.ctrl || m.mac_cmd => Some(Key::C),
        Event::Paste(_) if m.command || m.ctrl || m.mac_cmd => Some(Key::V),
        Event::Cut if m.command || m.ctrl || m.mac_cmd => Some(Key::X),
        Event::Paste(_) if cfg!(windows) && m.shift => Some(Key::Insert),
        Event::Cut if cfg!(windows) && m.shift => Some(Key::Delete),
        _ => None,
    }
}

fn recording_events(i: &egui::InputState) -> Vec<Event> {
    let mut mods = i.modifiers;
    i.events
        .iter()
        .filter_map(|e| {
            match e {
                Event::ModifiersChanged(m) | Event::Key { modifiers: m, .. } => mods = *m,
                Event::Text(_) => return None,
                Event::Copy | Event::Paste(_) | Event::Cut => {
                    return Some(Event::Key {
                        key: edit_key(e, mods)?,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: mods,
                    });
                }
                _ => {}
            }
            Some(e.clone())
        })
        .collect()
}

pub(crate) fn modifier_bits(m: Modifiers) -> u8 {
    u8::from(m.ctrl)
        | (u8::from(m.shift) << 1)
        | (u8::from(m.alt) << 2)
        | (u8::from(m.mac_cmd) << 3)
}

enum Input {
    Key {
        code: u8,
        pressed: bool,
        mods: u8,
    },
    Modifiers(u8),
    Pointer(Event),
    #[cfg(windows)]
    StopShortcut(u8),
}

fn editor_events(events: Vec<Event>) -> Vec<Input> {
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        match event {
            Event::Key {
                key,
                physical_key,
                pressed,
                modifiers,
                repeat: false,
            } => {
                let mods = modifier_bits(modifiers);
                if let Some(code) = usage(physical_key.unwrap_or(key)) {
                    out.push(Input::Key {
                        code,
                        pressed,
                        mods,
                    });
                } else {
                    out.push(Input::Modifiers(mods));
                }
            }
            Event::ModifiersChanged(m) | Event::Key { modifiers: m, .. } => {
                out.push(Input::Modifiers(modifier_bits(m)))
            }
            Event::PointerButton { modifiers: m, .. } | Event::MouseWheel { modifiers: m, .. } => {
                out.push(Input::Modifiers(modifier_bits(m)));
                out.push(Input::Pointer(event));
            }
            Event::PointerMoved(_) => out.push(Input::Pointer(event)),
            _ => {}
        }
    }
    out
}

#[derive(Default)]
pub struct Recorder {
    shortcut: Option<crate::hotkeys::Chord>,
    take_start: usize,
    ignore_mods: u8,
    last_ms: Option<u64>,
    now_ms: u64,
    down: Vec<u8>,
    buttons: u8,
    motion_ms: Option<u64>,
    origin: Option<egui::Pos2>,
    timing: usize,
}

impl Recorder {
    pub fn new(timing: usize) -> Self {
        Self {
            timing,
            ..Self::default()
        }
    }

    pub fn with_shortcut(
        mut self,
        key: Option<crate::hotkeys::Chord>,
        at: usize,
        triggered: bool,
    ) -> Self {
        self.shortcut = key;
        self.take_start = at;
        if triggered {
            self.ignore_mods = key.map_or(0, |k| k.mods);
        }
        self
    }
    pub(crate) fn shortcut(&self) -> Option<crate::hotkeys::Chord> {
        self.shortcut
    }
    // If the shortcut chord arrived across several frames, only erase
    // trailing modifier presses that haven't contributed to a recorded action.
    fn finish_shortcut(&mut self, steps: &mut Vec<Step>, mods: u8) -> bool {
        while steps.len() > self.take_start {
            let Some(&Step::Down(code @ 224..=231)) = steps.last() else {
                break;
            };
            if mods & (1 << (code - 224)) == 0 {
                break;
            }
            steps.pop();
            self.down.retain(|k| *k != code);
            if steps.len() > self.take_start && matches!(steps.last(), Some(Step::Delay(_))) {
                steps.pop();
            }
        }
        self.stop(steps)
    }

    // Reserve space to release every held input, even in a very large frame.
    // Fixed/random timing will replace placeholders when the take is finished.
    fn push(&mut self, steps: &mut Vec<Step>, step: Step) -> bool {
        let inside_path = steps
            .last()
            .is_some_and(|a| crate::bindings::motion::parallel(a, &step));
        let wait = self
            .last_ms
            .and_then(|at| match if inside_path { 0 } else { self.timing } {
                1 | 2 => Some(0),
                3 => None,
                _ => {
                    let ms = self.now_ms.saturating_sub(at).min(60000) as u32;
                    (ms > 0).then_some(ms)
                }
            });
        let mut releases = self.down.len() + usize::from(self.buttons != 0);
        match step {
            Step::Down(_) => releases += 1,
            Step::Up(_) => releases -= 1,
            Step::Buttons(mask) => releases = self.down.len() + usize::from(mask != 0),
            _ => {}
        }
        let reserve = if self.timing == 3 {
            releases
        } else {
            2 * releases
        };
        if steps.len() + usize::from(wait.is_some()) + 1 + reserve > LIMIT {
            return false;
        }
        if let Some(ms) = wait {
            steps.push(Step::Delay(ms));
        }
        steps.push(step);
        self.last_ms = Some(self.now_ms);
        true
    }
    fn key(&mut self, k: u8, pressed: bool, steps: &mut Vec<Step>) -> bool {
        if pressed == self.down.contains(&k) {
            return true;
        }
        if !self.push(steps, if pressed { Step::Down(k) } else { Step::Up(k) }) {
            return false;
        }
        if pressed {
            self.down.push(k);
        } else {
            self.down.retain(|&v| v != k);
        }
        true
    }
    fn modifiers(&mut self, mask: u8, steps: &mut Vec<Step>) -> bool {
        // The recording hotkey is side-independent. Preserve the exact side
        // for every other modifier in the recorded timeline.
        self.ignore_mods &= mask | (mask >> 4);
        let ignored = self.ignore_mods | (self.ignore_mods << 4);
        (0..8).all(|i| self.key(224 + i, (mask & !ignored) & (1 << i) != 0, steps))
    }
    pub(crate) fn stop(&mut self, steps: &mut Vec<Step>) -> bool {
        while let Some(&k) = self.down.last() {
            // Capacity was reserved when we accepted the original press.
            if !self.key(k, false, steps) {
                break;
            }
        }
        if self.buttons != 0 {
            self.push(steps, Step::Buttons(0));
            self.buttons = 0;
        }
        false
    }

    fn moved(
        &mut self,
        steps: &mut Vec<Step>,
        tracking: Movement,
        area: Option<egui::Rect>,
        pos: egui::Pos2,
        scale: f32,
    ) -> bool {
        let Some(Step::Cursor(x, y)) = area.and_then(|bounds| cursor(bounds, pos)) else {
            return true;
        };
        let origin = *self.origin.get_or_insert(pos);
        if self
            .motion_ms
            .is_some_and(|at| self.now_ms.saturating_sub(at) < 16)
        {
            return true;
        }
        self.motion_ms = Some(self.now_ms);
        let step = match tracking {
            Movement::Off => return true,
            Movement::Foreground => Step::Foreground(x, y),
            Movement::StartPoint => {
                let delta = (pos - origin) * scale;
                Step::Offset(delta.x.round() as i32, delta.y.round() as i32)
            }
            _ => Step::Cursor(x, y),
        };
        self.push(steps, step)
    }

    pub fn capture(
        &mut self,
        ctx: &egui::Context,
        steps: &mut Vec<Step>,
        tracking: Movement,
    ) -> bool {
        let (events, focus, mods, time, area) = ctx.input(|i| {
            (
                recording_events(i),
                i.focused,
                i.modifiers,
                i.time,
                tracking.area(i),
            )
        });
        self.now_ms = (time * 1000.).round() as u64;
        if !focus || steps.len() >= LIMIT || events.contains(&Event::WindowFocused(false)) {
            return self.stop(steps);
        }
        let fallback = |events| (editor_events(events), modifier_bits(mods));
        #[cfg(windows)]
        let (events, mods) = match windows::recording(ctx) {
            Some(batch) if batch.overflow => return self.stop(steps),
            Some(batch) => batch.interleave(events, self.shortcut),
            None => fallback(events),
        };
        #[cfg(not(windows))]
        let (events, mods) = fallback(events);
        for e in events {
            let e = match e {
                Input::Key {
                    code,
                    pressed,
                    mods,
                } => {
                    if pressed
                        && self.shortcut.is_some_and(|hotkey| {
                            code == hotkey.usage && ((mods & 15) | (mods >> 4)) == hotkey.mods
                        })
                    {
                        return self.finish_shortcut(steps, mods);
                    }
                    if (code == 41 && pressed)
                        || !self.modifiers(mods, steps)
                        || !self.key(code, pressed, steps)
                    {
                        return self.stop(steps);
                    }
                    continue;
                }
                Input::Modifiers(mask) => {
                    if !self.modifiers(mask, steps) {
                        return self.stop(steps);
                    }
                    continue;
                }
                #[cfg(windows)]
                Input::StopShortcut(mask) => return self.finish_shortcut(steps, mask),
                Input::Pointer(e) => e,
            };
            let accepted = match e {
                Event::PointerMoved(pos) => {
                    self.moved(steps, tracking, area, pos, ctx.pixels_per_point())
                }
                Event::PointerButton {
                    button, pressed, ..
                } => {
                    let bit = match button {
                        PointerButton::Primary => 1,
                        PointerButton::Secondary => 2,
                        PointerButton::Middle => 4,
                        PointerButton::Extra1 => 8,
                        PointerButton::Extra2 => 16,
                    };
                    let mask = if pressed {
                        self.buttons | bit
                    } else {
                        self.buttons & !bit
                    };
                    if mask == self.buttons {
                        continue;
                    }
                    if !self.push(steps, Step::Buttons(mask)) {
                        return self.stop(steps);
                    }
                    self.buttons = mask;
                    true
                }
                Event::MouseWheel { delta, .. } => {
                    (delta.y == 0. || self.push(steps, Step::Wheel(delta.y > 0.)))
                        && (delta.x == 0. || self.push(steps, Step::HorizontalWheel(delta.x < 0.)))
                }
                _ => true,
            };
            if !accepted || steps.len() >= LIMIT {
                return self.stop(steps);
            }
        }
        if !self.modifiers(mods, steps) {
            return self.stop(steps);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{Sequence, Step::*};

    #[test]
    fn capture_areas_encode_only_absolute_cursor_positions() {
        use egui::{Rect, pos2, vec2};
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(800., 600.))),
            events: vec![Event::PointerMoved(pos2(400., 300.))],
            ..Default::default()
        };
        let info = raw.viewports.get_mut(&raw.viewport_id).unwrap();
        info.monitor_size = Some(vec2(1600., 1200.));
        info.inner_rect = Some(Rect::from_min_size(pos2(800., 0.), vec2(800., 600.)));
        crate::ui::offscreen_frame(&ctx, raw, |ui| {
            for (mode, expected) in [
                (Movement::Off, vec![]),
                (Movement::Window, vec![Cursor(32768, 32768)]),
                (Movement::Foreground, vec![Foreground(32768, 32768)]),
                (Movement::StartPoint, vec![Offset(0, 0)]),
                (Movement::Screen, vec![Cursor(49151, 16384)]),
            ] {
                let mut steps = vec![];
                assert!(Recorder::default().capture(ui.ctx(), &mut steps, mode));
                assert_eq!(steps, expected);
            }
        });
        let area = Rect::from_min_size(pos2(0., 0.), vec2(100., 80.));
        assert_eq!(cursor(area, area.min), Some(Cursor(0, 0)));
        assert_eq!(cursor(area, area.max), Some(Cursor(u16::MAX, u16::MAX)));
        assert!(cursor(area, pos2(-1., 10.)).is_none());
        assert!(cursor(Rect::ZERO, pos2(0., 0.)).is_none());
    }
    #[test]
    fn offsets_refer_to_the_first_position_even_after_throttling() {
        let mut r = Recorder::new(3);
        let mut steps = vec![];
        let area = Some(egui::Rect::from_min_max(
            egui::Pos2::ZERO,
            egui::pos2(100., 100.),
        ));
        for (ms, x) in [(0, 32.), (5, 89.), (16, 12.), (33, 42.)] {
            r.now_ms = ms;
            assert!(r.moved(
                &mut steps,
                Movement::StartPoint,
                area,
                egui::pos2(x, 20.),
                1.5
            ));
        }
        // No Delay controls the spacing between actions. A recorded
        // movement keeps the elapsed time between its sampled points.
        assert_eq!(
            steps,
            [
                Offset(0, 0),
                Delay(16),
                Offset(-30, 0),
                Delay(17),
                Offset(15, 0)
            ]
        );
    }
    fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }
    fn click(pressed: bool) -> Event {
        Event::PointerButton {
            pos: egui::Pos2::ZERO,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }
    fn frame(
        recorder: &mut Recorder,
        steps: &mut Vec<Step>,
        events: Vec<Event>,
        time: f64,
    ) -> bool {
        let ctx = egui::Context::default();
        let mut running = true;
        crate::ui::offscreen_frame(
            &ctx,
            egui::RawInput {
                events,
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                running = recorder.capture(ui.ctx(), steps, Movement::Off);
            },
        );
        running
    }
    #[test]
    fn record_hotkey_never_becomes_a_recorded_action() {
        let chord = crate::hotkeys::Chord { usage: 59, mods: 1 };
        let mut steps = vec![Delay(44)];
        let mut rec = Recorder::new(0).with_shortcut(Some(chord), steps.len(), true);
        assert!(rec.modifiers(1, &mut steps));
        assert!(rec.modifiers(0, &mut steps));
        assert!(frame(
            &mut rec,
            &mut steps,
            vec![
                key(Key::A, true, Modifiers::NONE),
                key(Key::A, false, Modifiers::NONE)
            ],
            1.
        ));
        rec.now_ms = 1170;
        assert!(rec.modifiers(1, &mut steps));
        assert_eq!(steps.last(), Some(&Down(224)));
        assert!(!frame(
            &mut rec,
            &mut steps,
            vec![key(Key::F2, true, Modifiers::CTRL)],
            1.18
        ));
        assert_eq!(steps, [Delay(44), Down(4), Up(4)]);
        assert!(rec.down.is_empty());
    }
    #[test]
    fn captures_shortcuts_in_one_frame_and_stops_at_escape() {
        let mut r = Recorder::default();
        let mut steps = vec![];
        let events = vec![
            click(false),
            key(Key::PageUp, true, Modifiers::SHIFT),
            key(Key::PageUp, false, Modifiers::SHIFT),
            key(Key::Minus, true, Modifiers::NONE),
            key(Key::Escape, true, Modifiers::NONE),
            key(Key::A, true, Modifiers::NONE),
        ];
        assert!(!frame(&mut r, &mut steps, events, 1.));
        assert_eq!(
            steps,
            vec![Down(225), Down(75), Up(75), Up(225), Down(45), Up(45)]
        );
        assert_eq!(usage(Key::Quote), Some(52));
        assert_eq!(usage(Key::PageDown), Some(78));
    }
    #[test]
    fn clipboard_shortcuts_capture_keys_without_copying_clipboard_contents() {
        let mut r = Recorder::default();
        let mut steps = vec![];
        let events = vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            Event::Copy,
            key(Key::C, false, Modifiers::CTRL),
            Event::Paste("do not record this".into()),
            key(Key::V, false, Modifiers::CTRL),
            Event::ModifiersChanged(Modifiers::NONE),
            Event::Paste("unrelated".into()),
        ];
        assert!(frame(&mut r, &mut steps, events, 1.));
        assert_eq!(
            steps,
            [Down(224), Down(6), Up(6), Down(25), Up(25), Up(224)]
        );
    }
    #[test]
    fn focus_loss_releases_previous_inputs_without_recording_new_ones() {
        let mut r = Recorder::default();
        let mut steps = vec![];
        assert!(frame(
            &mut r,
            &mut steps,
            vec![click(true), click(true)],
            1.
        ));
        assert!(frame(
            &mut r,
            &mut steps,
            vec![key(Key::A, true, Modifiers::NONE)],
            1.075
        ));
        assert!(!frame(
            &mut r,
            &mut steps,
            vec![
                Event::WindowFocused(false),
                key(Key::B, true, Modifiers::NONE)
            ],
            1.187
        ));
        assert_eq!(
            steps,
            vec![
                Buttons(1),
                Delay(75),
                Down(4),
                Delay(112),
                Up(4),
                Buttons(0)
            ]
        );
    }
    #[test]
    fn recording_limit_reserves_releases_for_each_timing_mode() {
        for mode in 0..=3 {
            let mut seq = Sequence {
                steps: vec![Delay(1); LIMIT - 15],
                ..Default::default()
            };
            let mut r = Recorder::new(mode);
            let mut events = vec![click(true)];
            events.extend(
                [
                    Key::A,
                    Key::B,
                    Key::C,
                    Key::D,
                    Key::E,
                    Key::F,
                    Key::G,
                    Key::H,
                ]
                .map(|k| key(k, true, Modifiers::NONE)),
            );
            assert!(!frame(&mut r, &mut seq.steps, events, 1.));
            assert!(r.down.is_empty());
            assert_eq!(r.buttons, 0);
            assert!(seq.steps.len() <= LIMIT);
            seq.encode().unwrap();
        }
    }
}
