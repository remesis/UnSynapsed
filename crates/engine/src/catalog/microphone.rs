//! Capture controls on the physical USB adapter. The Seiren middleware
//! delegates microphone volume and mute to the audio service. Some older
//! adapters expose the same controls as standard USB Audio feature units.
//! Core Audio can emulate both functions, so require the hardware flag for
//! each one independently. Linux uses only the USB driver's capture mixer.
//! Nothing here records sound or changes routing.
use super::{Change, Control, Readings, Value};
use anyhow::{Context, Result, bail, ensure};

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod linux;
#[cfg(windows)]
pub(super) mod windows;

pub(super) fn known(pid: u16) -> bool {
    matches!(pid, 0x0542 | 0x0543 | 0x0529 | 0x052d | 0x058c) || usb_family(pid).is_some()
}

// Each entry has a descriptor tracing its microphone through a feature unit
// to the USB capture terminal. A playback or sidetone unit is insufficient.
pub(super) fn usb_family(pid: u16) -> Option<&'static str> {
    match pid {
        0x001b | 0x0502 | 0x050f | 0x0512 | 0x0514 | 0x0536 | 0x053d | 0x0544 | 0x054e | 0x0552
        | 0x0a02 => Some("Audio"),
        0x0503 | 0x0508 | 0x0511 | 0x0516 | 0x0524 | 0x0531 => Some("Microphone"),
        0x0a3a | 0x1507 => Some("Earbuds"),
        0x0e01 => Some("Camera"),
        _ => None,
    }
}

pub(super) fn supported(pid: u16) -> bool {
    cfg!(any(
        windows,
        all(target_os = "linux", target_pointer_width = "64")
    )) && known(pid)
}

pub(super) fn controls() -> [Control; 2] {
    [Control::MicrophoneMute, Control::MicrophoneVolume]
}

pub(super) fn fields(pid: u16) -> impl Iterator<Item = Control> {
    // Seiren Elite's volume unit is on the monitor branch. The original
    // Barracuda X's mute switch is on playback, unlike the 0552 revision.
    controls().into_iter().filter(move |&c| match pid {
        0x0516 => c == Control::MicrophoneMute,
        0x0536 => c == Control::MicrophoneVolume,
        _ => known(pid),
    })
}

pub fn connected() -> Vec<u16> {
    #[cfg(windows)]
    {
        windows::present().unwrap_or_default()
    }
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        linux::present()
    }
    #[cfg(not(any(windows, all(target_os = "linux", target_pointer_width = "64"))))]
    Vec::new()
}

// Keep the original scalar while the user edits the rounded percentage.
// Even a change smaller than one percent invalidates the old reading.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    Mute(bool),
    Volume(f32),
}

impl Reading {
    fn value(self) -> Result<Value> {
        match self {
            Self::Mute(muted) => Ok(Value::Toggle(muted)),
            Self::Volume(level) => {
                ensure!((0.0..=1.0).contains(&level), "Invalid microphone level");
                Ok(Value::MicrophoneVolume((level * 100.).round() as u8))
            }
        }
    }
}

trait Endpoint {
    fn read(&self, control: Control) -> Result<Reading>;
    // Some USB capture faders have fewer than 101 positions.
    fn target(&self, setting: Reading) -> Result<Reading> {
        Ok(setting)
    }
    fn write(&self, setting: Reading) -> Result<()>;
}

pub(super) struct Session {
    pid: u16,
    endpoint: Box<dyn Endpoint>,
    initial: Vec<(Control, Reading)>,
}

pub(super) fn open(pid: u16) -> Result<(Session, Readings)> {
    ensure!(supported(pid), "Microphone controls unavailable");
    #[cfg(windows)]
    {
        Ok(Session::read(pid, Box::new(windows::open(pid)?)))
    }
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        Ok(Session::read(pid, Box::new(linux::open(pid)?)))
    }
    #[cfg(not(any(windows, all(target_os = "linux", target_pointer_width = "64"))))]
    bail!("Microphone controls unavailable")
}

impl Session {
    pub(super) fn pid(&self) -> u16 {
        self.pid
    }

    #[cfg(any(windows, test, all(target_os = "linux", target_pointer_width = "64")))]
    fn read(pid: u16, endpoint: Box<dyn Endpoint>) -> (Self, Readings) {
        let mut initial = Vec::new();
        let readings = fields(pid)
            .map(|control| {
                let value = endpoint.read(control).and_then(|reading| {
                    let value = reading.value()?;
                    initial.push((control, reading));
                    Ok(value)
                });
                (control, value.map_err(|e| format!("{e:#}")))
            })
            .collect();
        (
            Self {
                pid,
                endpoint,
                initial,
            },
            readings,
        )
    }

