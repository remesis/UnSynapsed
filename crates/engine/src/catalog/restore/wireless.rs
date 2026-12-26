//! Wake detection for the original dual-link receivers. A dongle can stay
//! enumerated long after its paired mouse or keyboard has gone to sleep.
//! Shared docks already expose awake children through pairing::radio.
use super::*;
use crate::link::Link;
use std::sync::atomic::{AtomicU8, Ordering};

// Synapse rzDevice25: isDualLinkDevice, queryDualLinkInfo and
// getMultipleDeviceWirelessConnectionStatusV2 (00/BF, 80 bytes).
// _getTransactionId cycles 0..30, with the keyboard channel in bit 7.
// Use USB connection IDs only. A wireless model or a battery is not proof.
fn channel(pid: u16) -> Option<u8> {
    match pid {
        0x007d | 0x0090 | 0x00a6 | 0x00a8 | 0x00ab | 0x00b0 | 0x00b7 | 0x00c1 | 0x00c5 | 0x00cd
        | 0x00d4 | 0x00d7 | 0x00db | 0x00df | 0x00e3 | 0x00ea | 0xb00b => Some(0),
        0x025c | 0x0271 | 0x027b | 0x0290 | 0x0296 | 0x02ba | 0x02c2 | 0x02c9 | 0x02d2 | 0x02d5
        | 0x02da | 0x02f5 => Some(0x80),
        _ => None,
    }
}

// DualDongleCompatibleDevices.json permits one MOUSE and one KEYBOARD.
// DeviceDonglePid and the keyboard DevicePairingBuddies lists also include
// these USB mouse radios. Recognize them as peers only. Never start status
// polling, restore settings or infer a new pairing target from this list.
fn peer_channel(pid: u16) -> Option<u8> {
    if crate::pairing::MICE.iter().any(|m| m.0 == pid)
        || matches!(
            pid,
            0x007b | 0x0083 | 0x0088 | 0x0094 | 0x009a | 0x009f | 0x00b4 | 0x00b9
        )
    {
        Some(0)
    } else {
        channel(pid)
    }
}

pub fn supported(pid: u16) -> bool {
    channel(pid).is_some()
        && PRODUCTS.get(&pid).is_some_and(|p| {
            p.variant == "Receiver"
                && !p.bluetooth
                && !p.dedicated()
                && p.controls.iter().any(|c| matches!(c, Control::Chroma(_)))
        })
}

pub fn online(pid: u16) -> Result<bool> {
    ensure!(supported(pid), "Unsupported wireless lighting receiver");
    status(&mut PRODUCTS[&pid].open_controls()?)
}

fn status(link: &mut Link) -> Result<bool> {
    let bit = channel(link.pid).context("Not a dual-link receiver")?;
    ensure!(
        link.io.paired_receiver().is_none(),
        "Use the paired receiver inventory"
    );
    static NEXT: AtomicU8 = AtomicU8::new(0);
    let id = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some((v + 1) % 31))
        .unwrap();
    let reply = link.request(id | bit, 0, 0xbf, 80, &[])?;
    decode(link.pid, &reply)
}

