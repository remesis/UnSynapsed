//! Protocol 2.5 battery status for Turret, BlackWidow V4 Low-profile and Joro.
//! The selector identifies the battery. The upper transaction bits select
//! the receiver child independently of that selector.
use super::{Link, Value};
use anyhow::{Result, bail, ensure};

// Synapse products 117/2594 (6259), 574/2595 and 716/717 (rzDevice25).
// The latter two use rzDevice25DualLinkKeyboard for the radio route.
// Shared Turret receivers 0904/0A21 cannot identify a single target.
pub(super) fn address(pid: u16) -> Option<u8> {
    match pid {
        0x75 | 0xa22 | 0x23e | 0xa23 | 0x2cc => Some(0),
        0x2c9 | 0x2da => Some(0x80),
        _ => None,
    }
}

pub(super) fn read(link: &mut Link, tx: u8) -> Result<Value> {
    let receiver = link.io.paired_receiver();
    ensure!(
        address(link.pid) == Some(tx)
            && receiver.is_none_or(|(id, _)| tx == 0x80 && crate::pairing::supports(id, link.pid)),
        "Unsupported connection"
    );
    // getChargingStatus(0) precedes getBatteryLevel(0). The protocol
    // advances the low five transaction bits between the two requests.
    let charging = match link.request(tx, 7, 0x84, 2, &[0])?.as_slice() {
        [0, 0 | 6] => false,
        [0, 1 | 4 | 5] => true,
        _ => bail!("Invalid charging status"),
    };
    ensure!(
        receiver == link.io.paired_receiver(),
        "Receiver changed. Refresh the device."
    );
    let &[0, raw] = link.request(tx + 1, 7, 0x80, 2, &[0])?.as_slice() else {
        bail!("Invalid battery level")
    };
    ensure!(
        receiver == link.io.paired_receiver(),
        "Receiver changed. Refresh the device."
    );
    Ok(Value::Battery((u16::from(raw) * 100 / 255) as u8, charging))
}
