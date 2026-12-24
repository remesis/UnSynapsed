//! Save a small snapshot for the widgets in macos/Widgets.swift. A widget runs
//! in its own sandbox and only reads this file. It never opens a device.
use super::temperatures::Pair;
use crate::catalog::vent::Reading;
use objc2::rc::Retained;
use objc2_foundation::{NSString, NSURL};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const EVERY: Duration = Duration::from_secs(30);
const HOUR: f64 = 3600.;

static PAD: Mutex<Option<Pad>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Point {
    at: f64,
    cpu: Option<f64>,
    gpu: Option<f64>,
}
/// The preset and the requested speed. The pad has no tachometer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pad {
    title: String,
    rpm: Option<u16>,
}
#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    updated: f64,
    cpu: Option<f64>,
    gpu: Option<f64>,
    pad: Option<Pad>,
    history: Vec<Point>,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSRegisterURL(url: *const NSURL, update: u8) -> i32;
}

/// The app bundle, if it has widgets. The standalone executable has none.
fn bundle() -> Option<&'static Path> {
    static FOUND: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let exe = std::env::current_exe().ok()?;
        let app = exe.ancestors().nth(3)?;
        let widgets = app.join("Contents/PlugIns/UnSynapsedWidgets.appex");
        (!cfg!(test) && widgets.exists()).then(|| app.to_owned())
    });
    FOUND.as_deref()
}
pub(crate) fn installed() -> bool {
    bundle().is_some()
}
/// Replacing the app leaves the old widget process running. macOS rejects its
/// version and stops refreshing for hours. End it, then register this copy so
/// the widgets reload now.
fn refresh(app: &Path) {
    let ended = Command::new("/usr/bin/killall")
        .arg("UnSynapsedWidgets")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if ended.is_ok_and(|s| s.success()) {
        std::thread::sleep(Duration::from_millis(500));
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
    // SAFETY: NSURL is toll-free bridged to CFURL and outlives this call.
    unsafe { LSRegisterURL(Retained::as_ptr(&url), 1) };
}
pub(super) fn set_pad(reading: Option<Reading>) {
    *PAD.lock().unwrap_or_else(PoisonError::into_inner) = reading.and_then(summary);
}
fn summary(reading: Reading) -> Option<Pad> {
    // Two controllers can each report a target. The Performance page shows
    // the software one, so the widget does too.
    let (Reading::Pad { mode, step, .. }
    | Reading::PadTargets {
        software: [mode, step],
        ..
    }) = reading
    else {
        return None;
    };
    let title = Reading::Pad {
        software: false,
        mode,
        step: 0,
    }
    .title();
    let rpm = (mode <= 2 && step >= 10).then(|| u16::from(step) * 50);
    Some(Pad { title, rpm })
}

pub(super) struct Feed {
    file: PathBuf,
    history: Vec<Point>,
    recent: Vec<Pair>,
    saved: Option<Instant>,
}
impl Feed {
    pub fn new() -> Option<Self> {
        refresh(bundle()?);
        let folder = directories::BaseDirs::new()?
            .data_local_dir()
            .join("UnSynapsed-widget");
        Some(Self::at(folder.join("state.json"), now()))
    }
    fn at(file: PathBuf, now: f64) -> Self {
        let mut history = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Snapshot>(&b).ok())
            .map(|s| s.history)
            .unwrap_or_default();
        history.retain(|p| (0. ..HOUR).contains(&(now - p.at)));
        Self {
            file,
            history,
            recent: vec![],
            saved: None,
        }
    }
    pub fn push(&mut self, pair: Pair) {
        self.recent.push(pair);
        if self.saved.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.saved = Some(Instant::now());
        let pad = PAD.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let snapshot = self.snapshot(now(), pad);
        // A missed snapshot is harmless. The widget shows its age.
        let _ = save(&self.file, &snapshot);
    }
    fn snapshot(&mut self, now: f64, pad: Option<Pad>) -> Snapshot {
        let mean = |i: usize| {
            let values = self.recent.iter().filter_map(|p| p[i]);
            let (sum, n) = values.fold((0., 0.), |(s, n), v| (s + f64::from(v) / 10., n + 1.));
            (n > 0.).then(|| (sum / n * 10.).round() / 10.)
        };
        let point = Point {
            at: now,
            cpu: mean(0),
            gpu: mean(1),
        };
        let [cpu, gpu] = self
            .recent
            .last()
            .map_or([None, None], |p| p.map(|v| v.map(|t| f64::from(t) / 10.)));
        self.recent.clear();
        self.history.retain(|p| (0. ..HOUR).contains(&(now - p.at)));
        self.history.push(point);
        Snapshot {
            updated: now,
            cpu,
            gpu,
            pad,
            history: self.history.clone(),
        }
    }
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64())
}
fn save(file: &Path, snapshot: &Snapshot) -> anyhow::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut draft = tempfile::NamedTempFile::new_in(folder)?;
    draft.write_all(&serde_json::to_vec(snapshot)?)?;
    draft.persist(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_average_and_resume_the_last_hour() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("nested/state.json");
        let mut feed = Feed::at(file.clone(), 10_000.);
        feed.recent = vec![[Some(500), None], [Some(600), None]];
        let first = feed.snapshot(10_000., None);
        assert_eq!((first.cpu, first.gpu), (Some(60.), None));
        assert_eq!(first.history[0].cpu, Some(55.));
        assert_eq!(first.history[0].gpu, None);
        save(&file, &first).unwrap();

        let mut feed = Feed::at(file.clone(), 10_030.);
        feed.recent = vec![[Some(700), Some(410)]];
        let pad = summary(Reading::Pad {
            software: true,
            mode: 0,
            step: 32,
        });
        let next = feed.snapshot(10_030., pad);
        assert_eq!(next.history.len(), 2);
        assert_eq!(next.pad.unwrap().rpm, Some(1600));
        // Old samples expire, including ones saved before a clock change.
        assert!(Feed::at(file.clone(), 14_000.).history.is_empty());
        assert!(Feed::at(file.clone(), 9_000.).history.is_empty());
        std::fs::write(&file, b"{").unwrap();
        assert!(Feed::at(file, 10_030.).history.is_empty());
    }
    #[test]
    fn pad_summary_matches_the_performance_page() {
        let get = |mode, step| {
            let pad = summary(Reading::Pad {
                software: true,
                mode,
                step,
            })
            .unwrap();
            (pad.title, pad.rpm)
        };
        assert_eq!(get(0, 32), ("Low".into(), Some(1600)));
        assert_eq!(get(4, 0), ("Balanced".into(), None));
        assert_eq!(get(6, 32), ("Off preset".into(), None));
        let both = summary(Reading::PadTargets {
            firmware: [0, 32],
            software: [1, 44],
        });
        assert_eq!(both.unwrap().rpm, Some(2200));
        assert_eq!(summary(Reading::PadUnknown([0; 3])), None);
    }
}
