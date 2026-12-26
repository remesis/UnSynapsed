//! Read-only compositor protocols. Deserialize only focus, visibility and
//! PID fields. Never match, log or persist titles, app IDs or command lines.
use super::*;
use anyhow::bail;
use serde::{Deserialize, de::IgnoredAny};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};

const MAX_TREE: usize = 4 * 1024 * 1024;
const MAX_LINE: u64 = 1024 * 1024;
type Events = BufReader<UnixStream>;

// sway-ipc(7) uses native byte order, including on big-endian machines.
async fn sway_request(socket: &mut UnixStream, kind: u32, payload: &[u8]) -> Result<()> {
    let mut frame = b"i3-ipc".to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    frame.extend_from_slice(&kind.to_ne_bytes());
    frame.extend_from_slice(payload);
    socket.write_all(&frame).await?;
    Ok(())
}
async fn sway_frame(socket: &mut (impl AsyncRead + Unpin)) -> Result<(u32, Vec<u8>)> {
    let mut header = [0; 14];
    socket.read_exact(&mut header).await?;
    ensure!(&header[..6] == b"i3-ipc");
    let size = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
    ensure!((1..=MAX_TREE).contains(&size));
    let kind = u32::from_ne_bytes(header[10..].try_into()?);
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await?;
    Ok((kind, body))
}

#[derive(Deserialize)]
struct Node {
    focused: bool,
    visible: Option<bool>,
    pid: Option<i32>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}
impl Node {
    fn focus(&self, found: &mut Option<i32>) -> Result<()> {
        if self.focused {
            // An empty workspace, a hidden view or multiple focused nodes
            // must never pick an arbitrary child.
            ensure!(
                found.is_none()
                    && self.visible == Some(true)
                    && self.nodes.is_empty()
                    && self.floating_nodes.is_empty()
            );
            *found = Some(self.pid.context("No focused PID")?);
        }
        for child in self.nodes.iter().chain(&self.floating_nodes) {
            child.focus(found)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct HyprWindow {
    mapped: Option<bool>,
    hidden: Option<bool>,
    pid: Option<i32>,
}
#[derive(Deserialize)]
struct NiriWindow {
    is_focused: bool,
    pid: Option<i32>,
}
#[derive(Deserialize)]
enum NiriResponse {
    Handled,
    FocusedWindow(Option<NiriWindow>),
}
fn niri_response(bytes: &[u8]) -> Result<NiriResponse> {
    let reply: Result<NiriResponse, IgnoredAny> = serde_json::from_slice(bytes)?;
    reply.ok().context("Unexpected niri reply")
}
async fn line(reader: &mut Events) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_LINE).read_until(b'\n', &mut bytes).await?;
    ensure!(bytes.pop() == Some(b'\n'));
    Ok(bytes)
}

impl Desktop {
    pub(super) async fn subscribe(self, mut stream: UnixStream) -> Result<Events> {
        match self {
            Self::Sway => {
                #[derive(Deserialize)]
                struct Ack {
                    success: bool,
                }
                sway_request(&mut stream, 2, br#"["window","workspace","shutdown"]"#).await?;
                let (kind, bytes) = sway_frame(&mut stream).await?;
                ensure!(kind == 2 && serde_json::from_slice::<Ack>(&bytes)?.success);
            }
            Self::Niri => {
                stream.write_all(b"\"EventStream\"\n").await?;
                let mut reader = BufReader::new(stream);
                ensure!(matches!(
                    niri_response(&line(&mut reader).await?)?,
                    NiriResponse::Handled
                ));
                return Ok(reader);
            }
            Self::Hyprland => {} // Socket 2 is an event stream on connect.
        }
        Ok(BufReader::new(stream))
    }

    pub(super) async fn focused_pid(self, mut socket: UnixStream) -> Result<Option<i32>> {
        let pid = match self {
            Self::Sway => {
                sway_request(&mut socket, 4, &[]).await?;
                let (kind, bytes) = sway_frame(&mut socket).await?;
                ensure!(kind == 4);
                let tree: Node = serde_json::from_slice(&bytes)?;
                let mut found = None;
                if tree.focus(&mut found).is_err() {
                    return Ok(None);
                }
                found
            }
            Self::Hyprland => {
                // Socket 1 processes requests synchronously. Send immediately
                // and release it before doing any process lookup.
                socket.write_all(b"j/activewindow").await?;
                let mut bytes = Vec::new();
                socket.take(MAX_LINE).read_to_end(&mut bytes).await?;
                ensure!(bytes.len() < MAX_LINE as usize);
                let window: HyprWindow = serde_json::from_slice(&bytes)?;
                window
                    .pid
                    .filter(|_| window.mapped == Some(true) && window.hidden == Some(false))
            }
            Self::Niri => {
                socket.write_all(b"\"FocusedWindow\"\n").await?;
                let bytes = line(&mut BufReader::new(socket)).await?;
                let NiriResponse::FocusedWindow(window) = niri_response(&bytes)? else {
                    bail!("Missing niri focus reply")
                };
                window.filter(|w| w.is_focused).and_then(|w| w.pid)
            }
        };
        Ok(pid.filter(|&p| p > 0))
    }

    pub(super) async fn wait_for_focus(self, events: &mut Events) -> Result<()> {
        let until = Instant::now() + REFRESH;
        while Instant::now() < until {
            // An idle stream is fine. A truncated frame is not.
            let Ok(available) = timeout(
                until.saturating_duration_since(Instant::now()),
                events.fill_buf(),
            )
            .await
            else {
                break;
            };
            ensure!(!available?.is_empty());
            if timeout(REQUEST_TIMEOUT, self.next_event(events)).await?? {
                // A single switch can produce several notifications.
                tokio::time::sleep(Duration::from_millis(25)).await;
                for _ in 0..32 {
                    if events.buffer().is_empty() {
                        break;
                    }
                    timeout(REQUEST_TIMEOUT, self.next_event(events)).await??;
                }
                break;
            }
        }
        Ok(())
    }

    async fn next_event(self, events: &mut Events) -> Result<bool> {
        match self {
            Self::Sway => {
                #[derive(Deserialize)]
                struct Event<'a> {
                    change: &'a str,
                }
                let (kind, bytes) = sway_frame(events).await?;
                ensure!(matches!(kind, 0x8000_0000 | 0x8000_0003));
                let event: Event<'_> = serde_json::from_slice(&bytes)?;
                Ok(matches!(event.change, "focus" | "close" | "empty"))
            }
            Self::Hyprland => {
                let bytes = line(events).await?;
                Ok(matches!(
                    bytes.split(|&b| b == b'>').next(),
                    Some(
                        b"activewindow"
                            | b"activewindowv2"
                            | b"closewindow"
                            | b"focusedmon"
                            | b"workspacev2"
                    )
                ))
            }
            Self::Niri => {
                #[derive(Deserialize)]
                struct Event {
                    #[serde(
                        rename = "WindowFocusChanged",
                        alias = "WindowClosed",
                        alias = "WindowsChanged"
                    )]
                    focus: Option<IgnoredAny>,
                }
                let event: Event = serde_json::from_slice(&line(events).await?)?;
                Ok(event.focus.is_some())
            }
        }
    }
}
