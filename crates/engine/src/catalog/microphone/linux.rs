//! Linux sound UAPI <sound/asound.h>, 64-bit ABI. Only mixer controls are
//! opened. No PCM stream, default device lookup or sound server is involved.
use super::{Control, Endpoint, Reading};
use crate::catalog::{levels, units};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

#[repr(C)]
struct Card {
    index: i32,
    pad_and_id: [u8; 20],
    driver: [u8; 16],
    other: [u8; 336],
}
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Id {
    numid: u32,
    iface: i32,
    device: u32,
    subdevice: u32,
    name: [u8; 44],
    index: u32,
}
#[repr(C)]
struct List {
    offset: u32,
    space: u32,
    used: u32,
    count: u32,
    ids: *mut Id,
    reserved: [u8; 50],
}
#[repr(C)]
struct Info {
    id: Id,
    kind: i32,
    access: u32,
    count: u32,
    owner: i32,
    // Integer min, max and step occupy the first three longs of the union.
    range: [i64; 16],
    reserved: [u8; 64],
}
#[repr(C)]
struct Values {
    id: Id,
    indirect: u32,
    pad: u32,
    channels: [i64; 128],
    reserved: [u8; 128],
}
const _: () = {
    assert!(size_of::<Card>() == 376 && std::mem::offset_of!(Card, driver) == 24);
    assert!(size_of::<Id>() == 64 && size_of::<List>() == 80);
    assert!(size_of::<Info>() == 272 && std::mem::offset_of!(Info, range) == 80);
    assert!(size_of::<Values>() == 1224 && std::mem::offset_of!(Values, channels) == 72);
};

