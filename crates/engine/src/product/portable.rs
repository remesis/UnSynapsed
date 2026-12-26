//! Logical positions on older portable keyboards. Only factory key events are
//! shared with modern boards. No hardware profile, Fn bank or command routes.
//! Sources and the specific keys omitted are listed in docs/legacy-usb.md.
use super::{Input, LAYOUTS, Layout, LazyLock};

const BLADE: u16 = 0x0253;
const FULL_ARROWS: u16 = 0x0233;

pub(super) fn template(model: u16) -> Option<u16> {
    match model {
        // Blade Pro 17 with the trackpad at the right and full-height arrows.
        0x0210 | 0x0225 | 0x022f => Some(FULL_ARROWS),
        0x011d | 0x0205 | 0x020f | 0x0220 | 0x0224 | 0x022d | 0x0232 => Some(BLADE),
        0x011e | 0x0111 | 0x0113 | 0x0207 | 0x0201 | 0x0208 => Some(BLADE),
        _ => None,
    }
}

pub fn aspect(model: u16) -> Option<f32> {
    match model {
        0x011e => Some(2.95),
        0x0111 => Some(6.3 / 3.6),
        0x0113 | 0x0207 | 0x0201 | 0x0208 => Some(1.88),
        _ => None,
    }
}

pub(super) fn layout(model: u16) -> Option<&'static Layout> {
    static COMPACT: LazyLock<Layout> = LazyLock::new(|| blade(BLADE));
    static FULL: LazyLock<Layout> = LazyLock::new(|| blade(FULL_ARROWS));
    static EDGE: LazyLock<Layout> = LazyLock::new(edge);
    static NOSTROMO: LazyLock<Layout> = LazyLock::new(|| keypad(Pad::Nostromo));
    static TARTARUS: LazyLock<Layout> = LazyLock::new(|| keypad(Pad::Tartarus));
    static ORBWEAVER: LazyLock<Layout> = LazyLock::new(|| keypad(Pad::Orbweaver));
    match model {
        0x011e => Some(&EDGE),
        0x0111 => Some(&NOSTROMO),
        0x0113 | 0x0207 => Some(&ORBWEAVER),
        0x0201 | 0x0208 => Some(&TARTARUS),
        _ => match template(model)? {
            BLADE => Some(&COMPACT),
            FULL_ARROWS => Some(&FULL),
            _ => None,
        },
    }
}

// Newer laptops reserve F1 in the hardware editor. A desktop profile
// can use its normal key event just like F2 through F12.
fn desktop(mut k: Input) -> Input {
    if k.id == "KEY_F1" {
        k.enabled = true;
    }
    k
}

fn blade(source: u16) -> Layout {
    Layout {
        tabs: vec!["Customize".into()],
        buttons: LAYOUTS[&source]
            .buttons
            .iter()
            .cloned()
            .map(desktop)
            .collect(),
    }
}

fn key(name: &str, x: f32, y: f32, w: f32, h: f32) -> Input {
    let mut k = match name {
        "Macro" | "Gaming_Mode" | "Menu" => Input {
            id: name.into(),
            input: name.into(),
            label: match name {
                "Macro" => "M",
                "Gaming_Mode" => "G",
                _ => "Menu",
            }
            .into(),
            side: "left".into(),
            enabled: false,
            view: "Top view".into(),
            x: None,
            y: None,
            w: None,
            h: None,
        },
        _ => LAYOUTS[&BLADE]
            .buttons
            .iter()
            .find(|b| b.id.strip_prefix("KEY_").unwrap_or(&b.id) == name)
            .unwrap_or_else(|| panic!("Missing key {name}"))
            .clone(),
    };
    k.x = Some(x);
    k.y = Some(y);
    k.w = Some(w);
    k.h = Some(h);
    desktop(k)
}

