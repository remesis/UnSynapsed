//! A manual local selection can create missing macro bodies after review,
//! without changing persistent bindings, slots or device mode.
use super::*;
use crate::catalog::{
    buttons::live::{Activation, Plan},
    units::{Scope, Unit},
};
use crate::product::Profiles;

fn plan(pid: u16, keys: [&str; 2], plate: Option<u8>, name: &str) -> Result<Plan> {
    let mut set = Profiles::default();
    let mut layers = Layers::default();
    for (index, key) in keys.into_iter().enumerate() {
        layers[index].insert(
            key.into(),
            Assignment {
                binding: Binding::new(ActionKind::MacroRepeat),
                name: Some(name.to_string()),
            },
        );
    }
    set.entries.insert("Imported".into(), layers);
    let macros = [Sequence {
        name: name.into(),
        steps: vec![Step::Down(4), Step::Up(4)],
    }];
    let mut plan = Plan::manual(
        &PRODUCTS[&pid],
        &set,
        "Imported",
        plate,
        Some(1),
        &macros,
        false,
    )?
    .unwrap();
    assert_eq!(plan.key_count(), 2);
    plan.dpi = Some([1600; 2]);
    Ok(plan)
}

#[test]
fn missing_macros_require_one_explicit_review_before_switching_basilisk_and_naga_inputs()
-> Result<()> {
    for pid in [0x85, 0xa7, 0xa8] {
        let (mut link, state) = device(pid);
        let (keys, ids, plate) = if pid == 0x85 {
            (["Button4", "Button5"], [4, 5], None)
        } else {
            state.borrow_mut().plate = 4;
            (["side-2-KEY_1", "side-2-KEY_2"], [80, 81], Some(6))
        };
        let plan = plan(pid, keys, plate, "Spell")?;
        let unit = Unit::new(pid, b"mouse", 1);
        let activation = || Activation::new(plan.clone(), unit, "Default".into());
        Scope::Device(unit).run(|| -> Result<()> {
            // An apparently free slot is still referenced by a stored button.
            state
                .borrow_mut()
                .keys
                .insert([1, ids[1], 0], vec![3, 3, 0, 1, 1, 0, 0]);
            let mut ticket = activation();
            assert!(ticket.prepare(&mut link)?);
            assert_eq!(ticket.missing().collect::<Vec<_>>(), ["Spell"]);
            assert!(state.borrow().writes.is_empty());
            ticket.approve();
            assert!(!ticket.prepare(&mut link)?);
            assert_eq!(link.macro_ids()?, [2]);
            assert_eq!(link.macro_name(2)?, "Spell");
            assert!(state.borrow().writes.iter().all(|&(class, _)| class == 6));
            state.borrow_mut().writes.clear();
            // Reusing an exact match needs no other upload or confirmation.
            let mut applied = BTreeMap::new();
            assert!(activation().apply_on(link, &mut applied)?.is_none());
            assert!(applied.contains_key(&pid));
            let s = state.borrow();
            assert_eq!(s.writes, [(2, 12), (2, 12), (4, 5)]);
            assert_eq!(s.keys[&[0, ids[0], 0]][2..4], [0, 2]);
            assert_eq!(s.keys[&[0, ids[1], 1]][2..4], [0, 2]);
            assert_eq!(s.keys[&[1, ids[1], 0]][2..4], [0, 1]);
            assert_eq!(s.slots.len(), 1);
            assert_eq!(s.active, 1);
            assert!(s.driver);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn same_name_different_events_preserves_the_original_and_checks_its_identity() -> Result<()> {
    let pid = 0x85;
    let unit = Unit::new(pid, b"mouse", 1);
    let plan = plan(pid, ["Button4", "Button5"], None, "Spell")?;
    for changed in [false, true] {
        let (mut link, state) = device(pid);
        let original = Sequence {
            name: "Spell".into(),
            steps: vec![Step::Down(5), Step::Up(5)],
        };
        let (body, count) = original.encode_and_count()?;
        link.upload_into(1, &original, &body, count)?;
        state
            .borrow_mut()
            .keys
            .insert([0, 4, 0], vec![3, 3, 0, 1, 1, 0, 0]);
        state.borrow_mut().writes.clear();
        Scope::Device(unit).run(|| -> Result<()> {
            let mut ticket = Activation::new(plan.clone(), unit, "Default".into());
            assert!(ticket.prepare(&mut link)?);
            assert!(state.borrow().writes.is_empty());
            ticket.approve();
            state.borrow_mut().changed_macro = changed;
            let mut applied = BTreeMap::new();
            let result = ticket.apply_on(link, &mut applied);
            let s = state.borrow();
            if changed {
                assert!(result.is_err());
                assert!(s.writes.is_empty());
                assert!(applied.is_empty());
            } else {
                assert!(result?.is_none());
                assert!(applied.contains_key(&pid));
                assert_eq!(s.writes.iter().filter(|&&op| op == (6, 8)).count(), 1);
                assert_eq!(s.keys[&[0, 4, 0]][2..4], [0, 2]);
                assert_eq!(s.keys[&[0, 5, 1]][2..4], [0, 2]);
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn rejected_or_changed_local_activation_never_uploads_or_assigns() -> Result<()> {
    let pid = 0xa7;
    let unit = Unit::new(pid, b"mouse", 1);
    let plan = plan(pid, ["side-2-KEY_1", "side-2-KEY_2"], Some(6), "Spell")?;
    for change in 0..10 {
        let (mut link, state) = device(pid);
        state.borrow_mut().plate = 4;
        let mut ticket = Activation::new(plan.clone(), unit, "Default".into());
        assert!(Scope::Device(unit).run(|| ticket.prepare(&mut link))?);
        if change != 0 {
            ticket.approve()
        }
        let mut arrival = unit;
        {
            let mut s = state.borrow_mut();
            match change {
                0 => {}
                1 => s.serial = b'Z',
                2 => s.driver = false,
                3 => s.plate = 3,
                4 => s.active = 2,
                5 => s.keys.get_mut(&[0, 80, 0]).unwrap()[3] ^= 1,
                6 => s.keys.get_mut(&[0, 81, 1]).unwrap()[3] ^= 1,
                7 => s.dpi.get_mut(&0).unwrap()[2] ^= 1,
                8 => arrival = Unit::new(pid, b"mouse", 2),
                _ => s.wrong_count = true,
            }
        }
        let mut applied = BTreeMap::new();
        assert!(
            Scope::Device(arrival)
                .run(|| ticket.apply_on(link, &mut applied))
                .is_err(),
            "change {change}"
        );
        assert!(state.borrow().writes.is_empty(), "change {change}");
        assert!(applied.is_empty());
    }
    Ok(())
}
