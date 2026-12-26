//! Single-region USB Chroma controllers and staged keyboard frames. See
//! docs/case-lighting.md, docs/keyboard-lighting.md and docs/catalog-audit.md.
//! Each must re-identify its collection, live RGB region and effect list.
use super::{Control, Link};
use anyhow::{Result, bail, ensure};

pub(crate) const KIT: u16 = 0x0f0e;
pub(super) const KITTY: u16 = 0x0f19;

#[derive(Clone, Copy)]
pub(crate) struct Matrix {
    pid: u16,
    interface: i32,
    usage: i32,
    tx: u8,
    pub(super) size: (u8, u8),
    pub(super) effects: u16,
}

pub(crate) fn find(pid: u16) -> Option<Matrix> {
    Some(match pid {
        // Two 16-LED strips. Off, Static, Breathing, Spectrum, Wave and
        // custom frames, always intersected with the live effect list.
        KIT => Matrix {
            pid,
            interface: 2,
            usage: 2,
            tx: 0x3f,
            size: (2, 16),
            effects: 0x011f,
        },
        // The original Kraken Kitty exposes a distinct Chroma controller.
        // The audio interface on 0521 has its own reports and Cosplay mode.
        // The lighting firmware can also advertise Starlight (7).
        KITTY => Matrix {
            pid,
            interface: 1,
            usage: 3,
            tx: 0x1f,
            size: (1, 4),
            effects: 0x019f,
        },
        _ => return None,
    })
}

impl Matrix {
    pub(crate) fn collection(self, request: i32, index: i32, usage: (i32, i32)) -> bool {
        request == self.interface && index == request && usage == (1, self.usage)
    }

    pub(super) fn accepts(self, tx: u8, zone: u8) -> bool {
        tx == self.tx && matches!((self.pid, zone), (KIT, 5) | (KITTY, 4 | 5))
    }

    pub(super) fn region(self, l: &mut Link, tx: u8) -> Result<(Control, (u8, u8))> {
        ensure!(
            l.pid == self.pid && tx == self.tx && l.io.paired_receiver().is_none(),
            "Unknown lighting zone"
        );
        let raw = l.request(tx, 15, 0x80, 80, &[])?;
        // Never take over a second region through the all-regions selector.
        // The old two-cell Kitty logo template allows quick effects only.
        let &[zone, _, 3, cols, rows, ref tail @ ..] = raw.as_slice() else {
            bail!("No compatible lighting zones");
        };
        ensure!(
            self.accepts(tx, zone)
                && tail.iter().all(|b| *b == 0)
                && ((rows, cols) == self.size || (self.pid, zone, rows, cols) == (KITTY, 4, 1, 2)),
            "No compatible lighting zones"
        );
        Ok((Control::Zone { tx, zone }, (rows, cols)))
    }
}

// rzDevice25ChromaEffect sends all rows before each six-byte activation.
// The case kit needs the same ordering with a twelve-byte activation.
pub(super) fn staged(pid: u16) -> Option<(u8, [u8; 2])> {
    match pid {
        KIT => {
            let spec = find(pid)?;
            Some((spec.tx, [spec.size.0, spec.size.1]))
        }
        0x021e | 0x025d | 0x025e => super::keyboard_backlight(pid),
        _ => None,
    }
}

// Discard a failed frame without retry or activation.
pub(super) fn stage(l: &mut Link, tx: u8, frame: &[u8]) -> Result<()> {
    let Some((expected, [rows, cols])) = staged(l.pid) else {
        bail!("Invalid RGB row");
    };
    let stride = usize::from(cols) * 3;
    ensure!(
        tx == expected
            && l.io.paired_receiver().is_none()
            && frame.len() == usize::from(rows) * stride,
        "Invalid RGB row"
    );
    for (row, rgb) in frame.chunks_exact(stride).enumerate() {
        l.lighting_row(tx, row as u8, rgb)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_kit_requires_an_exact_usb_collection() {
        let kit = find(KIT).unwrap();
        assert!(kit.collection(2, 2, (1, 2)));
        for (request, index, usage) in [
            (2, -1, (1, 2)),
            (2, 0, (1, 2)),
            (1, 2, (1, 2)),
            (2, 2, (1, 6)),
            (2, 2, (12, 1)),
        ] {
            assert!(!kit.collection(request, index, usage));
        }
    }

    #[test]
    fn kitty_requires_the_lighting_collection_not_audio_or_a_dock() {
        let lighting = find(KITTY).unwrap();
        assert!(lighting.collection(1, 1, (1, 3)));
        for (request, index, usage) in [
            (1, -1, (1, 3)),
            (1, 0, (1, 3)),
            (3, 3, (12, 1)),
            (1, 1, (1, 2)),
            (1, 1, (12, 1)),
        ] {
            assert!(!lighting.collection(request, index, usage));
        }
        for pid in [0x521, 0x554, 0x560, 0xf21] {
            assert!(find(pid).is_none());
        }
    }
}