fn decode(pid: u16, data: &[u8]) -> Result<bool> {
    let expected = channel(pid).context("Not a dual-link receiver")?;
    let (&count, data) = data.split_first().context("Missing wireless status")?;
    ensure!((1..=2).contains(&count), "Unknown receiver slot count");
    let (slots, padding) = data
        .split_at_checked(3 * usize::from(count))
        .context("Short receiver inventory")?;
    ensure!(padding.iter().all(|&v| v == 0), "Unexpected receiver data");
    let mut own = None;
    for cell in slots.chunks_exact(3) {
        if cell == [0, 255, 255] {
            continue;
        }
        let id = u16::from_be_bytes([cell[1], cell[2]]);
        ensure!(
            cell[0] <= 1 && !matches!(id, 0 | 0xffff),
            "Invalid receiver slot"
        );
        if id == pid {
            ensure!(own.is_none(), "Ambiguous wireless status");
            own = Some(cell[0] == 1);
        } else {
            ensure!(
                peer_channel(id) == Some(expected ^ 0x80),
                "Ambiguous wireless status"
            );
        }
    }
    // A missing/foreign entry, timeout or malformed reply is never a sleep.
    own.context("No matching wireless slot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Transport;

    #[test]
    fn dual_link_status_targets_the_correct_usb_child_and_channel() -> Result<()> {
        struct Radio(u16, [u8; 90]);
        impl Transport for Radio {
            fn send(&mut self, d: &[u8; 90]) -> Result<()> {
                assert_eq!(d[5..8], [80, 0, 0xbf]);
                let channel = if self.0 == 0x25c { 128 } else { 0 };
                assert_eq!(d[1] & 0xe0, channel);
                assert_ne!(d[1] & 31, 31);
                assert!(d[8..88].iter().all(|&v| v == 0));
                self.1 = *d;
                self.1[0] = 2;
                self.1[8..15].copy_from_slice(&[2, 0, 0, 0xab, 1, 2, 0x5c]);
                self.1[88] = self.1[2..88].iter().fold(0, |a, b| a ^ b);
                Ok(())
            }
            fn recv(&mut self) -> Result<[u8; 90]> {
                Ok(self.1)
            }
        }
        for (pid, awake) in [(0xab, false), (0x25c, true)] {
            assert!(supported(pid));
            let mut link = Link {
                pid,
                io: Box::new(Radio(pid, [0; 90])),
            };
            assert_eq!(status(&mut link)?, awake);
        }
        assert!(!supported(0xaa));
        assert!(!supported(0xac));
        assert!(!supported(0xf1));
        assert!(!supported(0xe8));
        for p in PRODUCTS.values().filter(|p| supported(p.pid)) {
            assert_eq!(p.variant, "Receiver");
            assert!(!p.bluetooth && super::super::supported(p.pid));
            assert_eq!(
                channel(p.pid),
                Some(if p.family == "Keyboard" { 128 } else { 0 })
            );
        }
        Ok(())
    }

    #[test]
    fn only_a_known_opposite_channel_can_share_a_wake_report() {
        for (pid, other) in [
            (0x00ab, 0x00e3u16),
            (0x025c, 0x0290),
            (0x025c, 0x7777),
            (0x00ab, 0x00f1),
        ] {
            for active in [0, 1] {
                let [hi, lo] = other.to_be_bytes();
                let [a, b] = u16::to_be_bytes(pid);
                assert!(decode(pid, &[2, 1, a, b, active, hi, lo]).is_err());
                assert!(decode(pid, &[2, active, hi, lo, 0, a, b]).is_err());
            }
        }
        assert_eq!(
            decode(0x025c, &[2, 1, 2, 0x5c, 0, 0, 0x7b]).ok(),
            Some(true)
        );
        assert_eq!(
            decode(0x025c, &[2, 1, 0, 0xe8, 0, 2, 0x5c]).ok(),
            Some(false)
        );
        assert!(!supported(0x007b));
        assert!(!supported(0x00e8));
    }

    #[test]
    fn unrecognized_replies_are_never_wake_signals() {
        for reply in [
            &[][..],
            &[0],
            &[1, 1, 0],
            &[1, 2, 0, 0xab],
            &[2, 0, 0, 0xab, 1, 0, 0xab],
            &[2, 1, 2, 0x5c, 0, 0xff, 0xff],
            &[1, 1, 0xab, 0],
            &[1, 0, 0, 0xab, 1],
            &[2, 1, 0, 0xab, 1, 255, 255],
            &[2, 1, 0, 0xab, 0, 0, 0],
        ] {
            assert!(decode(0xab, reply).is_err());
        }
        assert_eq!(
            decode(0xab, &[2, 0, 255, 255, 0, 0, 0xab, 0, 0]).ok(),
            Some(false)
        );
        assert_eq!(decode(0xab, &[1, 1, 0, 0xab]).ok(), Some(true));
    }
}
