//! Foreground links for stored profiles, audio and lighting. No compositor
//! observation here is a foreground::Target or grants input playback.
use super::{Games, Path, PathBuf, Wake};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    time::{Duration, Instant},
};
use tokio::{net::UnixStream, sync::watch, time::timeout};
mod ipc;
#[cfg(test)]
mod tests;

const REQUEST_TIMEOUT: Duration = Duration::from_millis(750);
const REFRESH: Duration = Duration::from_secs(3);
type Update = (Instant, Option<PathBuf>);

#[derive(Default)]
pub struct Focus {
    updates: Option<watch::Receiver<Update>>,
    retry: Option<Instant>,
}
impl Focus {
    pub fn active(&mut self, wake: &Wake, games: &Games, running: &[String]) -> Vec<String> {
        let needed = games
            .values()
            .any(|g| !g.removed && g.while_focused && g.has_outputs());
        if !needed {
            *self = Self::default();
        } else if self.updates.is_none() && self.retry.is_none_or(|t| t <= Instant::now()) {
            self.retry = Some(Instant::now() + REFRESH);
            if !crate::TEST_SUPPORT
                && !crate::foreground::LINUX_SESSION.inherited_socket
                && let Some(endpoint) = Endpoint::from_env(|key| std::env::var_os(key))
            {
                self.updates = endpoint.watch(wake.clone());
            }
        }
        let path = self.updates.as_ref().and_then(|rx| {
            let update = rx.borrow();
            (update.0.elapsed() < REFRESH + REQUEST_TIMEOUT * 2)
                .then(|| update.1.clone())
                .flatten()
        });
        if self
            .updates
            .as_ref()
            .is_some_and(|rx| rx.has_changed().is_err())
        {
            self.updates = None;
            return super::effective(games, running, None);
        }
        let mut active = super::effective(games, running, path.as_deref());
        active.retain(|name| !games[name].while_focused || games[name].has_outputs());
        active
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Desktop {
    Sway,
    Hyprland,
    Niri,
}
struct Endpoint {
    desktop: Desktop,
    display: PathBuf,
    events: PathBuf,
    command: PathBuf,
}

impl Endpoint {
    fn from_env(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Self> {
        let root = PathBuf::from(get("XDG_RUNTIME_DIR")?);
        let display = root.join(get("WAYLAND_DISPLAY")?);
        let mut candidates = Vec::new();
        for (desktop, name) in [(Desktop::Sway, "SWAYSOCK"), (Desktop::Niri, "NIRI_SOCKET")] {
            if let Some(socket) = get(name) {
                let socket = PathBuf::from(socket);
                candidates.push((desktop, socket.clone(), socket));
            }
        }
        if let Some(instance) = get("HYPRLAND_INSTANCE_SIGNATURE")
            && Path::new(&instance).file_name() == Some(instance.as_os_str())
        {
            let dir = root.join("hypr").join(instance);
            candidates.push((
                Desktop::Hyprland,
                dir.join(".socket2.sock"),
                dir.join(".socket.sock"),
            ));
        }
        // Nested sessions may inherit an unrelated compositor's socket.
        if candidates.len() != 1 || !root.is_absolute() || root.parent().is_none() {
            return None;
        }
        let (desktop, events, command) = candidates.pop()?;
        if [&events, &command, &display].iter().any(|path| {
            path.strip_prefix(&root).is_err()
                || path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
        }) || display == events
            || display == command
        {
            return None;
        }
        Some(Self {
            desktop,
            display,
            events,
            command,
        })
    }

    fn watch(self, wake: Wake) -> Option<watch::Receiver<Update>> {
        let (tx, rx) = watch::channel((Instant::now(), None));
        std::thread::Builder::new()
            .name("linked game focus".into())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(async {
                        tokio::select! {
                            _ = tx.closed() => {}
                            _ = self.listen(&tx, &wake) => {}
                        }
                    });
                }
                // A broken stream must release the previous profile even if
                // the focused program itself is still running.
                drop(tx);
                wake.now();
            })
            .ok()?;
        Some(rx)
    }

    async fn listen(&self, tx: &watch::Sender<Update>, wake: &Wake) -> Result<()> {
        let (peer, mut events) = timeout(REQUEST_TIMEOUT, async {
            // The display connection is only used to check the server's
            // kernel credentials. Never consume an inherited WAYLAND_SOCKET.
            let (_, peer) = connect(&self.display).await?;
            let stream = peer.connect(&self.events).await?;
            let reader = self.desktop.subscribe(stream).await?;
            Ok::<_, anyhow::Error>((peer, reader))
        })
        .await??;
        loop {
            let pid = timeout(REQUEST_TIMEOUT, async {
                let stream = peer.connect(&self.command).await?;
                self.desktop.focused_pid(stream).await
            })
            .await??;
            let path = pid.and_then(|id| process(id, peer.uid));
            let changed = tx.send_if_modified(|(at, current)| {
                *at = Instant::now();
                if *current == path {
                    return false;
                }
                *current = path;
                true
            });
            if changed {
                wake.now();
            }
            // Notifications are hints only. Read the authoritative focused
            // PID on the command socket, including after a missed event.
            self.desktop.wait_for_focus(&mut events).await?;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Peer {
    uid: u32,
    pid: i32,
}
impl Peer {
    async fn connect(self, path: &Path) -> Result<UnixStream> {
        let (stream, actual) = connect(path).await?;
        ensure!(actual == self);
        Ok(stream)
    }
}

async fn connect(path: &Path) -> Result<(UnixStream, Peer)> {
    // SAFETY: geteuid has no arguments or memory preconditions.
    let uid = unsafe { libc::geteuid() };
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.file_type().is_socket() && meta.uid() == uid);
    let stream = UnixStream::connect(path).await?;
    let cred = stream.peer_cred()?;
    let pid = cred.pid().context("No compositor PID")?;
    ensure!(cred.uid() == uid && pid > 0);
    Ok((stream, Peer { uid, pid }))
}

fn process(pid: i32, uid: u32) -> Option<PathBuf> {
    let pid = u32::try_from(pid).ok().filter(|&id| id > 0)?;
    let dir = format!("/proc/{pid}");
    let before = fs::metadata(&dir).ok()?;
    if before.uid() != uid {
        return None;
    }
    let path = crate::programs::process_path(pid)?;
    let after = fs::metadata(&dir).ok()?;
    (path.is_absolute() && after.uid() == uid && before.ino() == after.ino()).then_some(path)
}
