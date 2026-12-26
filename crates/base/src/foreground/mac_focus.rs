//! A Carbon press and a playback worker may ask about the same AX window
//! on different threads. Keep one comparable window and issue a fresh token
//! whenever the observed focus changes, even within the same application.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Window(u64),
    MouseApp(i32),
}

impl Focus {
    pub fn window(self) -> Option<u64> {
        match self {
            Self::Window(window) => Some(window),
            Self::MouseApp(_) => None,
        }
    }

    pub fn mouse_app(self) -> Option<i32> {
        match self {
            Self::MouseApp(pid) => Some(pid),
            Self::Window(_) => None,
        }
    }
}

pub(super) struct Identity<W> {
    last: Option<(i32, W)>,
    token: u32,
}

impl<W: PartialEq> Identity<W> {
    pub(super) const fn new() -> Self {
        Self {
            last: None,
            token: 0,
        }
    }

    pub(super) fn observe(&mut self, sample: Option<(i32, Result<W, i32>)>) -> Option<Focus> {
        // Losing the focus query invalidates the old token. A timeout,
        // denied permission or malformed reply is not a windowless app.
        let previous = self.last.take();
        let (pid, result) = sample.filter(|(pid, _)| *pid > 0)?;
        let window = match result {
            Ok(window) => window,
            // kAXErrorAttributeUnsupported and kAXErrorNoValue for
            // AXFocusedWindow only. Never give this target to a macro.
            Err(-25205 | -25212) => return Some(Focus::MouseApp(pid)),
            Err(_) => return None,
        };
        if !previous.is_some_and(|(p, prior)| p == pid && prior == window) {
            self.token = self.token.checked_add(1)?;
        }
        self.last = Some((pid, window));
        // The application lookup and selected game input use the high word.
        Some(Focus::Window(
            (u64::from(pid as u32) << 32) | u64::from(self.token),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ax_window_identity_uses_equality_even_with_colliding_hashes() {
        // Separate AX references can denote the same window. Conversely
        // two different windows in the same process can share a CFHash.
        #[derive(PartialEq)]
        struct Window {
            hash: u32,
            id: u32,
        }
        let mut state = Identity::new();
        let query = |pid, id| Some((pid, Ok(Window { hash: 7, id })));
        let first = state.observe(query(42, 1));
        assert_eq!(state.observe(query(42, 1)), first);
        assert!(matches!(first, Some(Focus::Window(w)) if w >> 32 == 42));
        let second = state.observe(query(42, 2));
        assert_ne!(second, first);
        assert_ne!(state.observe(query(42, 1)), first);
        assert_ne!(state.observe(query(43, 1)), first);
    }

    #[test]
    fn ax_mouse_fallback_requires_an_explicitly_missing_window() {
        let mut state = Identity::new();
        let query = Some((42, Ok(9)));
        let first = state.observe(query);
        assert!(first.and_then(Focus::window).is_some());
        assert!(first.and_then(Focus::mouse_app).is_none());
        for error in [-25204, -25211, -25200] {
            assert_eq!(state.observe(Some((42, Err(error)))), None);
        }
        assert_ne!(state.observe(query), first);
        assert_eq!(state.observe(None), None);
        assert_eq!(state.observe(Some((0, Err(-25212)))), None);
        for error in [-25212, -25205] {
            let focus = state.observe(Some((42, Err(error))));
            assert_eq!(focus.and_then(Focus::mouse_app), Some(42));
            assert_eq!(focus.and_then(Focus::window), None);
        }
        assert!(matches!(state.observe(query), Some(Focus::Window(_))));
        state.token = u32::MAX;
        assert_eq!(state.observe(Some((42, Ok(10)))), None);
        assert_eq!(state.observe(query), None);
    }
}