// Use key widths rather than indices in another device's layout. The Edge
// inserts two status keys after F12 and moves the second Fn next to Up.
fn edge() -> Layout {
    let mut buttons = Vec::new();
    let mut row = |y: u8, names: &str, widths: &[(usize, f32)]| {
        let width = |i| {
            widths
                .iter()
                .find_map(|&(j, w)| (i == j).then_some(w))
                .unwrap_or(1.)
        };
        let count = names.split_ascii_whitespace().count();
        let total: f32 = (0..count).map(width).sum();
        let mut x = 0.;
        for (i, name) in names.split_ascii_whitespace().enumerate() {
            let w = width(i);
            buttons.push(key(
                name,
                (x + w / 2.) / total,
                (f32::from(y) + 0.5) / 6.,
                (w - 0.16) / total,
                0.133,
            ));
            x += w;
        }
    };
    row(
        0,
        "ESC F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 Macro Gaming_Mode INSERT DELETE",
        &[],
    );
    row(
        1,
        "TILDE 1 2 3 4 5 6 7 8 9 0 HYPEN EQUAL BACKSPACE",
        &[(0, 0.7), (13, 1.7)],
    );
    row(
        2,
        "TAB Q W E R T Y U I O P OPEN_SQUARE_BRACKET CLOSE_SQUARE_BRACKET BACKSLASH",
        &[(0, 1.2), (13, 1.2)],
    );
    row(
        3,
        "CAPS_LOCK A S D F G H J K L SEMICOLON APOSTROPHE ENTER",
        &[(0, 1.45), (12, 1.95)],
    );
    row(
        4,
        "LEFT_SHIFT Z X C V B N M COMMA PERIOD SLASH RIGHT_SHIFT UP_ARROW right-Fn",
        &[(0, 1.94), (10, 0.8), (12, 0.83), (13, 0.83)],
    );
    row(
        5,
        "LEFT_CTRL left-Fn WINDOWS LEFT_ALT SPACEBAR RIGHT_ALT Menu RIGHT_CTRL LEFT_ARROW DOWN_ARROW RIGHT_ARROW",
        &[(4, 5.), (8, 0.83), (9, 0.83), (10, 0.83)],
    );
    Layout {
        tabs: vec!["Customize".into()],
        buttons,
    }
}

#[derive(Clone, Copy)]
enum Pad {
    Nostromo,
    Tartarus,
    Orbweaver,
}

