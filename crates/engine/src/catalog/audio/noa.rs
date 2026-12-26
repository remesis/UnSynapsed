//! Numbered USB reports for the Leviathan V2 family. Exercise the same
//! transaction matching as the real feature-report transport.
use super::*;
use crate::{
    catalog::{
        Control, Value, effect_control,
        listening::{Field, Mode},
        regions,
    },
    link::Link,
};
use std::{cell::RefCell, rc::Rc};

#[test]
fn noa_wraps_before_31_and_keeps_the_counter_local_to_each_connection() -> Result<()> {
    let mut probe = [0; 90];
    probe[..8].copy_from_slice(&[0, 31, 0, 0, 0, 80, 15, 0x80]);
    for (pid, report, size) in [
        (0x532, 8, 65),
        (0x548, 8, 65),
        (0x54a, 7, 91),
        (0x5a3, 8, 64),
    ] {
        let layout = layout(pid).unwrap();
        let mut sequence = None;
        for tx in (0..=30).chain(0..=1) {
            let wire = layout.request(&probe, &mut sequence)?;
            assert_eq!(layout.size, size);
            assert_eq!(&wire[..9], &[report, 0, tx, 0, 0, 0, 80, 15, 0x80]);
            assert_eq!(wire[size - 2], 80 ^ 15 ^ 0x80);
            assert_eq!(sequence, Some([tx, 15, 0x80]));
        }
        assert_eq!(layout.request(&probe, &mut None)?[2], 0);
        let mut invalid = probe;
        invalid[1] = 0;
        assert!(layout.request(&invalid, &mut sequence).is_err());
        assert_eq!(sequence, Some([1, 15, 0x80]));
    }
    // A different family can use the same report ID and size.
    let mut sequence = None;
    let mut eq = probe;
    eq[5..8].copy_from_slice(&[2, 8, 0x82]);
    assert_eq!(layout(v2::PRO).unwrap().request(&eq, &mut sequence)?[2], 31);
    assert_eq!(sequence, Some([31, 8, 0x82]));
    Ok(())
}

#[test]
fn noa_never_promotes_a_stale_transaction_or_corrupt_reply() -> Result<()> {
    let layout = layout(0x548).unwrap();
    let mut wire = [0; 65];
    wire[..11].copy_from_slice(&[8, 2, 5, 0, 0, 0, 2, 8, 0x87, 1, 4]);
    wire[63] = 2 ^ 8 ^ 0x87 ^ 1 ^ 4;
    for (start, end) in [(0, 65), (1, 65), (0, 64)] {
        let mut calls = 0;
        let reply = layout.receive(Some([5, 8, 0x87]), |bytes| {
            let n = end - start;
            bytes[..n].copy_from_slice(&wire[start..end]);
            if calls == 0 {
                bytes[2 - start] = 4;
                bytes[10 - start] = 3;
                bytes[63 - start] ^= 4 ^ 3;
            }
            calls += 1;
            Ok(n)
        })?;
        assert_eq!(calls, 2);
        assert_eq!(&reply[..10], &[2, 31, 0, 0, 0, 2, 8, 0x87, 1, 4]);
    }
    for (index, bad, attempts) in [(2, 4, 10), (2, 31, 10), (63, 0, 1), (6, 80, 1)] {
        let mut calls = 0;
        let reply = layout.receive(Some([5, 8, 0x87]), |bytes| {
            calls += 1;
            bytes.copy_from_slice(&wire);
            bytes[index] = bad;
            Ok(bytes.len())
        });
        let error = reply.unwrap_err().to_string();
        assert_eq!(
            error,
            match index {
                2 => "No matching reply to 05 08/87. Wake the device and close other controllers",
                63 => "Invalid checksum for audio reply 08/87 (transaction 05, status 02)",
                6 => "Audio reply 08/87 declares 80 data bytes, but only 54 fit",
                _ => unreachable!(),
            }
        );
        assert_eq!(calls, attempts);
    }
    Ok(())
}

const PRO: u16 = 0x548;
const OUTPUT: Control = Control::Listening(Field::Output);
const ZONE: Control = Control::Zone { tx: 31, zone: 10 };
const RED: Value = Value::Effect(1, [255, 0, 0]);

