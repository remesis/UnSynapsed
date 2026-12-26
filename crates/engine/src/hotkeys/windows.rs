use super::*;
use anyhow::{Context as _, Result};
use std::{ptr::null_mut, thread};
use windows_sys::Win32::{
    System::{SystemInformation::GetTickCount, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn vk(k: u8) -> u32 {
    match k {
        4..=29 => u32::from(k - 4 + b'A'),
        30..=38 => u32::from(k - 30 + b'1'),
        39 => u32::from(b'0'),
        _ => crate::controls::shortcut_function_vk(k).unwrap_or(0),
    }
}
// MSG.time and GetTickCount use 32-bit milliseconds since boot. Include
// time spent in the native queue in the same deadline as the UI queue.
fn posted_at(now: Instant, ticks: u32, posted: u32) -> Option<Instant> {
    let age = Duration::from_millis(u64::from(ticks.wrapping_sub(posted)));
    if age >= TRIGGER_LIFETIME {
        return None;
    }
    now.checked_sub(age)
}

pub(crate) struct Owner {
    thread_id: u32,
    join: Option<thread::JoinHandle<()>>,
}
impl Owner {
    pub(super) fn new(keys: Vec<Chord>, events: Events) -> Result<(Self, Errors)> {
        let (tx, ready) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("desktop shortcuts".into())
            .spawn(move || {
                let mut errors = Errors::new();
                // SAFETY: this thread creates its own queue and owns all IDs.
                // No UI address is retained or passed between threads.
                unsafe {
                    let mut msg = MSG::default();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    for (i, k) in keys.iter().enumerate() {
                        let m = k.mods;
                        let modifiers = ((m & 1) as u32 * MOD_CONTROL)
                            | (((m >> 1) & 1) as u32 * MOD_SHIFT)
                            | (((m >> 2) & 1) as u32 * MOD_ALT)
                            | (((m >> 3) & 1) as u32 * MOD_WIN);
                        if RegisterHotKey(
                            null_mut(),
                            i as i32 + 1,
                            modifiers | MOD_NOREPEAT,
                            vk(k.usage),
                        ) == 0
                        {
                            errors.insert(
                                *k,
                                "This shortcut is reserved or in use by another program.".into(),
                            );
                        }
                    }
                    if tx.send((GetCurrentThreadId(), errors)).is_ok() {
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_HOTKEY
                                && let Some(&key) = keys.get(msg.wParam.wrapping_sub(1))
                                && let Some(at) =
                                    posted_at(Instant::now(), GetTickCount(), msg.time)
                            {
                                events.notify_at(key, at);
                            }
                        }
                    }
                    for i in 1..=keys.len() {
                        UnregisterHotKey(null_mut(), i as i32);
                    }
                }
            })?;
        let (thread_id, errors) = ready.recv().context("Could not register shortcuts")?;
        Ok((
            Self {
                thread_id,
                join: Some(join),
            },
            errors,
        ))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: the ID is from the dedicated message thread above.
        let ok = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if ok != 0
            && let Some(handle) = self.join.take()
        {
            let _ = handle.join();
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn registration_and_release_check_the_same_function_key() {
        for usage in (58..=68).chain(104..=115) {
            assert_eq!(Some(super::vk(usage)), crate::controls::virtual_key(usage));
        }
        assert_eq!(super::vk(69), 0); // F12 stays unavailable for registration.
    }

    #[test]
    fn shortcut_lifetime_includes_windows_queue_time_and_tick_wrap() {
        use super::*;
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(posted_at(now, 300, 51), Some(now - ms(249)));
        assert_eq!(posted_at(now, 300, 50), None);
        assert_eq!(posted_at(now, 0, u32::MAX), Some(now - ms(1)));
        assert_eq!(posted_at(now, 5, 6), None);
        let at = posted_at(now, 1000, 800).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let mut registry = Registry {
            input: Some(rx),
            ..Default::default()
        };
        let key = Chord {
            usage: 104,
            mods: 0,
        };
        tx.send(Press {
            key,
            at: at - ms(100),
            window: Some(1),
        })
        .unwrap();
        assert!(registry.poll_press().is_none());
    }

    #[test]
    fn coverage() {
        for usage in 0..=u8::MAX {
            assert_eq!(
                super::vk(usage) != 0,
                super::Chord { usage, mods: 1 }.valid()
            );
        }
    }
}
