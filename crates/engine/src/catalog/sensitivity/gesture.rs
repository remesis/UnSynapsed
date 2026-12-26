//! A held Windows sensitivity shortcut consumes the vertical wheel only
//! with an exclusive, verified mouse source. With other mouse collections
//! present, observe only the selected USB arrival via Raw Input in a helper
//! process, without suppressing any application's scrolling.
mod physical;
use crate::catalog::{
    onboard::local::raw_wheel::mouse_paths,
    units::{self, Unit},
};
use anyhow::{Context, Result, ensure};
pub use physical::helper;
use std::{
    cell::RefCell,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::{
            GetRawInputDeviceList, KeyboardAndMouse::GetAsyncKeyState, RAWINPUTDEVICELIST,
            RIM_TYPEMOUSE,
        },
        WindowsAndMessaging::*,
    },
};

#[derive(Default)]
struct Detents {
    residual: i32,
}
impl Detents {
    fn add(&mut self, delta: i32) -> i32 {
        self.residual += delta;
        let ticks = self.residual / 120;
        self.residual %= 120;
        ticks
    }
}
pub const EXCLUSIVE: &str = "Wheel adjustment requires one mouse input source. Disconnect other pointers or use DPI up and down.";

fn same_sources(expected: &[usize], current: impl Iterator<Item = usize>) -> bool {
    if expected.is_empty() || expected.len() > 128 {
        return false;
    }
    let mut seen = 0u128;
    for handle in current {
        let Some(i) = expected.iter().position(|h| *h == handle) else {
            return false;
        };
        let bit = 1u128 << i;
        if handle == 0 || seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    seen.count_ones() as usize == expected.len()
}

// A collection from another arrival, including another unit of the same
// model, must never be included in the selected physical source set.
fn select_handles(items: impl IntoIterator<Item = (usize, bool)>) -> Result<(Vec<usize>, bool)> {
    let mut selected = Vec::new();
    let mut exclusive = true;
    for (handle, matches) in items {
        if !matches || handle == 0 {
            exclusive = false;
        } else {
            ensure!(
                !selected.contains(&handle),
                "Ambiguous wheel input collection"
            );
            selected.push(handle);
        }
    }
    ensure!(
        !selected.is_empty(),
        "Read controls on the same mouse first"
    );
    Ok((selected, exclusive))
}

fn verified_handles(pid: u16, token: [u8; 24]) -> Result<(Vec<usize>, bool)> {
    ensure!(token != [0; 24], "Read controls on the same mouse first");
    select_handles(mouse_paths()?.into_iter().map(|(handle, path)| {
        let matches = crate::matching::windows::target_path(&path, pid)
            && units::matches_input(pid, &path, token);
        (handle as usize, matches)
    }))
}

fn queue_ticks(queue: &AtomicI32, ticks: i32, wake: &crate::wake::Wake) {
    if ticks == 0 {
        return;
    }
    let mut old = queue.load(Ordering::Relaxed);
    loop {
        let new = (old + ticks).clamp(-16, 16);
        match queue.compare_exchange_weak(old, new, Ordering::Release, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => old = actual,
        }
    }
    wake.now();
}

struct Sources {
    handles: Vec<usize>,
    buffer: Vec<RAWINPUTDEVICELIST>,
}
impl Sources {
    fn verify(unit: Unit) -> Result<Option<Self>> {
        ensure!(
            !unit.bluetooth && unit.token() != [0; 24],
            "Read controls on the same mouse first"
        );
        let (handles, exclusive) = verified_handles(unit.pid, unit.token())?;
        if !exclusive {
            return Ok(None);
        }
        // Size the scratch buffer outside the hook. Non-mouse HID arrivals
        // must not exhaust a fixed 128-entry enumeration buffer.
        let mut count = 0;
        let rc = unsafe {
            GetRawInputDeviceList(
                null_mut(),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            )
        };
        ensure!(rc == 0 && count <= 16384, "Cannot size raw input list");
        let mut result = Self {
            handles,
            buffer: vec![RAWINPUTDEVICELIST::default(); (count as usize + 256).max(512)],
        };
        // An unreadable path or a new collection must not grant permission
        // to consume an anonymous low-level hook event.
        if !result.current() {
            return Ok(None);
        }
        Ok(Some(result))
    }
    fn current(&mut self) -> bool {
        // Avoid allocations, path queries, device opens and locks inside the hook.
        // A failed/truncated enumeration always passes the event through.
        let list = &mut self.buffer;
        let mut count = list.len() as u32;
        // SAFETY: count is the capacity and Windows returns the number written.
        let n = unsafe {
            GetRawInputDeviceList(
                list.as_mut_ptr(),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            )
        };
        list.get(..n as usize).is_some_and(|v| {
            same_sources(
                &self.handles,
                v.iter()
                    .filter(|d| d.dwType == RIM_TYPEMOUSE)
                    .map(|d| d.hDevice as usize),
            )
        })
    }
}
struct Input {
    sources: Sources,
    start: Instant,
    vk: i32,
    alive: Arc<AtomicBool>,
    ticks: Arc<AtomicI32>,
    source_changed: Arc<AtomicBool>,
    residual: Detents,
    wake: crate::wake::Wake,
}
thread_local! {
    static INPUT: RefCell<Option<Input>> = const { RefCell::new(None) };
}
unsafe extern "system" fn wheel_event(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 && w as u32 == WM_MOUSEWHEEL && l != 0 {
        // SAFETY: Windows provides the event only for this callback.
        let event = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0 {
            let consume = INPUT.with(|slot| {
                let Ok(mut slot) = slot.try_borrow_mut() else {
                    return false;
                };
                let Some(input) = slot.as_mut() else {
                    return false;
                };
                if !input.alive.load(Ordering::Acquire) {
                    return false;
                }
                // SAFETY: query only the one configured function key.
                if unsafe { GetAsyncKeyState(input.vk) } >= 0 || input.start.elapsed() >= MAX_HOLD {
                    input.alive.store(false, Ordering::Release);
                    return false;
                }
                if !input.sources.current() {
                    input.alive.store(false, Ordering::Release);
                    input.ticks.store(0, Ordering::Release);
                    input.source_changed.store(true, Ordering::Release);
                    input.wake.now();
                    return false;
                }
                let delta = (event.mouseData >> 16) as u16 as i16 as i32;
                let ticks = input.residual.add(delta);
                queue_ticks(&input.ticks, ticks, &input.wake);
                true
            });
            if consume {
                return 1;
            }
        }
    }
    // SAFETY: pass through the original event unchanged.
    unsafe { CallNextHookEx(null_mut(), n, w, l) }
}
const MAX_HOLD: Duration = Duration::from_secs(120);

pub struct Wheel {
    alive: Arc<AtomicBool>,
    ticks: Arc<AtomicI32>,
    failures: mpsc::Receiver<anyhow::Error>,
    source_changed: Arc<AtomicBool>,
}
impl Wheel {
    pub fn start(key: u8, unit: Unit, wake: crate::wake::Wake) -> Result<Self> {
        ensure!(
            (104..=115).contains(&key),
            "Choose F13–F24 without modifiers."
        );
        let alive = Arc::new(AtomicBool::new(true));
        let ticks = Arc::new(AtomicI32::new(0));
        let (tx, failures) = mpsc::channel();
        let source_changed = Arc::new(AtomicBool::new(false));
        let gesture = Self {
            alive: alive.clone(),
            ticks: ticks.clone(),
            failures,
            source_changed: source_changed.clone(),
        };
        thread::Builder::new()
            .name("sensitivity wheel".into())
            .spawn(move || {
                if let Err(e) = run(
                    key,
                    unit,
                    alive.clone(),
                    ticks.clone(),
                    wake.clone(),
                    source_changed,
                ) {
                    ticks.store(0, Ordering::Release);
                    let _ = tx.send(e);
                }
                alive.store(false, Ordering::Release);
                wake.now();
            })?;
        Ok(gesture)
    }
    pub fn live(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
    pub fn error(&self) -> Option<anyhow::Error> {
        if self.source_changed.load(Ordering::Acquire) {
            return Some(anyhow::anyhow!(
                "{EXCLUSIVE} (runtime raw input enumeration or mouse handle set changed)"
            ));
        }
        self.failures.try_recv().ok()
    }
    pub fn lease(&self) -> std::sync::Weak<AtomicBool> {
        Arc::downgrade(&self.alive)
    }
    pub fn take(&self) -> i32 {
        self.ticks.swap(0, Ordering::AcqRel)
    }
}
impl Drop for Wheel {
    fn drop(&mut self) {
        // No join on the UI thread. A stopped hook passes all input through,
        // and its own thread tears it down on the next timer message.
        self.alive.store(false, Ordering::Release);
    }
}
fn run(
    key: u8,
    unit: Unit,
    alive: Arc<AtomicBool>,
    ticks: Arc<AtomicI32>,
    wake: crate::wake::Wake,
    source_changed: Arc<AtomicBool>,
) -> Result<()> {
    let start = Instant::now();
    let vk = crate::controls::virtual_key(key).context("Unsupported function key")? as i32;
    let sources = Sources::verify(unit)?;
    if !alive.load(Ordering::Acquire) || !crate::controls::pressed(key)? {
        return Ok(());
    }
    let Some(sources) = sources else {
        return physical::listen(key, unit, start, &alive, &ticks, &wake);
    };
    let input = Input {
        sources,
        start,
        vk,
        alive: alive.clone(),
        ticks,
        source_changed,
        residual: Default::default(),
        wake,
    };
    INPUT.with(|s| *s.borrow_mut() = Some(input));
    // SAFETY: only this thread owns the timer, hook, and callback state.
    // No thread IDs or window handles are posted to after thread exit.
    unsafe {
        let timer = SetTimer(null_mut(), 0, 32, None);
        ensure!(timer != 0, "Could not start wheel input");
        let hook = SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(wheel_event),
            GetModuleHandleW(null_mut()),
            0,
        );
        if hook.is_null() {
            KillTimer(null_mut(), timer);
            anyhow::bail!("Could not install wheel input hook");
        }
        let mut msg = MSG::default();
        while alive.load(Ordering::Acquire)
            && start.elapsed() < MAX_HOLD
            && GetMessageW(&mut msg, null_mut(), 0, 0) > 0
        {
            if msg.message == WM_TIMER && !crate::controls::pressed(key).unwrap_or(false) {
                break;
            }
        }
        alive.store(false, Ordering::Release);
        UnhookWindowsHookEx(hook);
        KillTimer(null_mut(), timer);
    }
    INPUT.with(|s| s.borrow_mut().take());
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_second_pointer_reconnect_or_missing_identity_ends_the_gesture() {
        let ids = [12, 98];
        assert!(same_sources(&ids, [98, 12].into_iter()));
        for sources in [
            vec![],
            vec![0, 12],
            vec![12],
            vec![12, 12],
            vec![12, 99],
            vec![98, 12, 80],
        ] {
            assert!(!same_sources(&ids, sources.into_iter()));
        }
        assert!(!same_sources(&[], [].into_iter()));
    }
    #[test]
    fn multiple_collections_select_only_the_verified_arrival() {
        let (handles, exclusive) =
            select_handles([(12, true), (98, true), (80, false), (99, false)]).unwrap();
        assert_eq!(handles, [12, 98]);
        assert!(!exclusive);
        assert_eq!(
            select_handles([(12, true), (98, true)]).unwrap(),
            (vec![12, 98], true)
        );
        assert!(select_handles([(12, false), (98, false)]).is_err());
        assert!(select_handles([(0, true)]).is_err());
        assert!(select_handles([(12, true), (12, true)]).is_err());
    }
    #[test]
    fn high_resolution_wheel_accumulates_signed_detents() {
        let mut d = Detents::default();
        assert_eq!(d.add(60), 0);
        assert_eq!(d.add(60), 1);
        assert_eq!(d.add(-240), -2);
        assert_eq!(d.add(90), 0);
        assert_eq!(d.add(-90), 0);
    }
}
