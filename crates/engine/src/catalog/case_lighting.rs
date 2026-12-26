//! The Chroma PC Case Lighting Kit has two 16-LED strips and one live
//! backlight. See docs/case-lighting.md for the model-specific evidence.
use super::{Control, Link};
use anyhow::{Result, ensure};

pub(crate) const KIT: u16 = 0x0f0e;
pub(super) const TX: u8 = 0x3f;
pub(super) const BACKLIGHT: u8 = 5;
pub(super) const SIZE: (u8, u8) = (2, 16);
// Off, Static, Breathing, Spectrum, Wave and custom frames, intersected
// with the live effect list. Never offer other IDs from a generic mask.
pub(super) const EFFECTS: u16 = 0x011f;

pub(crate) fn collection(request: i32, index: i32, usage: (i32, i32)) -> bool {
    request == 2 && index == 2 && usage == (1, 2)
}

pub(super) fn region(l: &mut Link, tx: u8) -> Result<Control> {
    ensure!(
        l.pid == KIT && tx == TX && l.io.paired_receiver().is_none(),
        "Unknown lighting zone"
    );
    let raw = l.request(tx, 15, 0x80, 80, &[])?;
    // Only a single RGB backlight of the registered size may control the
    // kit. Other ports, even alongside a valid backlight, are ambiguous.
    ensure!(
        matches!(raw.as_slice(), [BACKLIGHT, _, 3, cols, rows, rest @ ..]
            if (*rows, *cols) == SIZE && rest.iter().all(|b| *b == 0)),
        "No compatible lighting zones"
    );
    Ok(Control::Zone {
        tx,
        zone: BACKLIGHT,
    })
}

// Both rows must be staged before the 12-byte all-regions activation.
// Discard a failed frame without retry or activation.
pub(super) fn stage(l: &mut Link, tx: u8, frame: &[u8]) -> Result<()> {
    let (rows, cols) = SIZE;
    let stride = usize::from(cols) * 3;
    ensure!(
        l.pid == KIT
            && tx == TX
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
        assert!(collection(2, 2, (1, 2)));
        for (request, index, usage) in [
            (2, -1, (1, 2)),
            (2, 0, (1, 2)),
            (1, 2, (1, 2)),
            (2, 2, (1, 6)),
            (2, 2, (12, 1)),
        ] {
            assert!(!collection(request, index, usage));
        }
    }
}
