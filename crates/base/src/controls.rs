//! State of explicitly selected game controls. No keyboard hooks, character
//! conversion, event logs or background collection.
use crate::keycodes;
use anyhow::{Context, Result, ensure};

pub fn pressed(usage: u8) -> Result<bool> {
    ensure!(matches!(usage,58..=68|104..=115), "Select a function key.");
    #[cfg(target_os = "macos")]
    // A local hold follows the physical function key. Session-level output
    // from a macro must neither extend the hold nor end it early.
    let state = mac_state(
        &[usage],
        false,
        objc2_core_graphics::CGEventSourceStateID::HIDSystemState,
    )?;
    #[cfg(not(target_os = "macos"))]
    let state = read(&[usage], false)?;
    Ok(state.keys & 1 != 0)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct State {
    pub keys: u16,
    pub buttons: u8,
    pub cancel: bool,
}

/// Use the same Windows key for registering a shortcut and checking its
/// release. A layout can lack a scan-code translation for an extended F-key.
/// F12 is reserved for the debugger and is never a registered shortcut.
/// <https://learn.microsoft.com/windows/win32/inputdev/virtual-key-codes>
/// <https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-registerhotkey>
#[cfg(windows)]
pub fn shortcut_function_vk(usage: u8) -> Option<u32> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F1, VK_F13};
    match usage {
        58..=68 => Some(u32::from(VK_F1) + u32::from(usage - 58)),
        104..=115 => Some(u32::from(VK_F13) + u32::from(usage - 104)),
        _ => None,
    }
}

#[cfg(windows)]
pub fn virtual_key(usage: u8) -> Option<u32> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK_EX, MapVirtualKeyW};
    if let Some(vk) = shortcut_function_vk(usage) {
        return Some(vk);
    }
    let scan = keycodes::code(usage)?;
    // SAFETY: translate a hardware scan code to a key ID, never to text.
    let vk = unsafe { MapVirtualKeyW(scan.into(), MAPVK_VSC_TO_VK_EX) };
    (vk != 0).then_some(vk)
}

#[cfg(all(windows, test))]
#[test]
fn shortcut_function_keys_use_the_windows_ranges_without_layout_translation() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F1, VK_F11, VK_F13, VK_F24};
    let expected = (58..=68)
        .zip(VK_F1..=VK_F11)
        .chain((104..=115).zip(VK_F13..=VK_F24))
        .map(|(k, vk)| (k, u32::from(vk)))
        .collect::<Vec<_>>();
    let actual = (0..=u8::MAX)
        .filter_map(|k| shortcut_function_vk(k).map(|vk| (k, vk)))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    for (k, vk) in expected {
        assert_eq!(virtual_key(k), Some(vk));
    }
}

#[cfg(windows)]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    ensure!(
        keys.len() <= 16 && crate::foreground::interactive(),
        "The active desktop changed."
    );
    // SAFETY: test only the high (currently down) bit of a selected control.
    // The low bit describes unrelated, earlier changes and is ignored.
    let down = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) < 0 };
    let mut state = State::default();
    for (i, &usage) in keys.iter().enumerate() {
        let vk =
            virtual_key(usage).context("This game control is unavailable on this keyboard.")?;
        if down(vk) {
            state.keys |= 1 << i;
        }
    }
    if pointer {
        state.cancel = down(VK_ESCAPE.into());
        for (i, vk) in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
            .into_iter()
            .enumerate()
        {
            if down(vk.into()) {
                state.buttons |= 1 << i;
            }
        }
    }
    Ok(state)
}

#[cfg(target_os = "linux")]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    use x11rb::protocol::xproto::*;
    ensure!(
        keys.len() <= 16
            && keys
                .iter()
                .all(|k| keycodes::code(*k).is_some_and(|n| n < 248)),
        "Invalid X11 game controls."
    );
    crate::foreground::x11::query(|d| {
        let map = d.conn.query_keymap()?.reply()?.keys;
        let down = |n: usize| map[n / 8] & (1 << (n % 8)) != 0;
        let mut state = State::default();
        for (i, &usage) in keys.iter().enumerate() {
            if down(usize::from(keycodes::code(usage).unwrap()) + 8) {
                state.keys |= 1 << i;
            }
        }
        if pointer {
            state.cancel = down(9);
            let p = d.conn.query_pointer(d.root)?.reply()?;
            for (i, m) in [
                KeyButMask::BUTTON1,
                KeyButMask::BUTTON3,
                KeyButMask::BUTTON2,
            ]
            .into_iter()
            .enumerate()
            {
                if p.mask.contains(m) {
                    state.buttons |= 1 << i;
                }
            }
        }
        Ok(Some(state))
    })
    .context("This feature needs a local X11 desktop.")
}

#[cfg(target_os = "macos")]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    // In particular the guard before typing text must see all modifiers
    // currently active in the session, including software modifiers.
    mac_state(
        keys,
        pointer,
        objc2_core_graphics::CGEventSourceStateID::CombinedSessionState,
    )
}

#[cfg(target_os = "macos")]
fn mac_state(
    keys: &[u8],
    pointer: bool,
    source: objc2_core_graphics::CGEventSourceStateID,
) -> Result<State> {
    use objc2_core_graphics::{CGEventSource, CGMouseButton, CGPreflightListenEventAccess};
    ensure!(keys.len() <= 16, "Choose up to sixteen controls.");
    ensure!(
        CGPreflightListenEventAccess(),
        "Allow Input Monitoring to use game controls."
    );
    let mut state = State::default();
    for (i, &usage) in keys.iter().enumerate() {
        let code = keycodes::code(usage).context("This key has no macOS equivalent.")?;
        if CGEventSource::key_state(source, code) {
            state.keys |= 1 << i;
        }
    }
    if pointer {
        state.cancel = CGEventSource::key_state(source, 53);
        for i in 0..5 {
            if CGEventSource::button_state(source, CGMouseButton(i)) {
                state.buttons |= 1 << i;
            }
        }
    }
    Ok(state)
}