// Keep the ioctl number and writable argument type together. The only
// pointer-bearing request is built and issued inside ids() below.
macro_rules! mixer_ioctl {
    ($name:ident, $kind:ident, $number:literal, $ty:ty) => {
        fn $name(file: &File, data: &mut $ty) -> std::io::Result<()> {
            const REQUEST: libc::Ioctl = libc::$kind::<$ty>(b'U' as u32, $number);
            // SAFETY: repr(C) records above match the kernel request, consist
            // only of integers and live across this synchronous call.
            let rc = unsafe { libc::ioctl(file.as_raw_fd(), REQUEST, data) };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
    };
}
mixer_ioctl!(card_info, _IOR, 0x01, Card);
mixer_ioctl!(info, _IOWR, 0x11, Info);
mixer_ioctl!(read_values, _IOWR, 0x12, Values);
mixer_ioctl!(write_values, _IOWR, 0x13, Values);

fn ids(file: &File) -> Result<Vec<Id>> {
    const LIST: libc::Ioctl = libc::_IOWR::<List>(b'U' as u32, 0x10);
    let mut ids = vec![
        Id {
            numid: 0,
            iface: 0,
            device: 0,
            subdevice: 0,
            name: [0; 44],
            index: 0
        };
        256
    ];
    let mut query = List {
        offset: 0,
        space: ids.len() as u32,
        used: 0,
        count: 0,
        ids: ids.as_mut_ptr(),
        reserved: [0; 50],
    };
    // SAFETY: query points to space initialized, exclusively held Ids for
    // this call. The kernel copies at most space entries and retains no pointer.
    if unsafe { libc::ioctl(file.as_raw_fd(), LIST, &mut query) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    ensure!(
        query.count == query.used && query.used as usize <= ids.len(),
        "Microphone controls unavailable"
    );
    ids.truncate(query.used as usize);
    Ok(ids)
}

fn name(buf: &[u8]) -> &[u8] {
    buf.split(|b| *b == 0).next().unwrap_or_default()
}

fn selected(pid: u16, ids: &[Id], what: Control) -> Option<Id> {
    let mut matching = ids.iter().filter(|id| {
        // SNDRV_CTL_ELEM_IFACE_MIXER. Do not guess a source when the card
        // exposes independent microphones or multiple capture paths.
        if id.iface != 2 || id.numid == 0 {
            return false;
        }
        let n = name(&id.name);
        let suffix: &[u8] = match what {
            Control::MicrophoneMute => b"Capture Switch",
            Control::MicrophoneVolume => b"Capture Volume",
            _ => return false,
        };
        match n.strip_suffix(suffix) {
            Some(b"" | b"Mic " | b"Headset Mic " | b"Microphone ") => true,
            // ALSA names the USB Audio 0402 input terminal "Headset".
            // Only these adapters use that terminal for their microphone.
            Some(b"Headset ") => matches!(pid, 0x050f | 0x0514 | 0x0a02),
            _ => false,
        }
    });
    let id = *matching.next()?;
    (matching.next().is_none() && id.index == 0 && id.device == 0 && id.subdevice == 0)
        .then_some(id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Field {
    id: Id,
    count: usize,
    min: i64,
    step: i64,
    steps: i64,
    mute: bool,
}

impl Field {
    fn parse(meta: &Info, what: Control) -> Option<Self> {
        // READWRITE. Never use inactive, locked, user-created or virtual mixers.
        let blocked = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 29);
        if meta.access & 3 != 3 || meta.access & blocked != 0 || !(1..=2).contains(&meta.count) {
            return None;
        }
        let [min, max, step, ..] = meta.range;
        // USB audio reports raw positions, often with step=0 (unspecified).
        if step < 0 || min < -65536 || max > 65536 || min >= max {
            return None;
        }
        let step = step.max(1);
        let steps = (max - min) / step;
        if (max - min) % step != 0 {
            return None;
        }
        let mute = match (what, meta.kind) {
            (Control::MicrophoneMute, 1) if min == 0 && max == 1 && steps == 1 => true,
            (Control::MicrophoneVolume, 2) if (10..=65536).contains(&steps) => false,
            _ => return None,
        };
        Some(Self {
            id: meta.id,
            count: meta.count as usize,
            min,
            step,
            steps,
            mute,
        })
    }
    fn from_card(pid: u16, file: &File, ids: &[Id], what: Control) -> Result<Self> {
        let id = selected(pid, ids, what).context("No writable USB microphone control")?;
        // SAFETY: the UAPI requires zero-filled output fields. Info contains integers only.
        let mut meta: Info = unsafe { std::mem::zeroed() };
        meta.id = id;
        info(file, &mut meta)?;
        ensure!(meta.id == id, "Microphone changed. Read again");
        Self::parse(&meta, what).context("No writable USB microphone control")
    }
    fn decode(self, raw: &[i64]) -> Result<Reading> {
        let value = *raw.first().context("Invalid microphone level")?;
        ensure!(
            raw.len() == self.count
                && raw.iter().all(|v| *v == value)
                && (self.min..=self.min + self.step * self.steps).contains(&value)
                && (value - self.min) % self.step == 0,
            "USB microphone channels differ or are outside the hardware range"
        );
        Ok(if self.mute {
            // ALSA Capture Switch is enabled at 1.
            Reading::Mute(value == 0)
        } else {
            Reading::Volume(((value - self.min) / self.step) as f32 / self.steps as f32)
        })
    }
    fn encode(self, desired: Reading) -> Result<i64> {
        Ok(match (self.mute, desired.value()?) {
            (true, super::Value::Toggle(muted)) => i64::from(!muted),
            (false, super::Value::MicrophoneVolume(percent)) => {
                self.min + ((self.steps * i64::from(percent) + 50) / 100) * self.step
            }
            _ => anyhow::bail!("Invalid microphone control"),
        })
    }
    fn current(self, file: &File) -> Result<Reading> {
        let mut raw = Values::new(self.id);
        read_values(file, &mut raw)?;
        ensure!(
            raw.id == self.id && raw.indirect == 0,
            "Microphone changed. Read again"
        );
        self.decode(&raw.channels[..self.count])
    }
}
impl Values {
    fn new(id: Id) -> Self {
        Self {
            id,
            indirect: 0,
            pad: 0,
            channels: [0; 128],
            reserved: [0; 128],
        }
    }
}

fn cards() -> impl Iterator<Item = (u32, u16)> {
    fs::read_dir("/sys/class/sound")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let index = entry
                .file_name()
                .to_str()?
                .strip_prefix("controlC")?
                .parse::<u32>()
                .ok()?;
            let (pid, _) = levels::adapter(index)?;
            super::supported(pid).then_some((index, pid))
        })
}
pub(super) fn present() -> Vec<u16> {
    cards().map(|(_, pid)| pid).collect()
}
fn select_card(pid: u16, source: impl Iterator<Item = (u32, u16)>) -> Result<u32> {
    let mut matching = source.filter_map(|(i, p)| (p == pid).then_some(i));
    let index = matching
        .next()
        .context("No active microphone on the selected USB adapter")?;
    ensure!(
        matching.next().is_none(),
        "Multiple matching microphone endpoints"
    );
    Ok(index)
}
struct Microphone {
    unit: units::Unit,
    index: u32,
    file: File,
    fields: Vec<(Control, Field)>,
}
pub(super) fn open(pid: u16) -> Result<impl Endpoint> {
    let unit = units::unique_usb(pid)?;
    let index = select_card(pid, cards())?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(format!("/dev/snd/controlC{index}"))?;
    let metadata = file.metadata()?;
    let dev = metadata.rdev();
    let sysfs = Path::new("/sys/class/sound")
        .join(format!("controlC{index}"))
        .canonicalize()?;
    ensure!(
        metadata.file_type().is_char_device()
            && Path::new("/sys/dev/char")
                .join(format!("{}:{}", libc::major(dev), libc::minor(dev)))
                .canonicalize()?
                == sysfs,
        "Microphone changed. Read again"
    );
    // SAFETY: every field of Card is an integer or byte array.
    let mut card: Card = unsafe { std::mem::zeroed() };
    card_info(&file, &mut card)?;
    ensure!(
        u32::try_from(card.index) == Ok(index) && name(&card.driver) == b"USB-Audio",
        "No active microphone on the selected USB adapter"
    );
    let ids = ids(&file)?;
    let fields = super::fields(pid)
        .filter_map(|c| Some((c, Field::from_card(pid, &file, &ids, c).ok()?)))
        .collect();
    let mic = Microphone {
        unit,
        index,
        file,
        fields,
    };
    mic.verify()?;
    Ok(mic)
}
impl Microphone {
    fn verify(&self) -> Result<()> {
        let pid = self.unit.pid;
        ensure!(
            units::unique_usb(pid)? == self.unit && select_card(pid, cards())? == self.index,
            "Microphone changed. Read again"
        );
        Ok(())
    }
    fn original(&self, c: Control) -> Result<Field> {
        self.fields
            .iter()
            .find(|(what, _)| *what == c)
            .map(|(_, v)| *v)
            .context("No writable USB microphone control")
    }
    fn field(&self, c: Control) -> Result<Field> {
        let f = self.original(c)?;
        self.verify()?;
        ensure!(
            Field::from_card(self.unit.pid, &self.file, &ids(&self.file)?, c)? == f,
            "Microphone changed. Read again"
        );
        Ok(f)
    }
    fn control(value: Reading) -> Control {
        match value {
            Reading::Mute(_) => Control::MicrophoneMute,
            Reading::Volume(_) => Control::MicrophoneVolume,
        }
    }
}
impl Endpoint for Microphone {
    fn read(&self, c: Control) -> Result<Reading> {
        self.field(c)?.current(&self.file)
    }
    fn target(&self, value: Reading) -> Result<Reading> {
        let field = self.original(Self::control(value))?;
        let raw = field.encode(value)?;
        field.decode(&[raw; 2][..field.count])
    }
    fn write(&self, value: Reading) -> Result<()> {
        let field = self.field(Self::control(value))?;
        let want = field.encode(value)?;
        let mut data = Values::new(field.id);
        data.channels[..field.count].fill(want);
        write_values(&self.file, &mut data)?;
        ensure!(
            field.current(&self.file)? == field.decode(&[want; 2][..field.count])?,
            "Microphone reported a different setting. Read again"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{PRODUCTS, Value};
    use Control::{MicrophoneMute as Mute, MicrophoneVolume as Volume};

    fn control(label: &str, kind: i32) -> Info {
        let mut name = [0; 44];
        name[..label.len()].copy_from_slice(label.as_bytes());
        let mut range = [0; 16];
        range[1] = if kind == 1 { 1 } else { 32 };
        Info {
            id: Id {
                numid: 2,
                iface: 2,
                device: 0,
                subdevice: 0,
                name,
                index: 0,
            },
            kind,
            access: 3,
            count: 2,
            owner: -1,
            range,
            reserved: [0; 64],
        }
    }

    #[test]
    fn capture_requires_unique_card_and_named_physical_control() {
        let inventory = [(9, 0x529), (10, 0x542), (11, 0x542)];
        assert_eq!(select_card(0x529, inventory.into_iter()).unwrap(), 9);
        assert!(select_card(0x542, inventory.into_iter()).is_err());
        assert!(select_card(0x543, inventory.into_iter()).is_err());
        for pid in [
            0x524, 0x529, 0x52d, 0x531, 0x536, 0x542, 0x543, 0x58c, 0xe01,
        ] {
            assert!(super::super::supported(pid));
            for control in super::super::fields(pid) {
                assert!(PRODUCTS[&pid].controls.contains(&control));
            }
        }
        for pid in [0x52c, 0x546, 0xf1b, 0x0] {
            assert!(!super::super::supported(pid));
        }
        for label in [
            "Mic Playback Volume",
            "Mic Boost",
            "Mic Monitor Capture Volume",
            "Headphone Capture Volume",
            "Line Capture Volume",
            "Auto Gain Control",
            "Capture Switch",
        ] {
            assert!(selected(0x529, &[control(label, 2).id], Volume).is_none());
        }
        let mut one = control("Mic Capture Volume", 2);
        let two = control("Capture Volume", 2).id;
        assert!(selected(0x529, &[one.id, two], Volume).is_none());
        assert!(selected(0xe01, &[one.id], Volume).is_some());
        let headset = control("Headset Capture Volume", 2).id;
        let switch = control("Headset Capture Switch", 1).id;
        for pid in [0x50f, 0x514, 0xa02] {
            assert!(selected(pid, &[headset, switch], Volume).is_some());
            assert!(selected(pid, &[headset, switch], Mute).is_some());
            assert!(selected(pid, &[headset, one.id], Volume).is_none());
            assert!(selected(pid, &[control("Headset Playback Volume", 2).id], Volume).is_none());
        }
        assert!(selected(0xe01, &[headset], Volume).is_none());
        one.id.iface = 3;
        assert!(selected(0x529, &[one.id], Volume).is_none());
        for flag in [0, 1, 2, 3 | 256, 3 | 512, 3 | (1 << 29)] {
            one.access = flag;
            assert!(Field::parse(&one, Volume).is_none());
        }
    }
    #[test]
    fn capture_switch_is_active_high_and_never_guesses_a_mixed_state() {
        let meta = control("Headset Mic Capture Switch", 1);
        assert!(selected(0x529, &[meta.id], Mute).is_some());
        let f = Field::parse(&meta, Mute).unwrap();
        for (raw, muted) in [(1, false), (0, true)] {
            assert_eq!(f.encode(Reading::Mute(muted)).unwrap(), raw);
            assert_eq!(f.decode(&[raw, raw]).unwrap(), Reading::Mute(muted));
        }
        assert!(f.decode(&[0, 1]).is_err());
        assert!(f.decode(&[2, 2]).is_err());
        assert!(f.encode(Reading::Volume(0.)).is_err());
        assert!(Field::parse(&meta, Volume).is_none());
    }
    #[test]
    fn microphone_level_maps_to_nearest_step_without_changing_balance() {
        let mut m = control("Microphone Capture Volume", 2);
        m.range[..3].copy_from_slice(&[-32, 32, 2]);
        let f = Field::parse(&m, Volume).unwrap();
        for (pct, raw, actual) in [
            (0, -32, 0),
            (25, -16, 25),
            (33, -10, 34),
            (49, 0, 50),
            (100, 32, 100),
        ] {
            assert_eq!(f.encode(Reading::Volume(pct as f32 / 100.)).unwrap(), raw);
            assert_eq!(
                f.decode(&[raw, raw]).unwrap().value().unwrap(),
                Value::MicrophoneVolume(actual)
            );
        }
        for bad in [[0, 2], [1, 1], [-34, -34], [34, 34]] {
            assert!(f.decode(&bad).is_err())
        }
        for (min, max, step) in [
            (2, 0, 1),
            (0, 1, 0),
            (0, 15, 2),
            (0, 15, -1),
            (i64::MIN, i64::MAX, 1),
        ] {
            m.range[..3].copy_from_slice(&[min, max, step]);
            assert!(Field::parse(&m, Volume).is_none());
        }
    }
}
