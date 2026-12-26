use super::*;
use crate::{
    games::{Game, LocalKeys},
    model::{Slot, WIRED},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};

#[test]
fn only_unambiguous_session_sockets_are_candidates() {
    let endpoint = |values: &[(&str, &str)]| {
        Endpoint::from_env(|key| match key {
            "XDG_RUNTIME_DIR" => Some("/run/user/77".into()),
            "WAYLAND_DISPLAY" => Some("wayland-2".into()),
            _ => values
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, value)| value.into()),
        })
    };
    let sway = ("SWAYSOCK", "/run/user/77/sway-ipc.77.1234.sock");
    let niri = ("NIRI_SOCKET", "/run/user/77/niri.wayland-2.1234.sock");
    let hypr = ("HYPRLAND_INSTANCE_SIGNATURE", "example_1234");
    assert!(endpoint(&[sway]).unwrap().desktop == Desktop::Sway);
    assert!(endpoint(&[niri]).unwrap().desktop == Desktop::Niri);
    let h = endpoint(&[hypr]).unwrap();
    assert!(h.desktop == Desktop::Hyprland);
    assert_eq!(
        h.events,
        Path::new("/run/user/77/hypr/example_1234/.socket2.sock")
    );
    assert_eq!(
        h.command,
        Path::new("/run/user/77/hypr/example_1234/.socket.sock")
    );
    assert!(endpoint(&[]).is_none());
    assert!(endpoint(&[niri, sway]).is_none());
    assert!(endpoint(&[hypr, sway]).is_none());
    for invalid in [
        ("SWAYSOCK", "/run/user/77/wayland-2"),
        ("SWAYSOCK", "/tmp/other.sock"),
        ("NIRI_SOCKET", "/run/user/77/../other.sock"),
        ("NIRI_SOCKET", "local.sock"),
        ("HYPRLAND_INSTANCE_SIGNATURE", "one/two"),
        ("HYPRLAND_INSTANCE_SIGNATURE", ".."),
    ] {
        assert!(endpoint(&[invalid]).is_none());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_different_server_cannot_receive_any_request() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("session");
    let listener = UnixListener::bind(&socket)?;
    let (_, peer) = connect(&socket).await?;
    let _ = listener.accept().await?;
    for other in [
        Peer { pid: 0, ..peer },
        Peer {
            uid: u32::MAX,
            ..peer
        },
    ] {
        assert!(other.connect(&socket).await.is_err());
        let (mut server, _) = listener.accept().await?;
        assert_eq!(server.read(&mut [0; 1]).await?, 0);
    }
    let alias = dir.path().join("link");
    std::os::unix::fs::symlink(&socket, &alias)?;
    assert!(peer.connect(&alias).await.is_err());
    assert!(peer.connect(dir.path()).await.is_err());
    Ok(())
}

