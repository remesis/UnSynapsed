//! Read Windows.Gaming.Input snapshots without guessing an XInput slot.
//! <https://learn.microsoft.com/windows/uwp/gaming/raw-game-controller>
use super::{Failure, Reading, Result, Unit};
use crate::catalog::winrt::Runtime;
use ::windows::{
    Gaming::Input::{GameControllerSwitchPosition, RawGameController},
    core::{Error, HSTRING},
};

fn unavailable(e: Error) -> Failure {
    if e.code() == ::windows::Win32::Foundation::E_ACCESSDENIED {
        Failure::Access
    } else {
        Failure::Unavailable
    }
}

// NonRoamableId pins the WGI controller after the initial unique match.
// It isn't a USB path. Never select an arbitrary entry when two match.
fn find(unit: Unit) -> Result<RawGameController> {
    let list = RawGameController::RawGameControllers().map_err(unavailable)?;
    let mut selected = None;
    for i in 0..list.Size().map_err(unavailable)? {
        let device = list.GetAt(i).map_err(unavailable)?;
        if device.HardwareVendorId().map_err(unavailable)? != 0x1532
            || device.HardwareProductId().map_err(unavailable)? != unit.pid
        {
            continue;
        }
        // The Serval can also report 0900 on Bluetooth. A connected
        // receiver for a newer product can legitimately report wireless.
        if matches!(unit.pid, 0x0900 | 0x0705) && device.IsWireless().map_err(unavailable)? {
            continue;
        }
        if selected.replace(device).is_some() {
            return Err(Failure::Unavailable);
        }
    }
    selected.ok_or(Failure::Unavailable)
}

pub(super) struct Controller {
    unit: Unit,
    id: HSTRING,
    _runtime: Runtime,
}

impl Controller {
    pub(super) fn open(unit: Unit) -> Result<Self> {
        let runtime = Runtime::enter().map_err(|_| Failure::Unavailable)?;
        let id = find(unit)?.NonRoamableId().map_err(unavailable)?;
        if id.is_empty() {
            return Err(Failure::Unavailable);
        }
        Ok(Self {
            unit,
            id,
            _runtime: runtime,
        })
    }

    pub(super) fn read(&mut self) -> Result<Reading> {
        let device = find(self.unit).map_err(|_| Failure::Changed)?;
        if device.NonRoamableId().map_err(unavailable)? != self.id {
            return Err(Failure::Changed);
        }
        let mut result = Reading::empty(
            device.ButtonCount().map_err(unavailable)? as usize,
            device.AxisCount().map_err(unavailable)? as usize,
            device.SwitchCount().map_err(unavailable)? as usize,
        )?;
        let mut axes = vec![0.0; result.axes.len()];
        let mut hats = vec![GameControllerSwitchPosition::Center; result.hats.len()];
        device
            .GetCurrentReading(&mut result.buttons, &mut hats, &mut axes)
            .map_err(unavailable)?;
        for (dest, raw) in result.axes.iter_mut().zip(axes) {
            *dest = raw as f32;
        }
        for (dest, raw) in result.hats.iter_mut().zip(hats) {
            *dest = u8::try_from(raw.0).map_err(|_| Failure::Unavailable)?;
        }
        Ok(result)
    }
}