#[derive(Default)]
struct State {
    writes: Vec<Vec<u8>>,
    reject: Option<[u8; 2]>,
    red: bool,
    headset: bool,
    bass: u8,
}
struct Noa {
    sequence: Option<[u8; 3]>,
    wire: [u8; 91],
    state: Rc<RefCell<State>>,
}
impl Transport for Noa {
    fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
        self.wire = layout(PRO).unwrap().request(packet, &mut self.sequence)?;
        let wire = &mut self.wire;
        let mut s = self.state.borrow_mut();
        assert_eq!(wire[0], 8);
        assert!(wire[2] < 31);
        assert_eq!(wire[63], xor(&wire[3..63]));
        if wire[8] < 128 {
            s.writes.push(wire[6..9 + usize::from(wire[6])].to_vec());
        }
        let data = match wire[6..11] {
            [80, 15, 0x80, 0, 0] => vec![10, 0, 0, 0, 0],
            [80, 15, 0x81, 10, 0] => vec![10, 0, 1, 3],
            [80, 15, 0x82, 0, 10] if s.red => vec![0, 10, 1, 0, 0, 1, 255, 0, 0],
            [80, 15, 0x82, 0, 10] => vec![0, 10, 3, 0, 0, 0],
            [3, 15, 0x84, 0, 10] => vec![0, 10, 100],
            [2, 8, 0x87, 1, 0] => vec![1, s.bass],
            [2, 8, 0x91, 1, 0] => vec![1, u8::from(s.headset)],
            [9, 15, 2, 0, 10] => {
                assert_eq!(&wire[11..18], &[1, 0, 0, 1, 255, 0, 0]);
                s.red = true;
                vec![]
            }
            [2, 8, 7, 1, n @ 1..=7] => {
                s.bass = n;
                vec![]
            }
            [2, 8, 17, 1, 1] => {
                s.headset = true;
                vec![]
            }
            _ => panic!("unexpected Noa report {:?}", &wire[..11]),
        };
        wire[1] = 2;
        wire[6] = data.len() as u8;
        wire[9..63].fill(0);
        wire[9..9 + data.len()].copy_from_slice(&data);
        wire[63] = xor(&wire[3..63]);
        if s.reject == Some([wire[7], wire[8]]) {
            wire[63] ^= 1;
        }
        Ok(())
    }

    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut calls = 0;
        layout(PRO).unwrap().receive(self.sequence, |bytes| {
            bytes.copy_from_slice(&self.wire[..65]);
            // Unfinished frames can still advertise an 80-byte request
            // length on this 65-byte report. Never read their data.
            if calls < 2 {
                bytes[1] = calls;
                bytes[6] = 80;
                bytes[63] ^= 1;
            }
            calls += 1;
            Ok(bytes.len())
        })
    }
}

#[test]
fn leviathan_v2_pro_discovers_static_and_confirms_each_edit_once() -> Result<()> {
    let state = Rc::new(RefCell::new(State {
        bass: 4,
        ..State::default()
    }));
    let mut link = Link {
        pid: PRO,
        io: Box::new(Noa {
            sequence: None,
            wire: [0; 91],
            state: state.clone(),
        }),
    };
    state.borrow_mut().reject = Some([15, 0x80]);
    assert!(regions(&mut link, 31).is_err());
    state.borrow_mut().reject = None;
    assert_eq!(regions(&mut link, 31)?, [ZONE]);
    assert_eq!(ZONE.read(&mut link)?, Value::Brightness(100));
    let effect = effect_control(&mut link, 31, 10)?;
    for (control, op, old, new) in [
        (effect, [15, 0x82], Value::Effect(3, [0; 3]), RED),
        (
            Control::Subwoofer,
            [8, 0x87],
            Value::Subwoofer(4),
            Value::Subwoofer(7),
        ),
        (
            OUTPUT,
            [8, 0x91],
            Value::AudioMode(Mode::Soundbar),
            Value::AudioMode(Mode::Headset),
        ),
    ] {
        assert_eq!(control.read(&mut link)?, old);
        let count = state.borrow().writes.len();
        state.borrow_mut().reject = Some(op);
        assert!(control.change(&mut link, old, new).is_err());
        assert_eq!(state.borrow().writes.len(), count);
        state.borrow_mut().reject = None;
        control.change(&mut link, old, new)?;
        assert_eq!(control.read(&mut link)?, new);
    }
    assert_eq!(
        state.borrow().writes,
        [
            vec![9, 15, 2, 0, 10, 1, 0, 0, 1, 255, 0, 0],
            vec![2, 8, 7, 1, 7],
            vec![2, 8, 17, 1, 1],
        ]
    );
    Ok(())
}
