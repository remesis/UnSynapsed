//! A new horizontal-scroll shortcut needs a working mouse trigger. Reserve
//! its key for the duration of the write, without publishing a global action
//! or a local function-key assignment until the mouse confirms the edit.
use super::*;
use crate::{
    catalog::{buttons, units::Unit},
    product::Profiles,
};

pub(in crate::ui::shortcuts) struct PendingScroll {
    pub(in crate::ui::shortcuts) link: Link,
    target: buttons::Target,
    unit: Unit,
    plate: Option<u8>,
    slot: Option<Slot>,
    active: Option<u8>,
    before: Option<Profiles>,
    after: Profiles,
}

impl State {
    pub(in crate::ui) fn wait_for_scroll_button(
        &mut self,
        binding: &Binding,
        unavailable: bool,
    ) -> bool {
        self.inline.waiting_for_button = unavailable && self.proposed_scroll(binding);
        self.inline.waiting_for_button
    }
    pub(in crate::ui) fn proposed_scroll(&self, binding: &Binding) -> bool {
        self.inline.link.as_ref().is_some_and(|link| {
            matches!(link.action, Destination::HorizontalScroll { .. })
                && link.chord.binding() == *binding
        })
    }
}

impl PendingScroll {
    fn prepare(app: &App, job: &Job, mut next: Library, key: &str) -> Option<Self> {
        let Job::Button(target, Some(edit)) = job else {
            return None;
        };
        let link = app.shortcuts.inline.link.as_ref()?;
        let Destination::HorizontalScroll { model, .. } = link.action else {
            return None;
        };
        let p = PRODUCTS.get(&target.pid)?;
        let after = next.products.remove(&model)?;
        let assignment = after.entries.get(&after.selected)?[usize::from(target.shift)].get(key)?;
        let input = p.layout().buttons.iter().find(|b| b.id == key)?;
        if app.pending.is_some()
            || app.shortcuts.scroll.is_some()
            || app.closing
            || app.stopped
            || app.load_error.is_some()
            || p.family != "Mouse"
            || p.model != model
            || buttons::physical(p, &input.input, &input.view) != Some(target.id)
            || app.hardware.selected != Some(target.pid)
            || !app.hardware.connected.contains(&target.pid)
            || !app.product.current_button(*target, edit.old)
            || app.catalog_preview(target.pid) && !app.live_catalog_profile(target.pid)
            || app.inactive_catalog_edit(job)
            || edit.profile != after.selected
            || edit.binding != link.chord.binding()
            || edit.binding != assignment.binding
        {
            return None;
        }
        Some(Self {
            link: link.clone(),
            target: *target,
            unit: app.hardware.arrival(target.pid)?,
            plate: app.hardware.plates.get(&target.pid).copied(),
            slot: app.switching.identities.get(&target.pid).cloned(),
            active: app.active_catalog_slot(target.pid),
            before: app.library.products.get(&model).cloned(),
            after,
        })
    }

    fn verified(&self, app: &App, reply: &Reply) -> bool {
        let Reply::Button(target, Ok(report), true, _) = reply else {
            return false;
        };
        let Destination::HorizontalScroll { model, .. } = self.link.action else {
            return false;
        };
        let pid = self.target.pid;
        target == &self.target
            && !app.closing
            && !app.stopped
            && app.load_error.is_none()
            && app.hardware.connected.contains(&pid)
            && app.hardware.arrival(pid) == Some(self.unit)
            && app.hardware.plates.get(&pid).copied() == self.plate
            && app.switching.identities.get(&pid) == self.slot.as_ref()
            && app.active_catalog_slot(pid) == self.active
            && app.library.products.get(&model) == self.before.as_ref()
            && self
                .link
                .chord
                .binding()
                .encode()
                .is_ok_and(|expected| key_action(*report) == key_action(expected))
            && app.find_chord(&self.link.action, Some(self.link.chord)) == Some(self.link.chord)
    }

    fn proposal(self, app: &App, reply: &Reply) -> Option<(Library, Vec<Link>)> {
        if !self.verified(app, reply) {
            return None;
        }
        let Destination::HorizontalScroll { model, .. } = self.link.action else {
            return None;
        };
        let mut links = app.global_links().to_vec();
        links.push(self.link);
        let mut next = app.library.clone();
        next.products.insert(model, self.after);
        Some((next, links))
    }

    fn publish(self, app: &mut App, reply: &Reply) -> bool {
        #[cfg(target_os = "linux")]
        if crate::hotkeys::wayland::session()
            && let Some(kind) = self.link.action.portal_kind()
            && !app.shortcuts.registry.approved(self.link.chord, kind)
        {
            return false;
        }
        let Some((next, links)) = self.proposal(app, reply) else {
            return false;
        };
        if !app.reserve_new_links(&links) {
            return false;
        }
        // Publishing last prevents a preferences-only shortcut if the
        // profile was changed or could not be saved on this computer.
        app.update_library(next) && app.save_global_links(links)
    }
}

impl App {
    pub(in crate::ui) fn start_scroll_save(
        &mut self,
        job: Option<Job>,
        next: Library,
        key: &str,
    ) -> bool {
        let Some((pending, job)) =
            job.and_then(|job| Some((PendingScroll::prepare(self, &job, next, key)?, job)))
        else {
            self.info("Read the button on the active mouse before saving this shortcut.");
            return false;
        };
        let Some(links) = self.checked_button_link(&pending.link) else {
            return false;
        };
        if !self.reserve_new_links(&links) {
            return false;
        }
        self.send(job);
        if self.pending.is_none() {
            self.restore_shortcut_keys();
            return false;
        }
        self.shortcuts.scroll = Some(Box::new(pending));
        true
    }

