//! Device-specific wheel observation. Run Raw Input in a separate process
//! so its mouse registration cannot replace winit's. Raw Input identifies
//! the sender but cannot selectively suppress the legacy wheel message.
use super::{Detents, MAX_HOLD, queue_ticks, verified_handles};
use crate::catalog::{onboard::local::raw_wheel, units::Unit};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicI32, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::Threading::CREATE_NO_WINDOW,
    UI::WindowsAndMessaging::*,
};

const START: &[u8; 8] = b"dpiw\x01\r\n\0";
const READY: u8 = 0;
const HANDSHAKE: usize = START.len() + 2 + 1 + 24;

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        // This is the gesture thread, not the UI thread. Never leave a
        // receiver running after a profile switch, a key release or exit.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn held(key: u8, start: Instant, alive: &AtomicBool) -> bool {
    alive.load(Ordering::Acquire)
        && start.elapsed() < MAX_HOLD
        && crate::controls::pressed(key).unwrap_or(false)
}

pub(super) fn listen(
    key: u8,
    unit: Unit,
    start: Instant,
    alive: &AtomicBool,
    ticks: &AtomicI32,
    wake: &crate::wake::Wake,
) -> Result<()> {
    let mut child = Helper(
        Command::new(std::env::current_exe()?)
            .arg("--dpi-wheel-input")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let input = child.0.stdin.as_mut().context("Missing wheel input pipe")?;
    input.write_all(START)?;
    input.write_all(&unit.pid.to_le_bytes())?;
    input.write_all(&[key])?;
    input.write_all(&unit.token())?;
    input.flush()?;

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut ready = false;
    let mut detents = Detents::default();
    while held(key, start, alive) {
        // A dead helper must not leave a backlog of apparently live
        // detents after a removal, reconnect or failed identity check.
        if let Some(status) = child.0.try_wait()? {
            if !held(key, start, alive) {
                return Ok(());
            }
            let mut detail = String::new();
            if let Some(stderr) = child.0.stderr.take() {
                stderr.take(4096).read_to_string(&mut detail)?;
            }
            anyhow::bail!(
                "Physical DPI wheel input stopped ({status}): {}",
                detail.trim()
            );
        }
        let output = child
            .0
            .stdout
            .as_mut()
            .context("Missing wheel output pipe")?;
        let available = match raw_wheel::available(output) {
            Ok(n) => n,
            Err(_) if !held(key, start, alive) => return Ok(()),
            Err(e) => {
                // The pipe can close just before the process exit is observable.
                // Give the next iteration a chance to collect its error report.
                if Instant::now() < deadline || ready {
                    thread::sleep(Duration::from_millis(10));
                    if child.0.try_wait()?.is_some() {
                        continue;
                    }
                }
                return Err(e).context("Physical DPI wheel output pipe closed");
            }
        };
        if !ready {
            if available != 0 {
                let mut response = [0];
                output.read_exact(&mut response)?;
                ensure!(response[0] == READY, "Unexpected DPI wheel response");
                ready = true;
            } else {
                ensure!(Instant::now() < deadline, "DPI wheel did not respond");
            }
        } else {
            // Signed two-byte deltas preserve high-resolution wheel steps.
            // A partial packet is left in the pipe until it is complete.
            // Limit the drain so release and cancellation stay responsive.
            for _ in 0..(available / 2).min(64) {
                if !held(key, start, alive) {
                    return Ok(());
                }
                let mut packet = [0; 2];
                output.read_exact(&mut packet)?;
                let n = detents.add(i32::from(i16::from_le_bytes(packet)));
                queue_ticks(ticks, n, wake);
            }
        }
        thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

fn handshake(bytes: &[u8; HANDSHAKE]) -> Result<(u16, u8, [u8; 24])> {
    ensure!(&bytes[..START.len()] == START, "Unknown DPI wheel request");
    let at = START.len();
    let pid = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let key = bytes[at + 2];
    let token: [u8; 24] = bytes[at + 3..].try_into()?;
    ensure!(
        pid != 0 && (104..=115).contains(&key) && token != [0; 24],
        "Invalid DPI wheel identity"
    );
    Ok((pid, key, token))
}

fn run() -> Result<()> {
    let mut rx = std::io::stdin();
    let mut tx = std::io::stdout();
    ensure!(
        unsafe {
            GetFileType(rx.as_raw_handle()) == FILE_TYPE_PIPE
                && GetFileType(tx.as_raw_handle()) == FILE_TYPE_PIPE
        },
        "Missing parent pipes"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while raw_wheel::available(&rx)? < HANDSHAKE as u32 {
        ensure!(Instant::now() < deadline, "Missing DPI wheel handshake");
        thread::sleep(Duration::from_millis(10));
    }
    let mut request = [0; HANDSHAKE];
    rx.read_exact(&mut request)?;
    let (pid, key, token) = handshake(&request)?;
    let start = Instant::now();
    // Register before enumerating: device changes during identification
    // are queued and invalidate this gesture instead of rebinding it.
    let receiver = raw_wheel::Receiver::new()?;
    let (handles, _) = verified_handles(pid, token)?;
    if !crate::controls::pressed(key)? {
        return Ok(());
    }
    tx.write_all(&[READY])?;
    tx.flush()?;
    let mut msg = MSG::default();
    let mut checked = Instant::now();
    while start.elapsed() < MAX_HOLD && unsafe { GetMessageW(&mut msg, receiver.0, 0, 0) } > 0 {
        // Check the parent/key even under a continuous stream of movement
        // messages: WM_TIMER can be deferred while the queue is busy.
        if checked.elapsed() >= Duration::from_millis(32) || msg.message == WM_TIMER {
            if raw_wheel::available(&rx)? != 0 || !crate::controls::pressed(key)? {
                break;
            }
            checked = Instant::now();
        }
        match msg.message {
            WM_INPUT => {
                let input = msg.lParam as _;
                let wheel = raw_wheel::mouse_sender(input)
                    .filter(|h| handles.contains(&(*h as usize)))
                    .and_then(|h| raw_wheel::delta(input, h).map(|delta| (h, delta)));
                // Windows owns the raw input message; do default cleanup
                // even when it comes from a different mouse.
                unsafe {
                    DefWindowProcW(msg.hwnd, msg.message, msg.wParam, msg.lParam);
                }
                if let Some((handle, delta)) = wheel.filter(|(_, n)| *n != 0) {
                    if !crate::controls::pressed(key)? {
                        break;
                    }
                    // Revalidate only actual wheel events, not high-rate
                    // motion reports. A recycled handle cannot authorize
                    // a different physical arrival before its notification.
                    ensure!(
                        raw_wheel::mouse_path(handle).is_some_and(|path| {
                            crate::matching::windows::target_path(&path, pid)
                                && crate::catalog::units::matches_input(pid, &path, token)
                        }),
                        "DPI wheel source changed"
                    );
                    if !crate::controls::pressed(key)? {
                        break;
                    }
                    tx.write_all(&delta.to_le_bytes())?;
                    tx.flush()?;
                }
            }
            WM_INPUT_DEVICE_CHANGE => {
                // Registration can deliver initial arrival notifications.
                // Never adopt a new handle during an existing gesture.
                ensure!(
                    msg.wParam != 2 // GIDC_REMOVAL
                        || !handles.contains(&(msg.lParam as usize)),
                    "Selected DPI wheel source removed"
                );
                let (current, _) = verified_handles(pid, token)?;
                ensure!(
                    current.len() == handles.len() && current.iter().all(|h| handles.contains(h)),
                    "Selected DPI wheel source set changed"
                );
            }
            WM_CLOSE => anyhow::bail!("DPI wheel receiver closed"),
            WM_TIMER => {}
            _ => unsafe {
                DispatchMessageW(&msg);
            },
        }
    }
    Ok(())
}

pub fn helper() {
    if let Err(error) = run() {
        // stdout is reserved for the binary wheel protocol.
        let _ = writeln!(std::io::stderr(), "{error:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_requires_nonzero_identity_and_allowed_hold_key() {
        let mut bytes = [0; HANDSHAKE];
        bytes[..START.len()].copy_from_slice(START);
        let at = START.len();
        bytes[at..at + 2].copy_from_slice(&0x00a4u16.to_le_bytes());
        bytes[at + 2] = 104;
        assert!(handshake(&bytes).is_err());
        bytes[at + 3..].fill(7);
        assert_eq!(handshake(&bytes).unwrap(), (0x00a4, 104, [7; 24]));
        bytes[at + 2] = 68;
        assert!(handshake(&bytes).is_err());
        bytes[at + 2] = 115;
        bytes[0] = 0;
        assert!(handshake(&bytes).is_err());
    }
}
