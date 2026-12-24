//! Read Apple Silicon die temperatures from the system management controller.
//! Uses only the info, index and read commands. Never writes a key.
use super::{Sensor, Temperatures, deci};
use std::{
    ffi::{c_char, c_void},
    sync::{Mutex, PoisonError},
};

const READ: u8 = 5;
const KEY_AT: u8 = 8;
const INFO: u8 = 9;
const SELECTOR: u32 = 2;
const FLOAT: u32 = u32::from_be_bytes(*b"flt ");

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *const c_void) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connection: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}

/// The controller's fixed 80-byte request and reply.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Message {
    key: u32,
    version: [u8; 8],
    limits: [u8; 16],
    size: u32,
    kind: u32,
    attributes: [u8; 4],
    result: u8,
    status: u8,
    command: u8,
    index: u32,
    bytes: [u8; 32],
}
const _: () = assert!(size_of::<Message>() == 80);

struct Controller {
    connection: u32,
    cpu: Vec<u32>,
    gpu: Vec<u32>,
}
impl Controller {
    fn open() -> Option<Self> {
        let mut connection = 0;
        // SAFETY: IOServiceGetMatchingService consumes the dictionary. The
        // service is released once and the connection is closed by Drop.
        unsafe {
            let service = IOServiceGetMatchingService(0, IOServiceMatching(c"AppleSMC".as_ptr()));
            if service == 0 {
                return None;
            }
            let status = IOServiceOpen(
                service,
                mach2::traps::mach_task_self(),
                0,
                &raw mut connection,
            );
            IOObjectRelease(service);
            if status != 0 {
                return None;
            }
        }
        let mut this = Self {
            connection,
            cpu: vec![],
            gpu: vec![],
        };
        let count = u32::from_be_bytes(this.value(u32::from_be_bytes(*b"#KEY"))?.1);
        // Keys are sorted, so skip straight to the temperatures.
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = low + (high - low) / 2;
            if this.key_at(middle)? < u32::from_be_bytes(*b"T\0\0\0") {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let keys = (low..count)
            .map_while(|i| this.key_at(i).filter(|k| k.to_be_bytes()[0] == b'T'))
            .collect::<Vec<_>>();
        (this.cpu, this.gpu) = cores(&keys);
        Some(this)
    }
    fn call(&self, input: Message) -> Option<Message> {
        let mut output = Message::default();
        let mut size = size_of::<Message>();
        // SAFETY: Both buffers are live, initialized and exactly 80 bytes.
        let status = unsafe {
            IOConnectCallStructMethod(
                self.connection,
                SELECTOR,
                (&raw const input).cast(),
                size_of::<Message>(),
                (&raw mut output).cast(),
                &raw mut size,
            )
        };
        (status == 0 && output.result == 0 && size == size_of::<Message>()).then_some(output)
    }
    fn key_at(&self, index: u32) -> Option<u32> {
        let reply = self.call(Message {
            command: KEY_AT,
            index,
            ..Default::default()
        })?;
        Some(reply.key)
    }
    fn value(&self, key: u32) -> Option<(u32, [u8; 4])> {
        let info = self.call(Message {
            key,
            command: INFO,
            ..Default::default()
        })?;
        if info.size != 4 {
            return None;
        }
        let reply = self.call(Message {
            key,
            size: info.size,
            command: READ,
            ..Default::default()
        })?;
        Some((info.kind, *reply.bytes.first_chunk()?))
    }
    fn average(&self, keys: &[u32]) -> Option<u16> {
        average(keys.iter().filter_map(|&key| {
            let (kind, bytes) = self.value(key)?;
            (kind == FLOAT).then(|| f32::from_le_bytes(bytes))
        }))
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        // SAFETY: This is the only owner of the open connection.
        unsafe { IOServiceClose(self.connection) };
    }
}

/// Tp and Te are performance and efficiency cores. Tg is the GPU. Some
/// chips mix both under other names, so require a performance core.
fn cores(keys: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let named = |prefix: &[u8; 2]| {
        keys.iter()
            .copied()
            .filter(|k| k.to_be_bytes()[..2] == *prefix)
            .collect::<Vec<_>>()
    };
    let mut cpu = named(b"Tp");
    if !cpu.is_empty() {
        cpu.extend(named(b"Te"));
    }
    (cpu, named(b"Tg"))
}
/// A sleeping core reports zero or a negative value. Leave it out.
fn average(values: impl Iterator<Item = f32>) -> Option<u16> {
    let (sum, n) = values
        .filter(|v| (10.0..=120.).contains(v))
        .fold((0., 0u32), |(sum, n), v| (sum + f64::from(v), n + 1));
    (n > 0).then(|| deci(sum / f64::from(n))).flatten()
}

pub fn sample(sensor: Sensor) -> Temperatures {
    static CONTROLLER: Mutex<Option<Controller>> = Mutex::new(None);
    if crate::TEST_SUPPORT {
        return Temperatures::default();
    }
    let mut slot = CONTROLLER.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Controller::open();
    }
    let Some(controller) = slot.as_ref() else {
        return Temperatures::default();
    };
    let result = Temperatures {
        cpu: sensor
            .cpu()
            .then(|| controller.average(&controller.cpu))
            .flatten(),
        gpu: sensor
            .gpu()
            .then(|| controller.average(&controller.gpu))
            .flatten(),
    };
    // Reopen after a failure, for example when the connection closes.
    if result.cpu.is_none() && result.gpu.is_none() {
        *slot = None;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys(names: &[&[u8; 4]]) -> Vec<u32> {
        names.iter().map(|n| u32::from_be_bytes(**n)).collect()
    }
    #[test]
    fn groups_cores_by_name() {
        let all = keys(&[b"TB0T", b"Te04", b"Tg04", b"Tg0C", b"Tp00", b"Ts0P"]);
        assert_eq!(
            cores(&all),
            (keys(&[b"Tp00", b"Te04"]), keys(&[b"Tg04", b"Tg0C"]))
        );
        // Efficiency cores alone would understate the CPU.
        assert_eq!(cores(&keys(&[b"Te04", b"Tf04"])), (vec![], vec![]));
    }
    #[test]
    fn averages_only_plausible_values() {
        assert_eq!(
            average([50., 60., 0., -4., f32::NAN, 300.].into_iter()),
            Some(550)
        );
        assert_eq!(average([0., f32::INFINITY].into_iter()), None);
        assert_eq!(average(std::iter::empty()), None);
    }
}
