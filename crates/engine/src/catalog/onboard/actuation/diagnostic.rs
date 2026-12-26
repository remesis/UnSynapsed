//! GET-only switch checks for --read-controls. Report table coverage, never
//! individual switches, profile names, identifiers or keystrokes.
use super::{CONTINUOUS, Link, POINT, PRODUCTS, RAPID, keyset, rapid, read, read_switches};
use crate::{catalog::onboard, link::ReadOnly};

pub(in crate::catalog) fn summary(mut link: Link, before: Option<u8>) -> Option<String> {
    let p = PRODUCTS.get(&link.pid)?;
    if !rapid(p.pid)
        || p.family != "Keyboard"
        || p.variant != "Main"
        || p.interface != Some(3)
        || link.io.paired_receiver().is_some()
    {
        return None;
    }
    let slot = before?;
    let ids: Vec<_> = keyset(p).ok()?.into_keys().collect();
    link.io = Box::new(ReadOnly(link.io));
    let changed = || Some("Switch check stopped. Active profile changed or unavailable.".into());
    if onboard::guard(&mut link, before).is_err() {
        return changed();
    }
    let mut lines = Vec::new();
    for (op, name) in [
        (POINT, "Actuation"),
        (RAPID, "Rapid Trigger"),
        (CONTINUOUS, "Continuous Rapid Trigger"),
    ] {
        let result = if op == CONTINUOUS {
            read(&mut link, op, slot, &[]).map(|_| "verified".to_string())
        } else {
            read_switches(&mut link, slot, op, &ids, |_, _| {})
                .map(|()| format!("{} switches verified", ids.len()))
        };
        if onboard::guard(&mut link, before).is_err() {
            return changed();
        }
        let status = result.unwrap_or_else(|_| "unavailable".into());
        lines.push(format!("{name} 02/{:02X}  {status}", op | 0x80));
    }
    Some(lines.join("\n"))
}