fn frame(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut bytes = b"i3-ipc".to_vec();
    bytes.extend((body.len() as u32).to_ne_bytes());
    bytes.extend(kind.to_ne_bytes());
    bytes.extend(body);
    bytes
}
async fn expect(stream: &mut UnixStream, bytes: &[u8]) -> Result<()> {
    let mut read = vec![0; bytes.len()];
    stream.read_exact(&mut read).await?;
    assert_eq!(read, bytes);
    Ok(())
}
async fn subscribe(desktop: Desktop, events: &mut UnixStream) -> Result<()> {
    match desktop {
        Desktop::Sway => {
            expect(events, &frame(2, br#"["window","workspace","shutdown"]"#)).await?;
            events.write_all(&frame(2, br#"{"success":true}"#)).await?;
        }
        Desktop::Hyprland => {}
        Desktop::Niri => {
            expect(events, b"\"EventStream\"\n").await?;
            events.write_all(b"{\"Ok\":\"Handled\"}\n").await?;
        }
    }
    Ok(())
}
async fn reply(desktop: Desktop, mut stream: UnixStream, active: bool) -> Result<()> {
    let pid = std::process::id();
    match desktop {
        Desktop::Sway => {
            expect(&mut stream, &frame(4, b"")).await?;
            let tree = serde_json::json!({
                "focused":false,
                "nodes":[{"focused":false,"visible":true,"pid":1}],
                "floating_nodes":[{"focused":active,"visible":true,"pid":pid,"name":"spoof.exe"}]
            });
            stream
                .write_all(&frame(4, &serde_json::to_vec(&tree)?))
                .await?;
        }
        Desktop::Hyprland => {
            expect(&mut stream, b"j/activewindow").await?;
            let window =
                serde_json::json!({"pid":pid,"mapped":active,"hidden":false,"title":"spoof.exe"});
            stream.write_all(&serde_json::to_vec(&window)?).await?;
        }
        Desktop::Niri => {
            expect(&mut stream, b"\"FocusedWindow\"\n").await?;
            let window = serde_json::json!({"Ok":{"FocusedWindow":{"is_focused":active,"pid":pid,"app_id":"spoof.exe"}}});
            stream.write_all(&serde_json::to_vec(&window)?).await?;
            stream.write_all(b"\n").await?;
        }
    }
    Ok(())
}

async fn simulate(desktop: Desktop) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let display = temp.path().join("display");
    let events = temp.path().join("events");
    let command = if desktop == Desktop::Hyprland {
        temp.path().join("command")
    } else {
        events.clone()
    };
    let display_listener = UnixListener::bind(&display)?;
    let event_listener = UnixListener::bind(&events)?;
    let cli = (events != command)
        .then(|| UnixListener::bind(&command))
        .transpose()?;
    let command_listener = cli.as_ref().unwrap_or(&event_listener);
    let endpoint = Endpoint {
        desktop,
        display,
        events,
        command,
    };
    let mut updates = endpoint.watch(Wake::default()).unwrap();
    let mut focus = Focus {
        updates: Some(updates.clone()),
        ..Default::default()
    };
    let links = Games::from([
        (
            "game".into(),
            Game {
                program: Some(std::env::current_exe()?),
                devices: [(WIRED, Slot::named(2, "Game"))].into(),
                ..Game::new_link()
            },
        ),
        (
            "spoof.exe".into(),
            Game {
                devices: [(WIRED, Slot::named(3, "Wrong"))].into(),
                ..Game::new_link()
            },
        ),
    ]);
    let (mut display, _) = display_listener.accept().await?;
    // No messages, global registrations or input privileges on the display.
    assert_eq!(display.read(&mut [0; 1]).await?, 0);
    let (mut events, _) = event_listener.accept().await?;
    subscribe(desktop, &mut events).await?;
    let event = match desktop {
        Desktop::Sway => frame(0x8000_0003, br#"{"change":"focus"}"#),
        Desktop::Hyprland => b"activewindowv2>>1234\n".to_vec(),
        Desktop::Niri => b"{\"WindowFocusChanged\":{\"id\":2}}\n".to_vec(),
    };
    for (i, active) in [true, false, true].into_iter().enumerate() {
        if i > 0 {
            events.write_all(&event).await?;
        }
        reply(desktop, command_listener.accept().await?.0, active).await?;
        updates.changed().await?;
        assert_eq!(
            updates.borrow().1,
            active.then(|| std::env::current_exe().unwrap())
        );
        assert_eq!(
            focus.active(&Wake::default(), &links, &[]),
            if active { vec!["game"] } else { vec![] }
        );
    }
    drop(events);
    assert!(updates.changed().await.is_err());
    assert!(focus.active(&Wake::default(), &links, &[]).is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn three_compositors_follow_verified_pids_and_disconnect() -> Result<()> {
    for desktop in [Desktop::Sway, Desktop::Hyprland, Desktop::Niri] {
        timeout(Duration::from_secs(4), simulate(desktop)).await??;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn malformed_missing_and_ambiguous_focus_never_match() -> Result<()> {
    for (desktop, bytes) in [
        (Desktop::Sway, frame(4, br#"{"focused":false,"nodes":[{"focused":true,"pid":1,"visible":true},{"focused":true,"pid":2,"visible":true}]}"#)),
        (Desktop::Sway, frame(4, br#"{"focused":true,"pid":2,"visible":false}"#)),
        (Desktop::Sway, frame(4, br#"{"focused":true,"name":"game.exe"}"#)),
        (Desktop::Sway, frame(2, br#"{"focused":true,"pid":2,"visible":true}"#)),
        (Desktop::Sway, b"i3-ipc\xff\xff\xff\xff\x04\0\0\0".to_vec()),
        (Desktop::Hyprland, br#"{"pid":2,"hidden":true,"mapped":true}"#.to_vec()),
        (Desktop::Hyprland, br#"{"class":"game","title":"game.exe"}"#.to_vec()),
        (Desktop::Hyprland, b"{}".to_vec()),
        (Desktop::Niri, b"{\"Ok\":{\"FocusedWindow\":null}}\n".to_vec()),
        (Desktop::Niri, b"{\"Ok\":{\"FocusedWindow\":{\"pid\":null,\"is_focused\":true}}}\n".to_vec()),
        (Desktop::Niri, b"{\"Ok\":{\"FocusedWindow\":{\"pid\":-1,\"is_focused\":true}}}\n".to_vec()),
        (Desktop::Niri, b"{\"Err\":\"unavailable\"}\n".to_vec()),
    ] {
        let (client, mut server) = UnixStream::pair()?;
        server.write_all(&bytes).await?;
        server.shutdown().await?;
        assert!(desktop.focused_pid(client).await.ok().flatten().is_none());
    }
    assert!(process(0, 0).is_none());
    assert!(process(-1, 0).is_none());
    assert!(process(std::process::id() as i32, u32::MAX).is_none());
    Ok(())
}

#[test]
fn focus_switches_only_linked_outputs_and_preserves_running_rules() {
    let game = |path: &str, slot| Game {
        program: Some(path.into()),
        devices: [(WIRED, Slot::named(slot, "Example"))].into(),
        ..Game::new_link()
    };
    let mut games = Games::from([
        ("game.exe".into(), game("/games/game.exe", 2)),
        ("other.exe".into(), game("/games/other.exe", 3)),
        (
            "music".into(),
            Game {
                while_focused: false,
                ..game("/opt/music", 4)
            },
        ),
        (
            "inputs".into(),
            Game {
                mouse: Some(LocalKeys {
                    model: WIRED,
                    profile: "Example".into(),
                }),
                program: Some("/games/game.exe".into()),
                ..Game::new_link()
            },
        ),
    ]);
    let (tx, rx) = watch::channel((Instant::now(), None));
    let mut focus = Focus {
        updates: Some(rx),
        ..Default::default()
    };
    let wake = Wake::default();
    let running = ["music".to_owned(), "game.exe".into()];
    for (path, expected) in [
        ("/games/game.exe", vec!["music", "game.exe"]),
        ("/games/other.exe", vec!["music", "other.exe"]),
        ("/unrelated/game.exe", vec!["music"]),
    ] {
        tx.send_replace((Instant::now(), Some(path.into())));
        assert_eq!(focus.active(&wake, &games, &running), expected);
    }
    tx.send_replace((
        Instant::now() - Duration::from_secs(10),
        Some("/games/game.exe".into()),
    ));
    assert_eq!(focus.active(&wake, &games, &running), ["music"]);
    tx.send_replace((Instant::now(), Some("/games/game.exe".into())));
    drop(tx);
    assert_eq!(focus.active(&wake, &games, &running), ["music"]);
    assert!(focus.updates.is_none());
    games.get_mut("game.exe").unwrap().removed = true;
    games.remove("other.exe");
    let (tx, rx) = watch::channel((Instant::now(), Some("/games/game.exe".into())));
    focus.updates = Some(rx);
    assert_eq!(focus.active(&wake, &games, &running), ["music"]);
    assert!(tx.is_closed());
}
