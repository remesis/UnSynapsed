//! Search references for separate USB functions on the same product.
//! No routing, pairing or permission grants. A matching function alone
//! cannot even prove that the controllable edition is present. For example,
//! the unlit Mercury dock also has the Thunderbolt 4 hub IDs.
//! See docs/catalog-audit.md for the descriptor sources.

// (control connection, IDs of related USB functions)
const RELATED: &[(u16, &[u16])] = &[
    (0x0d03, &[0x0d01, 0x0d02]),         // Ripsaw HD capture and audio
    (0x0f20, &[0x48f0]),                 // Base Station V2 Chroma secondary HID
    (0x0f21, &[0x0f2f, 0x0f30, 0x122e]), // Thunderbolt 4 hubs and billboard
    (0x0f52, &[0x0f53]),                 // Thunderbolt 5 billboard
    (0x0f59, &[0x0f69]),                 // Monitor Stand billboard
];

pub fn related(pid: u16) -> &'static [u16] {
    RELATED
        .iter()
        .find(|(key, _)| *key == pid)
        .map_or(&[], |&(_, ids)| ids)
}

pub(crate) fn reference(id: u16) -> Option<u16> {
    RELATED
        .iter()
        .find_map(|&(pid, ids)| ids.contains(&id).then_some(pid))
}

/// Accept an exact PID or a Razer hardware ID. Do not make a different
/// vendor's component match just because the final four digits coincide.
pub fn search(term: &str) -> Option<(u16, u16)> {
    let text = term.trim().to_ascii_lowercase();
    let address = text
        .strip_prefix("usb\\")
        .or_else(|| text.strip_prefix("usb "))
        .unwrap_or(&text);
    let id = if let Some(win) = address.strip_prefix("vid_1532&pid_") {
        win.split('&').next()?
    } else {
        address
            .strip_prefix("1532:")
            .or_else(|| address.strip_prefix("0x"))
            .unwrap_or(address)
    };
    if id.len() != 4 || !id.bytes().all(|v| v.is_ascii_hexdigit()) {
        return None;
    }
    let id = u16::from_str_radix(id, 16).ok()?;
    Some((id, reference(id)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::PRODUCTS;

    #[test]
    fn separate_usb_functions_are_searchable_but_never_routes() {
        let mut seen = std::collections::BTreeSet::new();
        for &(connection, ids) in RELATED {
            let p = &PRODUCTS[&connection];
            assert_eq!(p.variant, "Main");
            assert_eq!(related(connection), ids);
            assert!(reference(connection).is_none());
            for &id in ids {
                assert!(seen.insert(id));
                assert_eq!(reference(id), Some(connection));
                assert!(!PRODUCTS.contains_key(&id));
                assert!(!crate::model::ROUTES.iter().any(|r| r.pid == id));
                #[cfg(target_os = "linux")]
                assert!(super::super::units::access::commands(id).is_none());
            }
        }
        for id in [0x00fd, 0x0d00] {
            let p = &PRODUCTS[&id];
            assert_eq!(p.support(), "Identification only");
            assert!(p.interface.is_none() && !p.has_hardware());
            assert!(related(id).is_empty());
        }
    }

    #[test]
    fn search_does_not_fuzzily_match_connection_ids() {
        for text in [
            "0D01",
            "0x0d01",
            "1532:0D01",
            "USB 1532:0d01",
            r"USB\VID_1532&PID_0D01&MI_01",
        ] {
            assert_eq!(search(text), Some((0x0d01, 0x0d03)));
        }
        for text in [
            "0D0",
            "0d03",
            "1234:0D01",
            r"USB\VID_25A1&PID_0D01",
            "0d01a",
            "0d01-123",
            "RZR1401",
        ] {
            assert_eq!(search(text), None);
        }
    }
}
