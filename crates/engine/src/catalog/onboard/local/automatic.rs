//! Only a deliberate Save can authorize a physical source. Keep this record
//! in desktop preferences, separate from profiles and imported macro data.
use super::*;
use crate::product::{Profiles, keymaps};
use ring::digest::{SHA256, digest};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Automatic {
    // Profile -> physical input ID -> compiled output, including nested macros.
    buttons: BTreeMap<String, BTreeMap<String, [u8; 32]>>,
    pub paused: bool,
}

fn stamp(p: &Product, id: &str, program: &Program) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(&(
        "local-input-v1",
        std::env::consts::OS,
        p.pid,
        p.model,
        id,
        program,
    ))?;
    Ok(digest(&SHA256, &bytes).as_ref().try_into()?)
}

impl Automatic {
    pub fn empty(&self) -> bool {
        self.buttons.is_empty()
    }
    pub fn follow(&mut self, old: &str, new: Option<&str>) {
        let previous = self.buttons.remove(old);
        if let Some(name) = new {
            self.buttons.remove(name);
            if let Some(saved) = previous {
                self.buttons.insert(name.into(), saved);
            }
        }
    }
    pub fn forget(&mut self, name: &str, ids: &[&str]) {
        if let Some(saved) = self.buttons.get_mut(name) {
            for &id in ids {
                saved.remove(id);
            }
            if saved.is_empty() {
                self.buttons.remove(name);
            }
        }
    }
    pub fn requested(&self, set: &Profiles) -> bool {
        if self.buttons.contains_key(&set.selected) {
            return true;
        }
        let Some(active) = keymaps::member(set, &set.selected) else {
            return false;
        };
        self.buttons
            .keys()
            .any(|n| keymaps::member(set, n).is_some_and(|m| m.bank == active.bank))
    }
    pub(super) fn contains(&self, name: &str, id: &str) -> bool {
        self.buttons.get(name).is_some_and(|b| b.contains_key(id))
    }
    pub(super) fn matches(&self, p: &Product, name: &str, id: &str, program: &Program) -> bool {
        self.buttons
            .get(name)
            .and_then(|b| b.get(id))
            .is_some_and(|expected| stamp(p, id, program).is_ok_and(|actual| actual == *expected))
    }
    /// Called after the local save has succeeded. An empty or cleared source
    /// must lose its approval even if a future import uses the same ID.
    pub fn record(&mut self, p: &Product, lib: &Library, eight: bool, ids: &[&str]) -> Result<()> {
        let set = lib
            .products
            .get(&p.model)
            .context("Choose a local profile first.")?;
        let name = &set.selected;
        let (raw, _) = rules_for(p, set, name, &lib.macros, eight, None);
        let saved = self.buttons.entry(name.clone()).or_default();
        for &id in ids {
            saved.remove(id);
            if let Some(input) = p
                .layout()
                .buttons
                .iter()
                .find(|b| b.id == id && b.assignment_allowed(p))
                && let Some((_, source)) = trigger(p, input, eight)
                && let Some(rule) = raw.iter().find(|r| r.trigger == source)
            {
                saved.insert(id.to_owned(), stamp(p, id, &rule.program)?);
                self.paused = false;
            }
        }
        self.buttons.retain(|_, rows| !rows.is_empty());
        Ok(())
    }
}

impl Control {
    pub(super) fn automatic(mask: u32) -> Self {
        Self {
            automatic: mask,
            ..Default::default()
        }
    }

    pub(super) fn available(&self) -> u32 {
        self.inactive.get().map_or(self.automatic, |groups| {
            groups
                .iter()
                .fold(self.automatic, |mask, (skip, _)| mask & !skip)
        })
    }

    // Preflight only independent keyboard sources on Windows, before
    // claiming a filter or changing modes. Never retry a failed capture
    // with a subset. Manual tests and grouped devices stay all-or-nothing.
    #[cfg(any(windows, test))]
    pub(super) fn open_inputs<T>(
        &self,
        pid: u16,
        rules: &[Rule],
        missing_filter: impl FnOnce(u16) -> Result<Option<&'static str>>,
        open: impl FnOnce(Vec<Trigger>) -> Result<T>,
        missing_key: impl Fn(&T, u8) -> Option<&'static str>,
    ) -> Result<T> {
        if self.automatic == 0
            || PRODUCTS[&pid].family != "Keyboard"
            || !rules
                .iter()
                .all(|r| matches!(r.trigger, Trigger::Volume { .. } | Trigger::Special(_)))
        {
            return open(rules.iter().map(|r| r.trigger).collect());
        }
        let mut inactive = Vec::new();
        let mut selected = self.automatic;
        let wheels = replacement::wheel_mask(rules) & selected;
        if wheels != 0
            && let Some(reason) = missing_filter(pid).context("Keyboard wheel")?
        {
            inactive.push((wheels, reason));
            selected &= !wheels;
        }
        let summary = |groups: &[(u32, &str)]| {
            groups
                .iter()
                .map(|(mask, why)| {
                    let inputs = rules
                        .iter()
                        .enumerate()
                        .filter_map(|(i, r)| (mask & (1 << i) != 0).then_some(r.input))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{inputs}\n{why}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        ensure!(selected != 0, "{}", summary(&inactive));
        let triggers = rules
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (selected & (1 << i) != 0).then_some(r.trigger))
            .collect();
        let device = match open(triggers) {
            Err(e) if !inactive.is_empty() => return Err(e.context(summary(&inactive))),
            result => result?,
        };
        for (i, r) in rules.iter().enumerate() {
            let bit = 1 << i;
            if selected & bit != 0
                && let Trigger::Special(code) = r.trigger
                && let Some(reason) = missing_key(&device, code)
            {
                if let Some((mask, _)) = inactive.iter_mut().find(|(_, text)| text == &reason) {
                    *mask |= bit;
                } else {
                    inactive.push((bit, reason));
                }
                selected &= !bit;
            }
        }
        ensure!(selected != 0, "{}", summary(&inactive));
        ensure!(
            self.inactive.set(inactive).is_ok(),
            "The selected controls changed"
        );
        Ok(device)
    }
    // An isolated source can start immediately. For keyboards exposing
    // both volume and scroll reports, learn the route from a real detent.
    pub(super) fn select_auto(&self, wheels: u32, media: Option<bool>) {
        let active = self.available();
        if active == 0 {
            return;
        }
        let wheels = wheels & active;
        if wheels != 0 {
            let Some(media) = media else {
                self.identifying.store(true, Ordering::Release);
                return;
            };
            let source = if media { &self.media } else { &self.pulses };
            source.store(wheels, Ordering::Release);
        }
        self.identifying.store(false, Ordering::Release);
        self.replace.store(active, Ordering::Release);
    }
    pub(super) fn activate_auto(&self) {
        let active = self.available();
        if active != 0
            && self.isolated.load(Ordering::Acquire)
            && self.replace.load(Ordering::Acquire) == active
            && !self.cancel.load(Ordering::Acquire)
        {
            self.armed.store(active, Ordering::Release);
        }
    }
}