    // Only called on completion of this workspace's one foreground job.
    pub(in crate::ui) fn finish_scroll_save(&mut self, reply: &Reply) -> bool {
        let Some(pending) = self.shortcuts.scroll.take() else {
            return true;
        };
        if pending.publish(self, reply) {
            return true;
        }
        self.restore_shortcut_keys();
        if matches!(reply, Reply::Button(_, Err(_), true, _)) {
            // Keep the original diagnostic, including any layer refusal.
            return true;
        }
        self.hardware.message =
            "No scroll shortcut was added. Read the button before retrying.".into();
        if self.desk.message.is_none() {
            self.info(self.hardware.message.clone());
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::Assignment;

    // Keep publication separate. These tests never register a desktop
    // shortcut, submit a hardware request or save to the user's library.
    fn proposed(pid: u16, id: u8) -> (App, Job, Library, &'static str) {
        let mut app = App::workspace(&Context::default());
        let model = PRODUCTS[&pid].model;
        app.open_product(pid);
        app.hardware.connected.push(pid);
        app.hardware
            .arrivals
            .insert(pid, Unit::new(pid, b"mouse", 1));
        app.hardware.plates.insert(pid, 12);
        app.switching.observed.insert(pid, 2);
        app.switching
            .identities
            .insert(pid, Slot::named(2, "Example"));
        let target = buttons::Target {
            pid,
            id,
            shift: false,
        };
        let old = Binding {
            value: id.into(),
            ..Binding::new(ActionKind::Mouse)
        }
        .encode()
        .unwrap();
        app.receive_catalog_button(target, Ok(old), false, None);
        let binding = app
            .propose(Destination::HorizontalScroll {
                model,
                right: id == 10,
            })
            .unwrap();
        assert!(app.shortcuts.proposed_scroll(&binding));
        let key = if id == 9 { "ScrollUp" } else { "ScrollDown" };
        let mut next = app.library.clone();
        let set = next.products.entry(model).or_default();
        set.entries.get_mut(&set.selected).unwrap()[0].insert(
            key.into(),
            Assignment {
                binding: binding.clone(),
                name: None,
            },
        );
        let job = Job::Button(
            target,
            Some(buttons::Edit {
                old,
                binding,
                sequence: None,
                profile: set.selected.clone(),
                upload: None,
                overlay: None,
            }),
        );
        (app, job, next, key)
    }

    #[test]
    fn naga_scroll_requires_a_verified_write_for_the_selected_button() {
        for pid in [0x8f, 0x90] {
            for id in [9, 10] {
                let (mut app, job, next, key) = proposed(pid, id);
                let candidate = || PendingScroll::prepare(&app, &job, next.clone(), key).unwrap();
                let target = candidate().target;
                let report = candidate().link.chord.binding().encode().unwrap();
                assert_eq!(report[0], 2); // keyboard function, not a mouse action
                assert!((104..=115).contains(&report[3]));
                let same = Reply::Button(target, Ok(report), true, None);
                let (profile, links) = candidate().proposal(&app, &same).unwrap();
                assert_eq!(profile, next);
                assert_eq!(links, [candidate().link]);
                for reply in [
                    Reply::Button(
                        target,
                        Err("Cannot distinguish Standard and HyperShift".into()),
                        true,
                        None,
                    ),
                    Reply::Button(target, Ok(report), false, None),
                    Reply::Button(
                        buttons::Target {
                            shift: true,
                            ..target
                        },
                        Ok(report),
                        true,
                        None,
                    ),
                    Reply::Button(buttons::Target { id: 52, ..target }, Ok(report), true, None),
                    Reply::Button(target, Ok([2, 2, 0, 4, 0, 0, 0]), true, None),
                ] {
                    assert!(candidate().proposal(&app, &reply).is_none());
                }
                assert!(!app.start_scroll_save(None, next, key));
                assert!(app.hardware.connected.contains(&pid));
                assert!(app.shortcuts.scroll.is_none() && app.global_links().is_empty());
                assert!(app.pending.is_none() && app.library.products.is_empty());
            }
        }
    }

    #[test]
    fn late_scroll_reply_rechecks_arrival_slot_plate_profile_and_shortcut() {
        let pid = 0x90;
        let (mut app, job, next, key) = proposed(pid, 9);
        let candidate = |a: &App| PendingScroll::prepare(a, &job, next.clone(), key).unwrap();
        let trigger = candidate(&app).link.chord;
        let reply = Reply::Button(
            candidate(&app).target,
            Ok(trigger.binding().encode().unwrap()),
            true,
            None,
        );
        let saved = candidate(&app);
        app.hardware
            .arrivals
            .insert(pid, Unit::new(pid, b"mouse", 2));
        assert!(saved.proposal(&app, &reply).is_none());
        let saved = candidate(&app);
        app.switching
            .identities
            .insert(pid, Slot::named(2, "Different"));
        assert!(saved.proposal(&app, &reply).is_none());
        let saved = candidate(&app);
        app.switching.observed.insert(pid, 3);
        assert!(saved.proposal(&app, &reply).is_none());
        let saved = candidate(&app);
        app.hardware.plates.insert(pid, 6);
        assert!(saved.proposal(&app, &reply).is_none());
        let saved = candidate(&app);
        app.library.products.insert(0x8f, Profiles::default());
        assert!(saved.proposal(&app, &reply).is_none());
        let saved = candidate(&app);
        app.shortcuts
            .unavailable
            .insert(Chord { mods: 2, ..trigger });
        assert!(saved.proposal(&app, &reply).is_none());
        assert!(app.global_links().is_empty() && app.pending.is_none());
    }
}
