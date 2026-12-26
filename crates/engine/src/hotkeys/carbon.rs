//! Carbon reports the registered shortcut ID on both edges. Keep this
//! bookkeeping independent of the event loop so it needs no keyboard access.
use super::Chord;
use std::{
    cell::Cell,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

pub(super) struct Shortcut {
    pub id: u32,
    pub key: Chord,
    down: Cell<bool>,
}

impl Shortcut {
    pub fn new(key: Chord) -> Option<Self> {
        // IDs are local to the application. A pending event from a removed
        // registration must never resolve to a replacement at the same index.
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        Some(Self {
            id,
            key,
            down: Cell::new(false),
        })
    }

    pub fn modifiers(&self) -> u32 {
        // Carbon controlKey, shiftKey, optionKey, cmdKey in USB bit order.
        let m = u32::from(self.key.mods);
        ((m & 1) << 12) | ((m & 2) << 8) | ((m & 4) << 9) | ((m & 8) << 5)
    }

    pub fn activate(
        &self,
        pressed: bool,
        event: f64,
        current: f64,
        now: Instant,
    ) -> Option<Instant> {
        // Update even for stale events. A delayed release still ends a hold,
        // and a repeat of a discarded press must not start fresh playback.
        if self.down.replace(pressed) || !pressed {
            return None;
        }
        // GetEventTime and GetCurrentEventTime are in seconds since startup.
        // Retain the original age through focus lookup and the UI queue.
        let age = Duration::try_from_secs_f64(current - event).ok()?;
        if event <= 0. {
            return None;
        }
        now.checked_sub(age)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(mods: u8) -> Shortcut {
        Shortcut::new(Chord { usage: 104, mods }).unwrap()
    }

    #[test]
    fn carbon_rebinds_do_not_reuse_queued_ids_or_held_state() {
        let old = shortcut(0);
        let new = shortcut(0);
        assert_ne!(old.id, new.id);
        let now = Instant::now();
        assert_eq!(old.activate(true, 1., 1., now), Some(now));
        assert_eq!(new.activate(true, 1., 1., now), Some(now));
    }

    #[test]
    fn carbon_preserves_fast_taps_and_delayed_stops_but_rejects_repeats() {
        let key = shortcut(3);
        let now = Instant::now();
        assert_eq!(
            key.activate(true, 2., 2.125, now),
            now.checked_sub(Duration::from_millis(125))
        );
        assert_eq!(key.activate(true, 2.001, 2.125, now), None);
        assert_eq!(key.activate(false, 2.002, 2.125, now), None);
        assert_eq!(
            key.activate(true, 2.003, 2.125, now),
            now.checked_sub(Duration::from_millis(122))
        );
        assert_eq!(key.activate(false, 2.004, 3., now), None);
        // This cannot start playback, but might be a delayed stop.
        assert_eq!(
            key.activate(true, 2.75, 3., now),
            now.checked_sub(Duration::from_millis(250))
        );
        assert_eq!(key.activate(true, 3., 3., now), None);
        assert_eq!(key.activate(false, 3., 3., now), None);
        assert_eq!(key.activate(true, 3., 3., now), Some(now));
    }

    #[test]
    fn carbon_fails_closed_on_invalid_event_times() {
        for (event, current) in [(0., 0.1), (1.1, 1.), (1., f64::NAN), (f64::INFINITY, 1.)] {
            assert_eq!(
                shortcut(0).activate(true, event, current, Instant::now()),
                None
            );
        }
    }

    #[test]
    fn carbon_preserves_all_sixteen_mouse_shortcut_variants() {
        for modifiers in 0..16 {
            let key = shortcut(modifiers);
            for (bit, mask) in [0x1000, 0x0200, 0x0800, 0x0100].into_iter().enumerate() {
                assert_eq!(key.modifiers() & mask != 0, key.key.mods & (1 << bit) != 0);
            }
            assert_eq!(key.modifiers() & !0x1b00, 0);
        }
    }
}
