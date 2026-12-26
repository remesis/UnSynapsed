//! Read only on demand. A reviewed curve gets its own bounded request and
//! fresh measurement. The chart and optional menu share a separate reader
//! so a slow provider on the display path never delays a fan command.
use super::profile::{Sensor, Temperatures};
use crate::wake::Wake;
use anyhow::{Context, Result, ensure};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

mod history;
pub use history::TemperatureHistory;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
mod macos;
#[cfg(windows)]
mod windows;

const TIMEOUT: Duration = Duration::from_millis(1200);

enum Purpose {
    Curve(Sensor),
    Display(Wake),
}
impl Purpose {
    fn observe(&self) -> Temperatures {
        if crate::TEST_SUPPORT {
            return Temperatures::default();
        }
        let sensor = match self {
            Self::Curve(s) => *s,
            Self::Display(_) => Sensor::Both,
        };
        #[cfg(windows)]
        return windows::sample(sensor);
        #[cfg(target_os = "linux")]
        return linux::sample(sensor, std::path::Path::new("/sys/class/hwmon"));
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return macos::sample(sensor, matches!(self, Self::Display(_)));
        #[cfg(not(any(
            windows,
            target_os = "linux",
            all(target_os = "macos", target_arch = "aarch64")
        )))]
        {
            let _ = sensor;
            Temperatures::default()
        }
    }
}

pub(in crate::catalog) struct Reader {
    tx: mpsc::SyncSender<mpsc::Sender<Temperatures>>,
    last: Option<(Temperatures, Instant)>,
}
impl Reader {
    pub fn new(sensor: Sensor) -> Result<Self> {
        Self::start(Purpose::Curve(sensor))
    }
    fn start(purpose: Purpose) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<mpsc::Sender<Temperatures>>(1);
        thread::Builder::new()
            .name("fan-sensors".into())
            .spawn(move || {
                // Release idle display readers (including any OS handles) even
                // when the window is hidden and there are no more UI frames.
                let next = || match &purpose {
                    Purpose::Curve(_) => rx.recv().ok(),
                    Purpose::Display(_) => rx.recv_timeout(Duration::from_secs(10)).ok(),
                };
                while let Some(send) = next() {
                    if send.send(purpose.observe()).is_err() {
                        break;
                    }
                    if let Purpose::Display(wake) = &purpose {
                        wake.now();
                    }
                }
            })?;
        Ok(Self { tx, last: None })
    }
    fn request(&self) -> Result<mpsc::Receiver<Temperatures>> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .try_send(tx)
            .map_err(|_| anyhow::anyhow!("Temperature reader unavailable"))?;
        Ok(rx)
    }
    pub fn read(&mut self) -> Result<Temperatures> {
        let v = self
            .request()?
            .recv_timeout(TIMEOUT)
            .context("Temperature request timed out")?;
        // An external monitor can freeze on the last number without
        // disconnecting. A stationary reading eventually yields to Auto.
        if let Some((last, when)) = self.last
            && last == v
        {
            ensure!(
                when.elapsed() < Duration::from_secs(90),
                "Temperature readings stopped changing"
            );
        } else {
            self.last = Some((v, Instant::now()));
        }
        Ok(v)
    }
}

#[cfg(any(
    windows,
    target_os = "linux",
    all(target_os = "macos", target_arch = "aarch64"),
    test
))]
fn deci(n: f64) -> Option<u16> {
    ((1.0..=125.).contains(&n)).then(|| (n * 10.).round() as u16)
}
