//! Use IOHIDDeviceGetValue only on input elements. Apple documents immediate
//! input reads, whereas a feature element would issue a device report.
//! <https://github.com/apple-oss-distributions/IOKitUser/blob/main/hid.subproj/IOHIDDevice.h>
use super::{Device, Owned, Ref, devices, is_usb, null, open_handle, ports, prop};
use crate::catalog::{
    gamepad::input::{
        Failure, Reading,
        hid::{self, Usage},
        normalize,
    },
    units::Unit,
};
type Result<T> = std::result::Result<T, Failure>;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(a: Ref) -> isize;
    fn CFArrayGetValueAtIndex(a: Ref, index: isize) -> Ref;
}
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDDeviceCopyMatchingElements(device: Ref, matching: Ref, options: u32) -> Ref;
    fn IOHIDElementGetType(element: Ref) -> u32;
    fn IOHIDElementGetUsagePage(element: Ref) -> u32;
    fn IOHIDElementGetUsage(element: Ref) -> u32;
    fn IOHIDElementIsRelative(element: Ref) -> u8;
    fn IOHIDElementHasNullState(element: Ref) -> u8;
    fn IOHIDElementGetLogicalMin(element: Ref) -> isize;
    fn IOHIDElementGetLogicalMax(element: Ref) -> isize;
    fn IOHIDDeviceGetValue(device: Ref, element: Ref, value: *mut Ref) -> i32;
    fn IOHIDValueGetIntegerValue(value: Ref) -> isize;
}

struct Element {
    raw: Ref,
    usage: Usage,
    min: i64,
    max: i64,
    null: bool,
}

pub(crate) struct Controller {
    controls: Vec<Element>,
    _elements: Owned,
    device: Device,
}

impl Controller {
    pub(crate) fn open(unit: Unit) -> Result<Self> {
        // This optional test never asks for Input Monitoring.
        if !objc2_core_graphics::CGPreflightListenEventAccess() {
            return Err(Failure::Access);
        }
        let mut candidates = devices()
            .map_err(|_| Failure::Unavailable)?
            .into_iter()
            .filter(|d| {
                prop(d, c"VendorID") == 0x1532
                    && prop(d, c"ProductID") == i32::from(unit.pid)
                    && prop(d, c"PrimaryUsagePage") == 1
                    && matches!(prop(d, c"PrimaryUsage"), 4 | 5)
                    && is_usb(d).unwrap_or(false)
                    && ports::hid_parent(d) == Some(unit)
            });
        let candidate = candidates.next().ok_or(Failure::Unavailable)?;
        if candidates.next().is_some() {
            return Err(Failure::Unavailable);
        }
        let device = open_handle(candidate, 0).map_err(|_| Failure::Unavailable)?;
        let mut controls = Vec::new();
        // SAFETY: Copy returns +1. The retained array owns every borrowed
        // element and outlives all reads on this same worker thread.
        let elements = unsafe {
            let raw = IOHIDDeviceCopyMatchingElements(device.0.0, null(), 0);
            if raw.is_null() {
                return Err(Failure::Unavailable);
            }
            let elements = Owned(raw);
            let n = CFArrayGetCount(raw);
            if !(1..=4096).contains(&n) {
                return Err(Failure::Unavailable);
            }
            for i in 0..n {
                let element = CFArrayGetValueAtIndex(raw, i);
                if element.is_null() {
                    return Err(Failure::Unavailable);
                }
                let Some(usage) = hid::control(
                    IOHIDElementGetType(element),
                    IOHIDElementGetUsagePage(element),
                    IOHIDElementGetUsage(element),
                    IOHIDElementIsRelative(element) != 0,
                )?
                else {
                    continue;
                };
                controls.push(Element {
                    raw: element,
                    usage,
                    min: IOHIDElementGetLogicalMin(element) as i64,
                    max: IOHIDElementGetLogicalMax(element) as i64,
                    null: IOHIDElementHasNullState(element) != 0,
                });
            }
            elements
        };
        Ok(Self {
            controls,
            _elements: elements,
            device,
        })
    }

    pub(crate) fn read(&mut self) -> Result<Reading> {
        let count = |usage| self.controls.iter().filter(|e| e.usage == usage).count();
        let mut result =
            Reading::empty(count(Usage::Button), count(Usage::Axis), count(Usage::Hat))?;
        let mut buttons = result.buttons.iter_mut();
        let mut axes = result.axes.iter_mut();
        let mut hats = result.hats.iter_mut();
        for e in &self.controls {
            // SAFETY: only retained input elements on this open device.
            // Read the borrowed integer before the next GetValue call.
            let value = unsafe {
                let mut raw = null();
                if IOHIDDeviceGetValue(self.device.0.0, e.raw, &mut raw) != 0 || raw.is_null() {
                    return Err(Failure::Changed);
                }
                IOHIDValueGetIntegerValue(raw) as i64
            };
            match e.usage {
                Usage::Button => *buttons.next().unwrap() = value != 0,
                Usage::Axis => *axes.next().unwrap() = normalize(value, e.min, e.max)?,
                Usage::Hat => *hats.next().unwrap() = hid::direction(value, e.min, e.max, e.null)?,
            }
        }
        Ok(result)
    }
}