fn keypad(pad: Pad) -> Layout {
    let mut buttons = Vec::new();
    let orb = matches!(pad, Pad::Orbweaver);
    let thumb = !matches!(pad, Pad::Nostromo);
    let (w, h) = if thumb { (8.6, 4.6) } else { (6.3, 3.6) };
    let mut add = |name, x, y, width| buttons.push(key(name, x / w, y / h, width / w, 0.82 / h));
    let rows = [
        "TILDE 1 2 3 4",
        "TAB Q W E R",
        "CAPS_LOCK A S D F",
        if thumb {
            "LEFT_SHIFT Z X C V"
        } else {
            "LEFT_SHIFT Z X C"
        },
    ];
    let y0 = if !thumb {
        0.5
    } else if orb {
        0.8
    } else {
        1.3
    };
    for (j, row) in rows[usize::from(!orb)..].iter().enumerate() {
        for (i, name) in row.split_ascii_whitespace().enumerate() {
            add(name, i as f32 + 0.5, j as f32 + y0, 0.84);
        }
    }
    if thumb {
        // Show standard arrow events, not eight independent stick switches.
        add("LEFT_ALT", 5.95, 0.5, 1.1);
        add("UP_ARROW", 7., 1.1, 0.84);
        add("LEFT_ARROW", 6., 2.1, 0.84);
        add("RIGHT_ARROW", 8., 2.1, 0.84);
        add("DOWN_ARROW", 7., 3.1, 0.84);
        add("SPACEBAR", 7., 4.1, 2.);
    } else {
        add("SPACEBAR", 5.36, 3.06, 1.44);
    }
    Layout {
        tabs: vec!["Customize".into()],
        buttons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{PRODUCTS, buttons, onboard},
        game_keys::assignments,
    };

    fn lookup(pid: u16, id: &str) -> &'static Input {
        PRODUCTS[&pid]
            .layout()
            .buttons
            .iter()
            .find(|b| b.id == id)
            .unwrap()
    }

    #[test]
    fn portable_keys_use_only_ordinary_local_assignments() {
        let mut counts = std::collections::BTreeMap::new();
        for p in PRODUCTS.values().filter(|p| template(p.model).is_some()) {
            let pid = p.pid;
            assert_eq!(pid, p.model);
            assert_eq!(p.variant, "Other");
            assert!(p.tabs().contains(&"Customize"));
            assert!(assignments::board(p));
            assert!(onboard::spec(pid).is_none());
            assert!(!onboard::keypad::supported(pid));
            let mut seen = std::collections::BTreeSet::new();
            for b in &p.layout().buttons {
                assert!(buttons::stored_address(p, b).is_none());
                assert!(onboard::inputs::route(p, b).is_none());
                assert_eq!(
                    b.editable(p),
                    assignments::available(p, b),
                    "{pid:04X} {}",
                    b.id
                );
                if let Some(usage) = assignments::usage(p, b) {
                    assert!(seen.insert(usage), "{pid:04X} {}", b.id);
                }
            }
            assert!(seen.contains(&4) && seen.contains(&26));
            assert!(!seen.contains(&41) && !seen.contains(&57) && !seen.iter().any(|&k| k >= 224));
            counts.insert(pid, seen.len());
        }
        for pid in [0x011d, 0x011e, 0x0225] {
            let p = &PRODUCTS[&pid];
            assert_eq!(assignments::usage(p, lookup(pid, "KEY_F1")), Some(58));
            assert!(super::super::defaults::menu(pid, "KEY_NUMPAD_1").is_none());
        }
        assert_eq!(counts.len(), 16);
        assert_eq!(counts[&0x0111], 13);
        assert_eq!(counts[&0x0208], 18);
        assert_eq!(counts[&0x0207], 23);
        assert_eq!(counts[&0x011e], counts[&0x011d]);
        assert!(counts[&0x011e] >= 65);
        assert_eq!(counts[&0x0210], counts[&0x011d]);
        assert!(!assignments::board(&PRODUCTS[&0x022b]));
        assert!(!assignments::board(&PRODUCTS[&0x0244]));
    }

    #[test]
    fn the_three_pad_grids_and_portable_arrow_keys_stay_distinct() {
        for (pid, len) in [
            (0x0111, 15),
            (0x0113, 26),
            (0x0207, 26),
            (0x0201, 21),
            (0x0208, 21),
            (0x011e, 83),
        ] {
            let keys = &PRODUCTS[&pid].layout().buttons;
            assert_eq!(keys.len(), len);
            for (i, a) in keys.iter().enumerate() {
                let (x, y, w, h) = (a.x.unwrap(), a.y.unwrap(), a.w.unwrap(), a.h.unwrap());
                assert!(x >= w / 2. && x + w / 2. <= 1. && y >= h / 2. && y + h / 2. <= 1.);
                for b in &keys[..i] {
                    assert_ne!(a.id, b.id);
                    assert!(
                        (x - b.x.unwrap()).abs() >= (w + b.w.unwrap()) / 2.
                            || (y - b.y.unwrap()).abs() >= (h + b.h.unwrap()) / 2.,
                        "{pid:04X} {} {}",
                        a.id,
                        b.id
                    );
                }
            }
        }
        assert_eq!(
            assignments::usage(&PRODUCTS[&0x0111], lookup(0x0111, "KEY_SPACEBAR")),
            Some(44)
        );
        assert!(lookup(0x011e, "KEY_UP_ARROW").x > lookup(0x011e, "KEY_RIGHT_SHIFT").x);
        assert!(lookup(0x0225, "KEY_UP_ARROW").x < lookup(0x0225, "KEY_RIGHT_SHIFT").x);
        assert!(lookup(0x011d, "KEY_UP_ARROW").y > lookup(0x011d, "KEY_RIGHT_SHIFT").y);
        assert!(!lookup(0x011e, "Gaming_Mode").editable(&PRODUCTS[&0x011e]));
        assert_eq!(lookup(0x0113, "KEY_TILDE").label, "\x60");
        for (pid, id) in [
            (0x0111, "KEY_V"),
            (0x0208, "KEY_1"),
            (0x0207, "KEY_5"),
            (0x011e, "Gaming_Mode"),
        ] {
            assert!(super::super::defaults::binding(pid, id, false).is_none());
            assert!(super::super::defaults::menu(pid, id).is_none());
        }
    }
}