    pub(super) fn apply(self, change: Change) -> Result<()> {
        let c = change.control;
        let next = match (c, change.next) {
            (Control::MicrophoneMute, Value::Toggle(mute)) => Reading::Mute(mute),
            (Control::MicrophoneVolume, Value::MicrophoneVolume(level @ 0..=100)) => {
                Reading::Volume(f32::from(level) / 100.)
            }
            _ => bail!("Invalid microphone setting"),
        };
        let (_, initial) = self
            .initial
            .iter()
            .find(|(control, _)| *control == c)
            .context("Read the hardware microphone setting first")?;
        ensure!(
            self.pid == change.pid
                && change.previous == initial.value()?
                && change.previous != change.next
                && self.endpoint.read(c)? == *initial,
            "Microphone changed. Read again"
        );
        let target = self.endpoint.target(next)?.value()?;
        ensure!(
            target != change.previous,
            "Choose a different microphone level"
        );
        self.endpoint
            .write(next)
            .context("Microphone write failed. Read again")?;
        let actual = self
            .endpoint
            .read(c)
            .context("Microphone may have changed. Read again")?
            .value()?;
        ensure!(
            actual == target,
            "Microphone reported a different setting. Read again"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Sim {
        volume: Cell<f32>,
        mute: Cell<bool>,
        software: Cell<bool>,
        quantized: Cell<bool>,
        ignore: Cell<bool>,
        writes: Cell<usize>,
    }

    impl Endpoint for Rc<Sim> {
        fn read(&self, c: Control) -> Result<Reading> {
            match c {
                Control::MicrophoneMute => Ok(Reading::Mute(self.mute.get())),
                Control::MicrophoneVolume if !self.software.get() => {
                    Ok(Reading::Volume(self.volume.get()))
                }
                _ => bail!("No hardware support"),
            }
        }
        fn target(&self, next: Reading) -> Result<Reading> {
            match next {
                Reading::Volume(n) if self.quantized.get() => {
                    Ok(Reading::Volume((n * 32.).round() / 32.))
                }
                _ => Ok(next),
            }
        }
        fn write(&self, next: Reading) -> Result<()> {
            let next = self.target(next)?;
            self.writes.set(self.writes.get() + 1);
            if !self.ignore.get() {
                match next {
                    Reading::Mute(m) => self.mute.set(m),
                    Reading::Volume(v) => self.volume.set(v),
                }
            }
            Ok(())
        }
    }

    fn change() -> Change {
        Change {
            pid: 0x0542,
            control: Control::MicrophoneVolume,
            previous: Value::MicrophoneVolume(0),
            next: Value::MicrophoneVolume(85),
        }
    }

    #[test]
    fn usb_capture_requires_a_registered_field_and_the_active_adapter() {
        use crate::catalog::PRODUCTS;
        for pid in [
            0x1b, 0x502, 0x503, 0x508, 0x50f, 0x511, 0x512, 0x514, 0x516, 0x524, 0x531, 0x536,
            0x53d, 0x544, 0x54e, 0x552, 0xa02, 0xa3a, 0xe01, 0x1507,
        ] {
            let p = &PRODUCTS[&pid];
            assert_eq!((p.model, p.variant, p.interface), (pid, "Other", None));
            assert_eq!(usb_family(pid), Some(p.family));
            for c in fields(pid) {
                assert!(c.live_only_for(pid));
                assert!(!crate::catalog::restore::eligible(pid, c));
                assert!(crate::catalog::saved::starting_value(pid, c).is_none());
                let v = match c {
                    Control::MicrophoneMute => Value::Toggle(false),
                    _ => Value::MicrophoneVolume(50),
                };
                assert!(!crate::catalog::saved::accepts(pid, c.label(), v));
            }
            assert_eq!(
                supported(pid),
                cfg!(any(
                    windows,
                    all(target_os = "linux", target_pointer_width = "64")
                ))
            );
            assert!(
                p.controls
                    .iter()
                    .copied()
                    .eq(fields(pid).filter(|_| supported(pid)))
            );
            let io = Rc::new(Sim::default());
            let read = || Session::read(pid, Box::new(io.clone()));
            let (session, values) = read();
            let count = if matches!(pid, 0x516 | 0x536) { 1 } else { 2 };
            assert_eq!(values.len(), count);
            assert!(session.apply(change()).is_err());
            assert_eq!(io.writes.get(), 0);
            assert_eq!(
                read().0.apply(Change { pid, ..change() }).is_ok(),
                pid != 0x516
            );
            assert_eq!(io.volume.get(), if pid == 0x516 { 0. } else { 0.85 });
            let mute = Change {
                pid,
                control: Control::MicrophoneMute,
                previous: Value::Toggle(false),
                next: Value::Toggle(true),
            };
            assert_eq!(read().0.apply(mute).is_ok(), pid != 0x536);
            assert_eq!(io.mute.get(), pid != 0x536);
            assert_eq!(io.writes.get(), count);
            io.software.set(true);
            assert!(read().0.apply(Change { pid, ..change() }).is_err());
        }
        for pid in [0x0e, 0x52c, 0x51b, 0x51d, 0x51f, 0x522, 0x52e, 0xf03, 0xf1b] {
            assert!(!known(pid) && fields(pid).next().is_none());
        }
    }

    #[test]
    fn stargazer_array_has_no_video_or_playback_route() {
        use crate::catalog::{
            PRODUCTS, camera,
            levels::{self, Flow},
        };
        let p = &PRODUCTS[&0x0e01];
        assert_eq!(p.family, "Camera");
        assert!(!camera::known(p.pid));
        assert!(!camera::supported(p.pid));
        assert!(levels::binding(p, Flow::Playback).is_none());
        assert!(
            p.tabs()
                .iter()
                .all(|t| matches!(*t, "Mic" | levels::SYSTEM_AUDIO | "Overview"))
        );
        assert!(p.controls.iter().all(|c| controls().contains(c)));
        assert!(camera::known(0x0e03) && !known(0x0e03));
    }

    #[test]
    fn emote_display_and_usb_audio_cannot_exchange_commands() {
        use crate::catalog::{
            PRODUCTS, emote,
            levels::{self, Flow},
        };
        let display = &PRODUCTS[&emote::PID];
        let audio = &PRODUCTS[&0x524];
        assert_eq!(display.tabs(), ["Lighting", "Overview"]);
        assert!(display.controls.is_empty() && !known(display.pid));
        assert_eq!(display.separate_actions(), ["Microphone display"]);
        assert!(audio.separate_actions().is_empty());
        assert!(!audio.tabs().contains(&"Lighting"));
        for flow in [Flow::Playback, Flow::Capture] {
            assert!(levels::binding(display, flow).is_none());
        }
        let clip = emote::Animation::default();
        assert!(clip.validate(display.model).is_ok());
        assert!(clip.validate(audio.model).is_err());
        for (key, value) in [
            ("Microphone Volume", Value::MicrophoneVolume(40)),
            ("Mute microphone", Value::Toggle(true)),
        ] {
            assert!(crate::catalog::saved::accepts(display.pid, key, value));
            assert!(!crate::catalog::saved::accepts(audio.pid, key, value));
        }
        assert!(!crate::catalog::saved::accepts(
            display.pid,
            "Microphone Volume",
            Value::MicrophoneVolume(101)
        ));
        assert!(!crate::catalog::saved::accepts(
            display.pid,
            "Mute microphone",
            Value::MicrophoneVolume(50)
        ));
        #[cfg(target_os = "linux")]
        {
            use crate::catalog::units::access;
            assert_eq!(access::interface(display.pid), Some(0));
            assert_eq!(access::interface(audio.pid), None);
        }
    }

    #[test]
    fn independent_controls_can_be_reversed_and_require_readback() {
        let io = Rc::new(Sim::default());
        let read = || Session::read(0x0542, Box::new(io.clone())).0;
        read().apply(change()).unwrap();
        assert_eq!(io.volume.get(), 0.85);
        read()
            .apply(Change {
                previous: change().next,
                next: change().previous,
                ..change()
            })
            .unwrap();
        assert_eq!(io.volume.get(), 0.);
        let mute = Change {
            control: Control::MicrophoneMute,
            previous: Value::Toggle(false),
            next: Value::Toggle(true),
            ..change()
        };
        read().apply(mute).unwrap();
        assert!(io.mute.get());
        io.ignore.set(true);
        assert!(read().apply(change()).is_err());
        assert_eq!(io.writes.get(), 4);
    }

    #[test]
    fn discrete_fader_verifies_the_hardware_position_without_writing_no_ops() {
        let io = Rc::new(Sim::default());
        io.quantized.set(true);
        let read = || Session::read(0x0542, Box::new(io.clone())).0;
        let set = |next| Change {
            next: Value::MicrophoneVolume(next),
            ..change()
        };
        assert!(read().apply(set(1)).is_err());
        assert_eq!(io.writes.get(), 0);
        read().apply(set(33)).unwrap();
        assert_eq!(io.volume.get(), 11. / 32.);
        io.ignore.set(true);
        assert!(
            read()
                .apply(Change {
                    previous: Value::MicrophoneVolume(34),
                    ..set(65)
                })
                .is_err()
        );
        assert_eq!(io.writes.get(), 2);
    }

    #[test]
    fn rejects_stale_invalid_and_software_only_settings_before_writing() {
        let io = Rc::new(Sim::default());
        let read = || Session::read(0x0542, Box::new(io.clone()));
        for invalid in [
            Change {
                pid: 0x0543,
                ..change()
            },
            Change {
                previous: Value::MicrophoneVolume(1),
                ..change()
            },
            Change {
                next: Value::MicrophoneVolume(101),
                ..change()
            },
            Change {
                next: Value::Toggle(true),
                ..change()
            },
            Change {
                next: Value::MicrophoneVolume(0),
                ..change()
            },
        ] {
            assert!(read().0.apply(invalid).is_err());
        }
        let (session, _) = read();
        io.volume.set(0.001);
        assert!(session.apply(change()).is_err());
        let (session, _) = read();
        io.software.set(true);
        assert!(session.apply(change()).is_err());
        let (session, rows) = read();
        assert!(rows[0].1.is_ok() && rows[1].1.is_err());
        io.software.set(false);
        assert!(session.apply(change()).is_err());
        assert_eq!(io.writes.get(), 0);
        for v in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            assert!(Reading::Volume(v).value().is_err());
        }
    }
}
