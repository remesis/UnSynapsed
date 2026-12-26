//! XDG accelerators use keysyms, while firmware sends physical usages.
//! For example many evdev layouts call F13 XF86Tools. Ask the compositor
//! for its map on a connection with no surfaces and no keyboard focus.
use super::Chord;
use std::{collections::BTreeSet, ffi::CString, fs::File, io::Read};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    protocol::{wl_keyboard, wl_registry, wl_seat},
};
use xkbcommon_dl as xkb;

#[derive(Default)]
pub(super) struct Keymap(BTreeSet<(u8, String)>);
impl Keymap {
    pub fn current() -> Self {
        let mut map = Self::default();
        if !crate::foreground::LINUX_SESSION.inherited_socket
            && let Ok(bus) = Connection::connect_to_env()
        {
            let mut queue = bus.new_event_queue();
            bus.display().get_registry(&queue.handle(), ());
            // Registry, seat capabilities, then the keyboard map.
            for _ in 0..3 {
                if queue.roundtrip(&mut map).is_err() {
                    break;
                }
            }
        }
        map
    }
    pub fn trigger(&self, chord: Chord) -> Option<String> {
        // No map means the portal can still offer the requested standard
        // symbol. A known remap must never silently fall back to that name.
        // For example, evdev can assign F20 to microphone mute and F21–23
        // to touchpad controls. Never request those system actions.
        let standard = chord.label();
        let mut names = self.0.iter().filter(|(usage, _)| *usage == chord.usage);
        let symbol = names.next().map_or(&standard, |(_, name)| name);
        if names.next().is_some()
            || self
                .0
                .iter()
                .any(|(other, name)| *other != chord.usage && name == symbol)
        {
            // Multiple seats disagree, or two physical keys share one symbol.
            return None;
        }
        (symbol == &standard
            || ((104..=115).contains(&chord.usage)
                && matches!(
                    symbol.as_str(),
                    "XF86Tools"
                        | "XF86Launch5"
                        | "XF86Launch6"
                        | "XF86Launch7"
                        | "XF86Launch8"
                        | "XF86Launch9"
                )))
        .then(|| symbol.clone())
    }
    fn read(&mut self, data: &std::ffi::CStr) {
        let Some(lib) = xkb::xkbcommon_option() else {
            return;
        };
        // SAFETY: data is NUL terminated and lives through compilation. XKB
        // owns the symbol slice until keymap_unref. Check both pointers and
        // the returned count before dereferencing, and release both handles.
        unsafe {
            let ctx =
                (lib.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_DEFAULT_INCLUDES);
            if ctx.is_null() {
                return;
            }
            let map = (lib.xkb_keymap_new_from_string)(
                ctx,
                data.as_ptr(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            (lib.xkb_context_unref)(ctx);
            if map.is_null() {
                return;
            }
            for usage in (58..=68).chain(104..=115) {
                let Some(code) = crate::keycodes::code(usage) else {
                    continue;
                };
                let mut syms = std::ptr::null();
                if (lib.xkb_keymap_key_get_syms_by_level)(map, u32::from(code) + 8, 0, 0, &mut syms)
                    != 1
                    || syms.is_null()
                {
                    self.0.insert((usage, String::new()));
                    continue;
                }
                let mut name = [0u8; 64];
                let n = (lib.xkb_keysym_get_name)(*syms, name.as_mut_ptr().cast(), name.len());
                let name = name
                    .get(..n as usize)
                    .and_then(|s| std::str::from_utf8(s).ok())
                    .unwrap_or_default();
                self.0.insert((usage, name.to_owned()));
            }
            (lib.xkb_keymap_unref)(map);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Keymap {
    fn event(
        _: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "wl_seat"
        {
            registry.bind::<wl_seat::WlSeat, _, _>(name, 1, q, ());
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for Keymap {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = event
            && c.contains(wl_seat::Capability::Keyboard)
        {
            seat.get_keyboard(q, ());
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for Keymap {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
            && (1..=4_194_304).contains(&size)
        {
            let mut data = vec![0; size as usize];
            if File::from(fd).read_exact(&mut data).is_ok()
                && let Ok(text) = CString::from_vec_with_nul(data)
            {
                state.read(&text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn key(usage: u8) -> Chord {
        Chord { usage, mods: 0 }
    }

    #[test]
    fn ambiguous_or_reserved_symbols_cannot_be_approved_as_function_keys() {
        let mut map = Keymap::default();
        assert_eq!(map.trigger(key(104)).as_deref(), Some("F13"));
        for (usage, name) in [
            (104, "XF86Tools"),
            (105, "XF86Launch5"),
            (106, "XF86Launch5"),
            (107, "XF86Launch7"),
            (107, "F16"),
            (108, "F18"),
            (109, "F18"),
            (110, "F19"),
            (111, "XF86AudioMicMute"),
            (112, "XF86TouchpadToggle"),
            (113, "XF86TouchpadOn"),
            (114, "XF86TouchpadOff"),
            (115, ""),
        ] {
            map.0.insert((usage, name.into()));
        }
        let keys = (104..=115).map(|u| (key(u), Kind::Macro)).collect();
        let state = State::default();
        let labels = proposals(&keys, &map, &state);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].2, "XF86Tools");
        assert_eq!(labels[1].2, "F19");
        assert_eq!(state.unavailable.get().unwrap().len(), 10);
        let replies = ["F19", "F20"].map(|symbol| {
            let props = Fields::from([(
                "trigger_description".into(),
                Value::from(symbol).try_to_owned().unwrap(),
            )]);
            (symbol.to_string(), props)
        });
        assert_eq!(
            matching(&map, &keys, replies.into()),
            BTreeSet::from([key(110)])
        );
    }
}
