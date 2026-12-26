//! Only absolute IOHID input elements on Button and Generic Desktop pages.
use super::{Failure, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Usage {
    Button,
    Axis,
    Hat,
}

pub(crate) fn control(kind: u32, page: u32, usage: u32, relative: bool) -> Result<Option<Usage>> {
    if !(1..=4).contains(&kind) {
        return Ok(None); // including output and feature reports
    }
    if kind == 4 || page == 7 {
        return Err(Failure::Unavailable); // scan codes or keyboard
    }
    if relative {
        return Ok(None);
    }
    Ok(match (page, usage) {
        (9, 1..=128) => Some(Usage::Button),
        (1, 0x30..=0x38) => Some(Usage::Axis),
        (1, 0x39) => Some(Usage::Hat),
        _ => None,
    })
}

pub(crate) fn direction(value: i64, min: i64, max: i64, null: bool) -> Result<u8> {
    let step = match max.checked_sub(min) {
        Some(3) => 2,
        Some(7) => 1,
        _ => return Err(Failure::Unavailable),
    };
    if !(min..=max).contains(&value) {
        return if null {
            Ok(0)
        } else {
            Err(Failure::Unavailable)
        };
    }
    Ok(1 + (value - min) as u8 * step)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_elements_only_and_declared_hat_centers() {
        assert_eq!(control(2, 9, 1, false), Ok(Some(Usage::Button)));
        assert_eq!(control(3, 1, 0x30, false), Ok(Some(Usage::Axis)));
        assert_eq!(control(1, 1, 0x39, false), Ok(Some(Usage::Hat)));
        for kind in [129, 257, 513] {
            assert_eq!(control(kind, 9, 1, false), Ok(None));
        }
        assert!(control(4, 7, 4, false).is_err());
        assert!(control(1, 7, 4, false).is_err());
        assert_eq!(control(3, 1, 0x30, true), Ok(None));
        assert_eq!(direction(8, 0, 7, true), Ok(0));
        assert_eq!(direction(0, 1, 8, true), Ok(0));
        assert_eq!(direction(2, 1, 4, true), Ok(3));
        assert_eq!(direction(7, 0, 7, true), Ok(8));
        assert!(direction(0, 1, 8, false).is_err());
        assert!(direction(0, i64::MIN, i64::MAX, true).is_err());
    }
}
