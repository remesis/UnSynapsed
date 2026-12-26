//! Inter-device bindings are ordinary function keys on the device. The
//! matching action lives in this computer's shortcut library. Only Save
//! persists it. On Wayland a proposed shortcut needs desktop approval first.
use super::*;
use crate::ui::assignment::Extra;
mod scroll;
pub(super) use scroll::PendingScroll;

#[derive(Default)]
pub(super) struct Inline {
    pub(super) panel: Option<Extra>,
    pub(super) sound: sound::Picker,
    pub(super) link: Option<Link>,
    pub(super) waiting_for_button: bool,
    previous: Option<Link>,
    mouse6_target: Option<u16>,
    sequence: Option<String>,
    method: Playback,
    original_macro: Option<(String, Playback)>,
    picker: Option<launch::Picker>,
    block: Option<text::Block>,
    programs: apps::Picker,
    maps: keymaps::Picker,
    slot: Option<Slot>,
    scene: Option<(crate::studio::Output, String)>,
    pub(super) error: Option<String>,
    pub(super) rejected_combo: Option<Combined>,
}

impl Inline {
    pub(super) fn pending_content(&self) -> bool {
        self.rejected_combo.is_some()
            || self.sound.changed
            || self.maps.changed()
            || self.picker.as_ref().is_some_and(launch::Picker::has_text)
            || self
                .block
                .as_ref()
                .is_some_and(|b| *b != text::Block::default())
            || self.slot.is_some()
            || self.sequence.as_ref().is_some_and(|s| {
                self.original_macro
                    .as_ref()
                    .is_none_or(|(name, method)| name != s || *method != self.method)
            })
            || self.previous.is_some()
            || self.scene.is_some()
    }
    pub(super) fn proposed(&self) -> bool {
        self.link.is_some()
    }
    // A named local macro is inert on devices with no macro bank. Never
    // persist the proposed function key before the desktop has approved it.
    fn macro_draft(&self, binding: &Binding) -> Option<crate::product::Assignment> {
        let link = self.link.as_ref()?;
        let Destination::Macro { name, method, .. } = &link.action else {
            return None;
        };
        if self.unfinished() || link.chord.binding() != *binding {
            return None;
        }
        let (kind, count) = method.pair();
        Some(crate::product::Assignment {
            binding: Binding {
                kind,
                count,
                value: 0,
                ..Default::default()
            },
            name: Some(name.clone()),
        })
    }
    pub(super) fn unfinished(&self) -> bool {
        self.panel.is_some()
            || self.waiting_for_button
            || self.picker.is_some()
            || self.block.is_some()
            || self.error.is_some()
            || self
                .link
                .as_ref()
                .is_some_and(|l| !sensitivity::can_bind(&l.action, l.chord))
    }
}
impl State {
    pub(in crate::ui) fn unapproved_macro(
        &self,
        binding: &Binding,
    ) -> Option<crate::product::Assignment> {
        self.awaiting_approval()
            .then(|| self.inline.macro_draft(binding))?
    }
}
impl Destination {
    // Use a dedicated function key when the physical press and release
    // matter. Never automatically put another action on a modified variant.
    fn plain_trigger(&self) -> bool {
        matches!(
            self,
            Destination::Text(_)
                | Destination::Keymap {
                    action: MapAction::Hold(_),
                    ..
                }
                | Destination::Combined(_)
                | Destination::HorizontalScroll { .. }
                | Destination::MouseButton6 { .. }
                | Destination::Macro { .. }
                | Destination::Sensitivity {
                    action: Adjustment::Clutch(_),
                    ..
                }
        )
    }
}

#[cfg(target_os = "linux")]
fn skip_unmapped(unavailable: &mut BTreeSet<Chord>, reserved: &BTreeSet<u8>) {
    // An unusable physical key cannot be recovered by adding modifiers.
    for &usage in reserved.range(104..=115) {
        unavailable.extend((0..16).map(|mods| Chord { usage, mods }));
    }
}

pub(super) fn next_chord(
    links: &[Link],
    library: &Library,
    unavailable: &BTreeSet<Chord>,
    held: bool,
) -> Option<Chord> {
    let mut used = BTreeSet::new();
    for b in library.profiles.iter().flat_map(|p| p.maps.values()).chain(
        library.products.values().flat_map(|set| {
            set.entries
                .values()
                .flatten()
                .flat_map(|layer| layer.values().map(|a| &a.binding))
        }),
    ) {
        if matches!(b.kind, ActionKind::Shortcut | ActionKind::TurboKey)
            && let Ok(usage) = u8::try_from(b.value)
        {
            // USB bindings keep left and right modifiers separate. Global
            // shortcuts match either side of each modifier.
            used.insert(Chord {
                usage,
                mods: (b.mods & 15) | (b.mods >> 4),
            });
        }
    }
    let reserved = library
        .macros
        .iter()
        .flat_map(|m| &m.steps)
        .filter_map(|step| match step {
            Step::Down(k) | Step::Up(k) => Some(*k),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    [0, 3, 5, 7]
        .into_iter()
        .flat_map(|mods| (104..=115).map(move |usage| Chord { mods, usage }))
        .filter(|key| !held || key.mods == 0)
        .find(|key| {
            !unavailable.contains(key)
                && !used.contains(key)
                && (!held || !used.iter().chain(unavailable).any(|k| k.usage == key.usage))
                && !links
                    .iter()
                    .any(|l| l.conflicts(*key, held || l.action.plain_trigger()))
                && !reserved.contains(&key.usage)
                && crate::catalog::onboard::local::supports_key(key.usage)
        })
}

// A direct key follows the physical button's hold and release. Offer
// this as an explicit edit only for a single tap. Never simplify a sequence,
// change its timing, or choose another registered shortcut as the output.
fn single_key(steps: &[Step], method: Playback, links: &[Link]) -> Option<Binding> {
    let (&key, &up) = match steps {
        [Step::Down(k), Step::Up(u)] | [Step::Down(k), Step::Delay(_), Step::Up(u)] => (k, u),
        _ => return None,
    };
    if method != Playback::Once
        || key != up
        || !matches!(key, 4..=40 | 42..=56 | 58..=69 | 73..=82 | 84..=99 | 104..=115)
        || links.iter().any(|l| l.chord.usage == key)
    {
        return None;
    }
    Some(
        Chord {
            usage: key,
            mods: 0,
        }
        .binding(),
    )
}

fn mouse6_conflict(links: &[Link], binding: &Binding, target: Option<u16>) -> Option<Chord> {
    if !matches!(binding.kind, ActionKind::Shortcut | ActionKind::TurboKey) {
        return None;
    }
    links.iter().find_map(|link| {
        let Destination::MouseButton6 { model } = link.action else {
            return None;
        };
        (link.enabled
            && u16::from(link.chord.usage) == binding.value
            && (target != Some(model) || *binding != link.chord.binding()))
        .then_some(link.chord)
    })
}

fn reserved_message(key: Chord) -> String {
    format!(
        "{} and its modifier combinations are reserved for Mouse Button 6. Choose a different key or disable that App Shortcut.",
        key.label()
    )
}

impl App {
    fn free_chord(&self, action: &Destination) -> Option<Chord> {
        self.find_chord(action, None)
    }
    pub(super) fn unavailable_chords(&self) -> BTreeSet<Chord> {
        let mut unavailable = self.shortcuts.unavailable.clone();
        unavailable.extend(self.record_reservations().into_iter().flatten());
        #[cfg(target_os = "linux")]
        if let Some(keys) = self.shortcuts.registry.unavailable_wayland_keys() {
            skip_unmapped(&mut unavailable, keys);
        }
        unavailable
    }
    fn find_chord(&self, action: &Destination, only: Option<Chord>) -> Option<Chord> {
        let held = action.plain_trigger();
        let mut unavailable = self.unavailable_chords();
        // A previously occupied, earlier key can become available during a
        // write. Recheck the chosen trigger, never substitute a different one.
        if let Some(chord) = only {
            unavailable.extend(
                (104..=115)
                    .filter(|&usage| usage != chord.usage)
                    .map(|usage| Chord { usage, mods: 0 }),
            );
        }
        if let Some(pending) = &self.shortcuts.scroll {
            unavailable.insert(pending.link.chord);
        }
        if held {
            // Hardware can contain key assignments absent from the local library.
            for b in self
                .snap
                .bindings
                .values()
                .filter_map(Binding::from_report)
                .chain(self.product.current_button_binding())
            {
                if matches!(b.kind, ActionKind::Shortcut | ActionKind::TurboKey)
                    && let Ok(usage) = u8::try_from(b.value)
                {
                    unavailable.insert(Chord { usage, mods: 0 });
                }
            }
        }
        for output in self
            .global_links()
            .iter()
            .map(|l| &l.action)
            .chain([action])
        {
            if let Destination::Combined(c) = output {
                for mods in [0, 3, 5, 7] {
                    unavailable.insert(Chord {
                        mods,
                        usage: c.keyboard.value as u8,
                    });
                }
            }
        }
        next_chord(self.global_links(), &self.library, &unavailable, held)
    }
    pub(in crate::ui) fn reset_assignment_link(&mut self) {
        self.shortcuts.inline = Inline::default();
    }
    pub(in crate::ui) fn drop_launch_target(&mut self, files: &[std::path::PathBuf]) -> bool {
        let picker = if self.desk.assignment || self.product.assigning() {
            self.shortcuts.inline.picker.as_mut()
        } else if self.page == Screen::Shortcuts {
            self.shortcuts
                .editing
                .as_mut()
                .and_then(|d| d.picker.as_mut())
        } else {
            None
        };
        let Some(p) = picker else {
            return false;
        };
        if let [path] = files {
            p.file(path);
        } else if !files.is_empty() {
            self.info("Drop one local application.");
        }
        true
    }
    pub(super) fn shortcut_title(&self, a: &Destination) -> String {
        match a {
            Destination::Profile { model, slot, scene } => {
                let name = if *model == WIRED {
                    self.library.onboard.get(&slot.id)
                } else {
                    self.library
                        .products
                        .get(model)
                        .and_then(|p| p.onboard.get(&slot.id))
                };
                let device = games::device_name(*model);
                let profile = name.unwrap_or(&slot.label);
                if let Some((_, light)) = scene {
                    format!("{device} · {profile} + {light}")
                } else {
                    format!("{device} · {profile}")
                }
            }
            Destination::Mic(action) => tr(action.name()).into(),
            Destination::Speakers(action) => self.sound_title(*action),
            Destination::Mixer(id) => self.mixer_shortcut_name(*id),
            Destination::AudioEq(a) => format!(
                "{} · {}",
                games::device_name(a.target.pid),
                notice(a.choice.label())
            ),
            Destination::GlobalBrightness(action) => brightness::label(*action).into(),
            Destination::Combined(c) => combined::title(c),
            Destination::MouseButton6 { .. } => tr("Mouse Button 6").into(),
            Destination::HorizontalScroll { right, .. } => assignment::scroll_label(*right),
            Destination::Sensitivity { model, action } => sensitivity::label(*model, *action),
            Destination::Backlight { model, action } => {
                format!("{} · {}", games::device_name(*model), tr(action.name()))
            }
            Destination::Cycle { model, backward } => format!(
                "{} · {}",
                games::device_name(*model),
                if *backward {
                    tr("Cycle down")
                } else {
                    tr("Cycle up")
                }
            ),
            Destination::Room(choice) => choice.label(),
            Destination::Lighting { name, .. } => trf!("Lighting · {0}", name),
            Destination::Keymap { action, .. } => notice(action.label()),
            Destination::Macro { name, .. } => name.clone(),
            Destination::Launch(a) => a.label(),
            Destination::Text(block) => block.label(),
        }
    }
    fn button_link(&self, b: &Binding) -> Option<&Link> {
        if b.kind != ActionKind::Shortcut {
            return None;
        }
        self.global_links()
            .iter()
            .find(|l| l.enabled && l.chord.binding() == *b)
    }
    pub(in crate::ui) fn website_for_button(&self, b: &Binding) -> Option<String> {
        match &self.button_link(b)?.action {
            Destination::Launch(Launch::Website(url)) => Some(url.clone()),
            _ => None,
        }
    }
    pub(in crate::ui) fn linked_action(&self, b: &Binding) -> Option<String> {
        self.button_link(b).map(|l| self.shortcut_title(&l.action))
    }
    pub(in crate::ui) fn propose(&mut self, action: Destination) -> Option<Binding> {
        let chord = self
            .global_links()
            .iter()
            .find(|l| {
                l.enabled
                    && l.action == action
                    && !self.shortcuts.registry.errors.contains_key(&l.chord)
            })
            .map(|l| l.chord);
        self.reset_assignment_link();
        if let Some(key) = chord {
            return Some(key.binding());
        }
        if self.global_links().len() < 64
            && let Some(chord) = self.free_chord(&action)
        {
            self.shortcuts.inline.link = Some(Link {
                chord,
                action,
                enabled: true,
            });
            Some(chord.binding())
        } else {
            self.shortcuts.inline.error = Some("Choose a free key in App Shortcuts first.".into());
            None
        }
    }

    pub(in crate::ui) fn back_to_assignment(&mut self) {
        let link = self.shortcuts.inline.previous.take();
        self.reset_assignment_link();
        self.shortcuts.inline.link = link;
    }
    pub(in crate::ui) fn start_extra(&mut self, action: Extra) {
        if action == Extra::Audio && self.pending.is_none() {
            self.refresh_speakers();
        }
        let mut old = std::mem::take(&mut self.shortcuts.inline);
        self.shortcuts.inline.previous = old.link.take().or(old.previous);
        let draft = &mut self.shortcuts.inline;
        draft.panel = Some(action);
        match action {
            Extra::Text => draft.block = Some(Default::default()),
            Extra::Launch => draft.picker = Some(Default::default()),
            _ => {}
        }
    }
    pub(in crate::ui) fn assignment_actions(
        &mut self,
        ui: &mut Ui,
        local: bool,
        model: u16,
        current: &Binding,
    ) -> Option<Binding> {
        if self
            .shortcuts
            .inline
            .link
            .as_ref()
            .is_some_and(|l| l.chord.binding() != *current)
        {
            self.reset_assignment_link();
        }
        let mut chosen = None;
        let mut binding = None;
        if let Some(panel) = self.shortcuts.panel() {
            heading(ui, tr(panel.label()));
            match panel {
                Extra::DesktopMacro => {
                    chosen = self.desktop_macro_picker(ui);
                    if !local
                        && chosen.is_none()
                        && self.trigger_can_hold()
                        && (self.page != Screen::Product || self.catalog_key_allowed())
                        && let Some(name) = self.shortcuts.inline.sequence.as_deref()
                        && self.revisions().contains_key(name)
                        && let Some(seq) = self.library.macros.iter().find(|s| s.name == name)
                        && let Some(single) = single_key(
                            &seq.steps,
                            self.shortcuts.inline.method,
                            self.global_links(),
                        )
                    {
                        let key = crate::bindings::key_name(single.value as u8);
                        ui.separator();
                        caption(
                            ui,
                            tr(
                                "For a single key, hold the button to hold the key. This replaces the macro assignment and its timing on Save.",
                            ),
                        );
                        if ui
                            .button(trf!("Use keyboard function · {0}", key))
                            .clicked()
                        {
                            binding = Some(single);
                        }
                    }
                }
                Extra::Profiles => {
                    let targets = self
                        .stored_choices()
                        .into_iter()
                        .filter(|s| s.model == model)
                        .collect::<Vec<_>>();
                    let native = !local
                        && crate::catalog::onboard::MODELS
                            .get(&model)
                            .is_some_and(|s| s.slots > 1 && s.navigation.contains('S'));
                    if targets.is_empty() {
                        caption(
                            ui,
                            tr("Store profiles on the device to choose one by name."),
                        );
                    } else {
                        let actions = self.destinations();
                        let draft = &mut self.shortcuts.inline;
                        let selected = targets.iter().find(|s| {
                            draft
                                .slot
                                .as_ref()
                                .is_some_and(|slot| slot.matches(&s.slot))
                        });
                        ComboBox::from_id_salt("profile-target")
                            .width(ui.available_width())
                            .truncate()
                            .selected_text(
                                selected.map_or(tr("Choose a profile"), |s| s.name.as_str()),
                            )
                            .show_ui(ui, |ui| {
                                for dest in &targets {
                                    let title = trf!("{0} · Slot {1}", dest.name, dest.slot.id);
                                    ui.selectable_value(
                                        &mut draft.slot,
                                        Some(dest.slot.clone()),
                                        title,
                                    );
                                }
                            });
                        with_lighting(ui, &mut draft.scene, &actions);
                        let hardware = native && draft.scene.is_none();
                        if hardware {
                            caption(
                                ui,
                                tr("This device can switch to the slot with UnSynapsed closed."),
                            );
                        } else {
                            caption(
                                ui,
                                tr("UnSynapsed must be running to activate this shortcut."),
                            );
                        }
                        let selected = targets.iter().find(|s| {
                            draft
                                .slot
                                .as_ref()
                                .is_some_and(|slot| slot.matches(&s.slot))
                        });
                        let light_ok = draft.scene.as_ref().is_none_or(|(output, title)| {
                            actions.iter().any(|(d, _)| {
                                matches!(
                                    d,
                                    Destination::Lighting { target, name }
                                        if target == output && name == title
                                )
                            })
                        });
                        if primary(ui, tr("Use profile"), light_ok && selected.is_some())
                            && let Some(target) = selected
                        {
                            if hardware {
                                let mut b = Binding::new(ActionKind::ProfileSlot);
                                b.value = target.slot.id.into();
                                binding = Some(b);
                            } else {
                                chosen = Some(Destination::Profile {
                                    model,
                                    slot: target.slot.clone(),
                                    scene: draft.scene.clone(),
                                });
                            }
                        }
                    }
                }
                Extra::App => {
                    let linked = self.preferred_application(model);
                    binding = self.shortcuts.inline.programs.show(
                        ui,
                        PRODUCTS.get(&model).is_some_and(|p| p.family == "Keyboard"),
                        &linked,
                        current,
                    );
                }
                Extra::Windows => {
                    for item in windows_choices(local) {
                        if ui
                            .selectable_label(*current == item.binding, item.label)
                            .clicked()
                        {
                            binding = Some(item.binding);
                        }
                    }
                }
                Extra::Audio => {
                    chosen = self.sound_picker(ui, current);
                }
                Extra::GlobalBrightness => {
                    caption(
                        ui,
                        tr(
                            "Adjust all available Chroma outputs. Each turn changes live brightness by 1%. Saved profiles stay unchanged.",
                        ),
                    );
                    let available = !self.brightness_targets().is_empty();
                    if !available {
                        caption(ui, tr("Connect a supported lighting device first."));
                    }
                    for action in backlight::Action::ALL {
                        if ui
                            .add_enabled(available, Button::new(brightness::label(action)))
                            .clicked()
                        {
                            chosen = Some(Destination::GlobalBrightness(action));
                        }
                    }
                }
                Extra::Brightness => {
                    for action in backlight::Action::ALL {
                        if ui.button(tr(action.name())).clicked() {
                            chosen = Some(Destination::Backlight { model, action });
                        }
                    }
                }
                Extra::Text => {
                    if let Some(mut block) = self.shortcuts.inline.block.take() {
                        block.editor(ui);
                        let conflict = self
                            .global_links()
                            .iter()
                            .any(|l| l.enabled && l.chord == playback::PASTE);
                        if conflict {
                            caption(
                                ui,
                                tr("Remove the shortcut assigned to Paste in App Shortcuts first."),
                            );
                        }
                        if primary(ui, tr("Use text"), block.valid() && !conflict) {
                            chosen = Some(Destination::Text(block));
                        } else {
                            self.shortcuts.inline.block = Some(block);
                        }
                    }
                }
                Extra::Launch => {
                    if let Some(target) = launch::choose(ui, &mut self.shortcuts.inline.picker) {
                        chosen = Some(Destination::Launch(target));
                    } else if self.shortcuts.inline.picker.is_none() {
                        self.reset_assignment_link();
                    }
                }
                Extra::Keymap => {
                    let previous = self
                        .shortcuts
                        .inline
                        .previous
                        .as_ref()
                        .or_else(|| {
                            self.global_links()
                                .iter()
                                .find(|l| l.chord.binding() == *current)
                        })
                        .map(|l| l.action.clone());
                    let profile = self
                        .library
                        .products
                        .get(&crate::catalog::onboard::joystick::PID);
                    chosen = self
                        .shortcuts
                        .inline
                        .maps
                        .show(ui, profile, previous.as_ref());
                }
                Extra::Devices | Extra::Lighting => {
                    caption(ui, tr("Choose an action. UnSynapsed must be running."));
                    let mut found = false;
                    for (action, title) in
                        self.destinations()
                            .into_iter()
                            .filter(|(action, _)| match panel {
                                Extra::Lighting => matches!(
                                    action,
                                    Destination::Lighting { .. } | Destination::Room(_)
                                ),
                                _ => !matches!(action, Destination::Macro { .. }),
                            })
                    {
                        found = true;
                        if ui.button(title).clicked() {
                            chosen = Some(action);
                        }
                    }
                    if matches!(panel, Extra::Devices) {
                        // Mouse Button 6 is offered by Mouse Function only. That
                        // picker checks the input route and reuses this model's
                        // trigger without exposing it on unrelated devices.
                        let mut available = self
                            .global_links()
                            .iter()
                            .filter(|l| {
                                l.enabled
                                    && !l.mouse6()
                                    && !self.shortcuts.registry.errors.contains_key(&l.chord)
                            })
                            .peekable();
                        if available.peek().is_some() {
                            ui.separator();
                            heading(ui, tr("APP SHORTCUTS"));
                        }
                        for l in available {
                            let title = self.shortcut_title(&l.action);
                            found = true;
                            if ui
                                .button(format!("{title} · {}", l.chord.label()))
                                .clicked()
                            {
                                binding = Some(l.chord.binding());
                            }
                        }
                    }
                    if !found {
                        caption(
                            ui,
                            match panel {
                                Extra::Lighting => tr("Save a lighting scene first."),
                                _ => tr(
                                    "Connect a device with a stored profile, or save a lighting scene.",
                                ),
                            },
                        );
                    }
                }
            }
        }
        if let Some(action) = chosen {
            binding = self.propose(action);
        } else if binding.is_some() {
            self.reset_assignment_link();
        }
        if current.kind.is_macro()
            && self.shortcuts.panel().is_none()
            && !local
            && binding.is_none()
            && small(ui, tr(Extra::DesktopMacro.label()))
                .on_hover_text(tr(
                    "Run this macro on the computer instead of using a hardware macro slot.",
                ))
                .clicked()
        {
            self.select_desktop_macro(
                if self.page == Screen::Product {
                    self.product.draft_macro()
                } else {
                    self.local_macro.clone()
                },
                Playback::from_binding(current),
            );
        }
        if matches!(current.kind, ActionKind::Profile | ActionKind::ProfileSlot)
            && self.shortcuts.panel().is_none()
            && small(ui, tr("Specific profile…")).clicked()
        {
            self.start_extra(Extra::Profiles);
        }
        if let Some(l) = &mut self.shortcuts.inline.link {
            sensitivity::editor(ui, &mut l.action, l.chord);
        }
        // Keep the drawer's route for Save, including an unsaved-changes
        // confirmation. A local-only input cannot emit the hardware trigger.
        self.shortcuts.inline.mouse6_target =
            (!local && playback::Session::supports_button6()).then_some(model);
        if let Some(l) = &self.shortcuts.inline.link {
            ui.colored_label(GREEN, self.shortcut_title(&l.action));
            #[cfg(target_os = "linux")]
            if crate::hotkeys::wayland::session()
                && !self.shortcuts.inline.waiting_for_button
                && l.action.portal_kind().is_some()
                && let Some(e) = self.shortcuts.registry.errors.get(&l.chord)
            {
                if e == crate::hotkeys::wayland::PENDING {
                    caption(ui, notice(e));
                } else {
                    ui.colored_label(Color32::LIGHT_RED, notice(e));
                    if self
                        .shortcuts
                        .registry
                        .unavailable_wayland_keys()
                        .is_some_and(|keys| keys.contains(&l.chord.usage))
                    {
                        // Only an explicit click changes this draft. The new
                        // shortcut still needs approval and a separate Save.
                        if let Some(chord) = self.free_chord(&l.action) {
                            if small(ui, tr("Try another shortcut")).clicked() {
                                self.shortcuts.inline.link = Some(Link { chord, ..l.clone() });
                                return Some(chord.binding());
                            }
                        } else {
                            caption(ui, tr("Choose a free key in App Shortcuts first."));
                        }
                    }
                    if small(ui, tr("Retry Wayland access")).clicked() {
                        self.shortcuts
                            .registry
                            .prepare_portal(&self.wake, BTreeSet::new());
                    }
                }
            }
            if let Destination::Launch(a) = &l.action {
                ui.add(Label::new(a.display()).wrap());
            }
            if l.mouse6() {
                caption(
                    ui,
                    trf!(
                        "Save reserves {0} with all modifiers on every keyboard while this device is connected. Keep UnSynapsed running.",
                        l.chord.label()
                    ),
                );
                #[cfg(target_os = "macos")]
                caption(
                    ui,
                    tr(
                        "Allow Accessibility and Input Monitoring in macOS settings. Games that read only hardware events may ignore it.",
                    ),
                );
                #[cfg(target_os = "linux")]
                caption(
                    ui,
                    tr(
                        "X11 reports this as button 10. Games that read only hardware events may ignore it.",
                    ),
                );
            } else if self.page == Screen::Product
                && matches!(l.action, Destination::HorizontalScroll { .. })
                && PRODUCTS.get(&model).is_some_and(|p| p.family == "Mouse")
            {
                caption(
                    ui,
                    trf!(
                        "Save adds {0} to App Shortcuts after the mouse confirms it. Any keyboard can trigger it while this mouse is connected.",
                        l.chord.label()
                    ),
                );
            } else {
                caption(
                    ui,
                    trf!(
                        "Save adds {0} to App Shortcuts. Any keyboard can trigger it while UnSynapsed runs.",
                        l.chord.label()
                    ),
                );
            }
        } else if let Some(key) = mouse6_conflict(
            self.global_links(),
            binding.as_ref().unwrap_or(current),
            self.shortcuts.inline.mouse6_target,
        ) {
            ui.colored_label(Color32::LIGHT_RED, reserved_message(key));
        } else if let Some(link) = self.button_link(binding.as_ref().unwrap_or(current)) {
            let title = self.shortcut_title(&link.action);
            caption(
                ui,
                trf!("App shortcut · {0} · {1}", link.chord.label(), title),
            );
            if let Destination::Launch(action) = &link.action {
                ui.add(Label::new(action.display()).wrap());
                caption(ui, tr("Keep UnSynapsed running to use this shortcut."));
            }
            if link.mouse6() {
                caption(
                    ui,
                    tr(
                        "All modifiers work with this trigger on any keyboard. Keep UnSynapsed running on macOS or X11.",
                    ),
                );
            }
            if let Some(error) = self.shortcuts.registry.errors.get(&link.chord) {
                ui.colored_label(Color32::LIGHT_RED, notice(error));
            }
        }
        if let Some(e) = &self.shortcuts.inline.error {
            ui.colored_label(Color32::LIGHT_RED, notice(e));
        }
        binding
    }
    pub(in crate::ui) fn desktop_method(&self, binding: &Binding) -> Option<Playback> {
        self.global_links().iter().find_map(|l| {
            if let Destination::Macro { method, .. } = l.action
                && l.chord.binding() == *binding
            {
                Some(method)
            } else {
                None
            }
        })
    }
    pub(in crate::ui) fn desktop_macro_name(&self, binding: &Binding) -> Option<&str> {
        if binding.kind != ActionKind::Shortcut {
            return None;
        }
        self.global_links().iter().find_map(|l| {
            if let Destination::Macro { name, .. } = &l.action
                && l.chord.binding() == *binding
            {
                return Some(name.as_str());
            }
            None
        })
    }
    pub(in crate::ui) fn allows_desktop_macro(&self, name: &str) -> bool {
        self.revisions().contains_key(name)
    }
    pub(in crate::ui) fn reopen_desktop_macro(&mut self, b: &Binding, local: Option<&str>) -> bool {
        let selected = if let Some(name) = self.desktop_macro_name(b) {
            Some((name.to_owned(), self.desktop_method(b).unwrap_or_default()))
        } else if let Some(name) = local
            && b.kind.is_macro()
            && (b.kind == ActionKind::MacroQueue
                || (self.allows_desktop_macro(name)
                    && self
                        .library
                        .macros
                        .iter()
                        .find(|s| s.name == name)
                        .is_some_and(|m| m.encode_in(&self.library.macros).is_err())))
        {
            Some((name.to_owned(), Playback::from_binding(b)))
        } else {
            None
        };
        if let Some((name, method)) = selected {
            self.reopen_macro_picker(Some(name), method);
            return true;
        }
        false
    }
    // Reopening a saved draft is not an edit. Only a new choice, a change
    // to playback or a proposed trigger should prompt when leaving.
    pub(in crate::ui) fn reopen_macro_picker(&mut self, name: Option<String>, method: Playback) {
        self.select_desktop_macro(name.clone(), method);
        self.shortcuts.inline.original_macro = name.map(|n| (n, method));
    }
    pub(in crate::ui) fn select_desktop_macro(&mut self, name: Option<String>, method: Playback) {
        self.start_extra(Extra::DesktopMacro);
        self.shortcuts.inline.sequence = name;
        self.shortcuts.inline.method = method;
    }
    fn check_macro_link(
        &self,
        name: &str,
        revision: [u8; 32],
        links: &[Link],
    ) -> anyhow::Result<()> {
        let triggers = links
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.chord)
            .collect::<Vec<_>>();
        playback::check(name, &self.library.macros, revision, &triggers)
    }
    fn trigger_can_hold(&self) -> bool {
        if self.page == Screen::Product {
            self.catalog_trigger_can_hold()
        } else {
            !matches!(self.selected, 9 | 10)
        }
    }
    fn desktop_macro_picker(&mut self, ui: &mut Ui) -> Option<Destination> {
        macro_notice(ui);
        caption(
            ui,
            tr(
                "Use a saved macro with the active app. Keep UnSynapsed running. No macro slot is required.",
            ),
        );
        let mut pick = self.shortcuts.inline.sequence.take();
        let mut names = self
            .library
            .macros
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>();
        names.sort_by_cached_key(|s| s.to_lowercase());
        if names.is_empty() {
            caption(ui, tr("Create or import a macro first."));
            return None;
        }
        ComboBox::from_id_salt("local-playback")
            .width(ui.available_width())
            .truncate()
            .selected_text(pick.as_deref().unwrap_or(tr("Choose a macro")))
            .show_ui(ui, |ui| {
                for name in names {
                    if ui
                        .selectable_label(pick.as_deref() == Some(name), name)
                        .clicked()
                    {
                        pick = Some(name.to_owned());
                    }
                }
            });
        self.shortcuts.inline.sequence.clone_from(&pick);
        let name = pick?;
        let Some(&revision) = self.revisions().get(&name) else {
            if let Err(e) = playback::revision(&name, &self.library.macros) {
                caption(ui, notice(format!("{e:#}")));
            }
            if ui.link(tr("Edit in My Macros")).clicked() {
                self.configure_macro(Some(name));
            }
            return None;
        };
        if let Some(seq) = self.library.macros.iter().find(|s| s.name == name) {
            use crate::bindings::parts::{Layout, layout};
            let can_hold = self.trigger_can_hold();
            let method = &mut self.shortcuts.inline.method;
            match layout(&seq.steps) {
                Ok(Layout::Sequence) => {
                    *method = Playback::Once;
                    ui.colored_label(GREEN, tr("One command per press"));
                }
                Ok(Layout::Phased) => {
                    *method = Playback::Once;
                    ui.colored_label(GREEN, tr("Press, hold and release"));
                    if !can_hold {
                        caption(ui, tr("Choose a control that can be held."));
                        return None;
                    }
                }
                _ => {
                    if !can_hold && matches!(*method, Playback::Held | Playback::Toggle) {
                        *method = Playback::Once;
                    }
                    playback_editor(ui, method, can_hold, can_hold, true);
                    if *method == Playback::Queue {
                        caption(ui, tr("Queued macros run in order."));
                    }
                }
            }
            caption(
                ui,
                trf!(
                    "{0} rows · Review the shortcut again after editing this macro.",
                    seq.steps.len()
                ),
            );
        }
        #[cfg(target_os = "linux")]
        if crate::hotkeys::wayland::session() {
            caption(ui, tr(crate::hotkeys::wayland::NOTICE));
        } else {
            caption(
                ui,
                tr("Unicode text replaces the clipboard and pastes with Ctrl+V."),
            );
        }
        if ui.link(tr("Configure Macros")).clicked() {
            self.configure_macro(Some(name));
            return None;
        }
        if primary(ui, tr("Use macro"), true) {
            if let Err(e) = self.check_macro_link(&name, revision, self.global_links()) {
                self.shortcuts.inline.error = Some(e.to_string());
                return None;
            }
            return Some(Destination::Macro {
                name,
                revision,
                method: self.shortcuts.inline.method,
            });
        }
        None
    }
    pub(in crate::ui) fn commit_button_link(
        &mut self,
        binding: Option<&Binding>,
        next: Option<Library>,
    ) -> bool {
        if let Some(key) = binding.and_then(|b| {
            mouse6_conflict(self.global_links(), b, self.shortcuts.inline.mouse6_target)
        }) {
            self.info(reserved_message(key));
            return false;
        }
        let Some(link) = self
            .shortcuts
            .inline
            .link
            .clone()
            .filter(|l| Some(&l.chord.binding()) == binding)
        else {
            return next.is_none_or(|lib| self.update_library(lib));
        };
        let Some(links) = self.checked_button_link(&link) else {
            return false;
        };
        self.commit_new_links(links, next)
    }
    fn checked_button_link(&mut self, link: &Link) -> Option<Vec<Link>> {
        let mut links = self.global_links().to_vec();
        links.push(link.clone());
        if !sensitivity::can_bind(&link.action, link.chord) {
            self.info("Check the sensitivity value and use a function key without modifiers for a clutch.");
            return None;
        }
        if !Link::valid(&links) || self.free_chord(&link.action) != Some(link.chord) {
            self.info("The shortcut list changed. Choose the action again.");
            return None;
        }
        #[cfg(target_os = "linux")]
        if crate::hotkeys::wayland::session()
            && let Some(kind) = link.action.portal_kind()
            && !self.shortcuts.registry.approved(link.chord, kind)
        {
            self.info("Approve the suggested Wayland shortcut before saving.");
            return None;
        }
        if let Destination::Macro { name, revision, .. } = &link.action
            && let Err(e) = self.check_macro_link(name, *revision, &links)
        {
            self.info(e.to_string());
            return None;
        }
        Some(links)
    }
    // Reserve the complete set first. A dial can need three independent
    // keys; a conflict on the last must not change either earlier input.
    pub(super) fn commit_new_links(&mut self, links: Vec<Link>, next: Option<Library>) -> bool {
        let original = self.global_links().to_vec();
        if links == original {
            return next.is_none_or(|lib| self.update_library(lib));
        }
        if !self.reserve_new_links(&links) {
            return false;
        }
        if !self.save_global_links(links) {
            self.restore_shortcut_keys();
            return false;
        }
        if next.is_some_and(|lib| !self.update_library(lib)) {
            self.save_global_links(original);
            self.restore_shortcut_keys();
            return false;
        }
        self.reset_assignment_link();
        true
    }
    fn restore_shortcut_keys(&mut self) {
        let keys = self.available_chords();
        let mouse = Link::mouse_triggers(self.global_links());
        self.shortcuts
            .registry
            .set_with_mouse(&self.wake, keys, mouse);
    }
    fn reserve_new_links(&mut self, links: &[Link]) -> bool {
        let original = self.global_links();
        if !links.starts_with(original) || !Link::valid(links) {
            self.info("The shortcut list changed. Choose the action again.");
            return false;
        }
        let added = &links[original.len()..];
        if !self.check_recording_reservation(links) {
            return false;
        }
        for link in added.iter().filter(|l| l.mouse6()) {
            if let Err(e) = playback::Session::check_button6(link.chord) {
                self.info(e.to_string());
                return false;
            }
        }
        let mut keys = self.available_chords();
        keys.extend(added.iter().map(|l| l.chord));
        self.shortcuts
            .registry
            .set_with_mouse(&self.wake, keys, Link::mouse_triggers(links));
        if let Some((chord, e)) = added.iter().find_map(|l| {
            self.shortcuts
                .registry
                .errors
                .get(&l.chord)
                .cloned()
                .map(|e| (l.chord, e))
        }) {
            self.restore_shortcut_keys();
            self.shortcuts.unavailable.insert(chord);
            self.shortcuts.inline.error =
                Some("Choose the action again to try the next free shortcut.".into());
            self.info(format!(
                "Could not reserve {}. {e} Choose the action again to try the next free shortcut.",
                chord.label()
            ));
            return false;
        }
        true
    }
}
pub(super) fn with_lighting(
    ui: &mut Ui,
    scene: &mut Option<(crate::studio::Output, String)>,
    all: &[(Destination, String)],
) {
    let choices = all
        .iter()
        .filter_map(|(action, title)| {
            if let Destination::Lighting { target, name } = action {
                Some(((*target, name.clone()), title))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    if choices.is_empty() && scene.is_none() {
        return;
    }
    let mut toggle = scene.is_some();
    if ui.checkbox(&mut toggle, tr("Switch lighting")).changed() {
        *scene = if toggle {
            choices.first().map(|(v, _)| v.clone())
        } else {
            None
        };
    }
    if scene.is_none() {
        return;
    }
    let label = choices
        .iter()
        .find_map(|(v, label)| (scene.as_ref() == Some(v)).then_some(label.as_str()))
        .unwrap_or(tr("Scene unavailable"));
    ComboBox::from_id_salt("switch-lighting")
        .width(ui.available_width().min(392.))
        .truncate()
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (v, name) in choices {
                ui.selectable_value(scene, Some(v), name);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_key_alternative_never_flattens_a_macro_or_triggers_another_shortcut() {
        use Step::*;
        let tap = [Down(91), Delay(20), Up(91)];
        let before = tap.clone();
        let key = single_key(&tap, Playback::Once, &[]).unwrap();
        assert_eq!(key.encode().unwrap(), [2, 2, 0, 91, 0, 0, 0]);
        assert_eq!(tap, before);
        for method in [
            Playback::Held,
            Playback::Toggle,
            Playback::Multiple(2),
            Playback::Queue,
        ] {
            assert!(single_key(&tap, method, &[]).is_none());
        }
        for steps in [
            vec![Down(4), Up(5)],
            vec![Down(4), Up(4), Down(5), Up(5)],
            vec![Down(226), Down(4), Up(4), Up(226)],
            vec![Down(226), Up(226)],
            vec![Down(4), RandomDelay(20, 30), Up(4)],
            vec![Text("a".into())],
        ] {
            assert!(single_key(&steps, Playback::Once, &[]).is_none());
        }
        let trigger = Link {
            enabled: true,
            chord: Chord {
                usage: 104,
                mods: 0,
            },
            action: Destination::Macro {
                name: "test".into(),
                revision: [5; 32],
                method: Playback::Once,
            },
        };
        assert!(single_key(&[Down(104), Up(104)], Playback::Once, &[trigger]).is_none());
    }

    #[test]
    fn button6_reuse_needs_the_same_device_and_a_plain_hardware_key() {
        let chord = Chord {
            usage: 104,
            mods: 0,
        };
        let mut links = [Link {
            chord,
            action: Destination::MouseButton6 { model: 0xd3 },
            enabled: true,
        }];
        let plain = chord.binding();
        let target = Some(0xd3);
        assert_eq!(mouse6_conflict(&links, &plain, target), None);
        for other in [Some(WIRED), None] {
            assert_eq!(mouse6_conflict(&links, &plain, other), Some(chord));
        }
        for mods in 1..=15 {
            let modified = Chord { mods, ..chord }.binding();
            assert_eq!(mouse6_conflict(&links, &modified, target), Some(chord));
        }
        let mut turbo = chord.binding();
        turbo.kind = ActionKind::TurboKey;
        assert_eq!(mouse6_conflict(&links, &turbo, target), Some(chord));
        turbo.value += 1;
        assert_eq!(mouse6_conflict(&links, &turbo, target), None);
        links[0].enabled = false;
        assert_eq!(mouse6_conflict(&links, &plain, None), None);
        links[0].enabled = true;
        links[0].action = Destination::Cycle {
            model: WIRED,
            backward: false,
        };
        assert_eq!(mouse6_conflict(&links, &plain, None), None);
    }

    #[test]
    fn local_scroll_review_needs_a_free_function_key_and_matching_device() {
        let mut app = App::workspace(&Context::default());
        for right in [false, true] {
            let action = assignment::LocalMouse::Scroll(right).action(0x8f);
            let proposed = app.propose(action.clone()).unwrap();
            let link = app.shortcuts.inline.link.as_ref().unwrap().clone();
            assert_eq!(link.action, action);
            assert_eq!(proposed.kind, ActionKind::Shortcut);
            assert_eq!(proposed.mods, 0);
            assert!((104..=115).contains(&proposed.value));
            assert_eq!(link.chord.binding(), proposed);
            assert!(Link::valid(std::slice::from_ref(&link)));
            assert!(Link::mouse_triggers(std::slice::from_ref(&link)).is_empty());
            assert!(App::dispatch_ready(&action, true, false));
            assert!(!action.must_wait(true, false, false));
            assert!(!Link::valid(&[Link {
                chord: Chord {
                    mods: 1,
                    ..link.chord
                },
                ..link.clone()
            }]));
            assert!(!Link::valid(&[Link {
                chord: Chord {
                    usage: 4,
                    ..link.chord
                },
                ..link.clone()
            }]));
            #[cfg(target_os = "linux")]
            assert_eq!(
                link.action.portal_kind(),
                Some(crate::hotkeys::wayland::Kind::Macro)
            );
            assert!(!app.shortcut_model_online(0x8f));
            app.hardware.connected.push(0x90);
            assert!(app.shortcut_model_online(0x8f));
            app.hardware.connected.clear();
            app.reset_assignment_link();
            assert!(app.global_links().is_empty());
        }
    }

    #[test]
    fn button6_reserves_a_whole_unused_key_only_after_review() {
        let mut app = App::workspace(&Context::default());
        let action = Destination::MouseButton6 { model: 0xd3 };
        let proposed = app.propose(action.clone()).unwrap();
        let link = app.shortcuts.inline.link.clone().unwrap();
        assert!(app.global_links().is_empty());
        assert_eq!(proposed.kind, ActionKind::Shortcut);
        assert_eq!(proposed.mods, 0);
        assert_eq!(link.chord.binding(), proposed);
        let links = std::slice::from_ref(&link);
        assert!(Link::valid(links));
        assert_eq!(Link::mouse_triggers(links), BTreeSet::from([link.chord]));
        let other = Link {
            action: Destination::Cycle {
                model: WIRED,
                backward: false,
            },
            chord: Chord {
                mods: 1,
                ..link.chord
            },
            enabled: true,
        };
        assert!(!Link::valid(&[other.clone(), link.clone()]));
        assert!(!Link::valid(&[Link {
            chord: other.chord,
            ..link.clone()
        }]));
        let next = next_chord(&[other], &app.library, &BTreeSet::new(), true).unwrap();
        assert_ne!(next.usage, link.chord.usage);
        assert_ne!(
            next_chord(links, &app.library, &BTreeSet::new(), false)
                .unwrap()
                .usage,
            link.chord.usage
        );
        app.reset_assignment_link();
        assert!(app.shortcuts.inline.link.is_none());
        assert!(app.global_links().is_empty());
        let live = Chord {
            mods: 4,
            ..link.chord
        }
        .binding()
        .encode()
        .unwrap();
        app.snap.bindings.insert(5, live);
        assert_ne!(app.free_chord(&action), Some(link.chord));
    }
    #[test]
    fn cancel_loses_only_the_suggestion_and_conflicting_keys_are_skipped() {
        let ctx = Context::default();
        let mut a = App::workspace(&ctx);
        let action = Destination::Cycle {
            model: WIRED,
            backward: false,
        };
        let first = a.propose(action.clone()).unwrap();
        let proposed = a.shortcuts.inline.link.as_ref().unwrap().chord;
        assert_eq!(proposed.binding(), first);
        a.reset_assignment_link();
        assert!(a.shortcuts.inline.link.is_none());
        assert!(a.global_links().is_empty());
        assert!(a.shortcuts.registry.errors.is_empty());
        a.shortcuts.unavailable.insert(proposed);
        assert_ne!(a.propose(action), Some(first));
        a.shortcuts
            .unavailable
            .extend((104..=115).map(|usage| Chord { mods: 0, usage }));
        assert!(
            a.free_chord(&Destination::Sensitivity {
                model: WIRED,
                action: Adjustment::Clutch([800; 2])
            })
            .is_none()
        );
    }
    #[test]
    fn saved_macro_picker_only_flags_changes_to_the_existing_draft() {
        let mut app = App::workspace(&Context::default());
        app.reopen_macro_picker(Some("Example".into()), Playback::Multiple(3));
        let draft = &mut app.shortcuts.inline;
        assert!(!draft.pending_content());
        draft.method = Playback::Once;
        assert!(draft.pending_content());
        draft.method = Playback::Multiple(3);
        assert!(!draft.pending_content());
        draft.sequence = Some("Another".into());
        assert!(draft.pending_content());
    }
    #[test]
    fn automatic_triggers_leave_the_record_key_available_for_the_editor() {
        let mut app = App::workspace(&Context::default());
        let first = Chord {
            usage: 104,
            mods: 0,
        };
        let next = Chord {
            usage: 105,
            mods: 0,
        };
        for method in [Playback::Held, Playback::Queue] {
            let action = Destination::Macro {
                name: "Example".into(),
                revision: [7; 32],
                method,
            };
            for mods in [0, 3] {
                app.editor.record.shortcut = Some(Chord { mods, ..first });
                // A held trigger must also be free of modified chords. The
                // original proposal cannot be silently substituted on save.
                assert_eq!(app.free_chord(&action), Some(next));
                assert_eq!(app.find_chord(&action, Some(first)), None);
            }
            app.editor.record.shortcut = None;
            assert_eq!(app.free_chord(&action), Some(first));
        }
        app.editor.record.shortcut = Some(first);
        app.shortcuts
            .unavailable
            .extend((105..=115).map(|usage| Chord { usage, mods: 0 }));
        assert_eq!(
            app.free_chord(&Destination::MouseButton6 { model: WIRED }),
            None
        );
        assert_eq!(
            app.free_chord(&Destination::HorizontalScroll {
                model: WIRED,
                right: true
            }),
            None
        );
    }
    #[test]
    fn pending_macro_keeps_the_local_name_and_playback_but_not_the_proposed_key() {
        for method in [
            Playback::Once,
            Playback::Multiple(3),
            Playback::Toggle,
            Playback::Held,
            Playback::Queue,
        ] {
            let chord = Chord {
                usage: 104,
                mods: 0,
            };
            let mut inline = Inline {
                link: Some(Link {
                    chord,
                    action: Destination::Macro {
                        name: "Example".into(),
                        revision: [0; 32],
                        method,
                    },
                    enabled: true,
                }),
                ..Default::default()
            };
            let draft = inline.macro_draft(&chord.binding()).unwrap();
            assert_eq!(draft.name.as_deref(), Some("Example"));
            assert_eq!(draft.binding.value, 0);
            assert_eq!(draft.binding.kind, method.pair().0);
            assert_eq!(Playback::from_binding(&draft.binding), method);
            let mut other = chord;
            other.usage += 1;
            assert!(inline.macro_draft(&other.binding()).is_none());
            inline.panel = Some(Extra::DesktopMacro);
            assert!(inline.macro_draft(&chord.binding()).is_none());
        }
    }
    #[test]
    fn back_retains_the_whole_macro_proposal_and_rejects_a_changed_library() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.library.macros.push(Sequence {
            name: "Example".into(),
            steps: vec![Step::Text("👍".into())],
        });
        let revision = playback::revision("Example", &app.library.macros).unwrap();
        let target = Destination::Macro {
            name: "Example".into(),
            revision,
            method: Playback::Once,
        };
        let binding = app.propose(target.clone()).unwrap();
        assert_eq!(binding.mods, 0);
        app.start_extra(Extra::Text);
        app.start_extra(Extra::Windows);
        app.back_to_assignment();
        assert_eq!(app.shortcuts.inline.link.as_ref().unwrap().action, target);
        app.library.macros[0].steps = vec![Step::Wheel(true)];
        assert!(!app.commit_button_link(Some(&binding), None));
        assert!(app.global_links().is_empty());
        app.shortcuts
            .unavailable
            .extend((104..=115).map(|usage| Chord { usage, mods: 0 }));
        assert_eq!(app.free_chord(&target), None);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_suggestions_exclude_system_keys_even_after_plain_keys_run_out() {
        let mut app = App::workspace(&Context::default());
        let action = Destination::Macro {
            name: "Example".into(),
            revision: [7; 32],
            method: Playback::Once,
        };
        let original = app.propose(action.clone()).unwrap();
        let mut reserved: BTreeSet<_> = (104..=114).collect();
        skip_unmapped(&mut app.shortcuts.unavailable, &reserved);
        let last = Chord {
            usage: 115,
            mods: 0,
        };
        assert_eq!(app.free_chord(&action), Some(last));
        assert_eq!(
            app.shortcuts.inline.link.as_ref().unwrap().chord.binding(),
            original
        );
        reserved.insert(115);
        skip_unmapped(&mut app.shortcuts.unavailable, &reserved);
        assert_eq!(app.free_chord(&action), None);
        assert_eq!(
            app.free_chord(&Destination::Cycle {
                model: WIRED,
                backward: false
            }),
            None
        );
        assert_eq!(
            app.shortcuts.inline.link.as_ref().unwrap().chord.binding(),
            original
        );
        assert!(app.global_links().is_empty());
    }

    #[test]
    fn suggested_triggers_avoid_live_keys_and_other_actions_on_their_modifier_variants() {
        let mut app = App::workspace(&Context::default());
        let action = Destination::Macro {
            name: "Example".into(),
            revision: [7; 32],
            method: Playback::Once,
        };
        let first = Chord {
            usage: 104,
            mods: 0,
        };
        app.snap
            .bindings
            .insert(4, first.binding().encode().unwrap());
        // The other assignment is not in our local profiles.
        assert_eq!(app.free_chord(&action).unwrap().usage, 105);
        app.shortcuts.unavailable.insert(Chord {
            usage: 105,
            mods: 2,
        });
        assert_eq!(app.free_chord(&action).unwrap().usage, 106);
        let modified = Link {
            enabled: true,
            chord: Chord {
                usage: 104,
                mods: 2,
            },
            action: Destination::Cycle {
                model: WIRED,
                backward: false,
            },
        };
        assert_eq!(
            next_chord(&[modified], &app.library, &BTreeSet::new(), true)
                .unwrap()
                .usage,
            105
        );
        // Filling the plain range may offer modified shortcuts, but never
        // the variants of a key already used to start a local macro.
        let plain = (104..=115).map(|usage| Chord { usage, mods: 0 }).collect();
        let assigned = Link {
            enabled: true,
            chord: first,
            action,
        };
        assert_eq!(
            next_chord(&[assigned], &app.library, &plain, false)
                .unwrap()
                .usage,
            105
        );
    }

    #[test]
    fn suggested_chords_recognize_right_hand_modifiers_without_changing_bindings() {
        let mut library = Library::default();
        let mut profile = crate::model::Profile::default();
        let mut binding = Chord {
            usage: 104,
            mods: 0,
        }
        .binding();
        binding.mods = 0x30;
        profile.maps.insert(4, binding);
        library.profiles.push(profile);
        let all_plain = (104..=115).map(|usage| Chord { usage, mods: 0 }).collect();
        assert_eq!(
            next_chord(&[], &library, &all_plain, false),
            Some(Chord {
                usage: 105,
                mods: 3
            })
        );
        assert_eq!(library.profiles[0].maps[&4].mods, 0x30);
    }

    #[test]
    fn automatic_chords_skip_existing_chords_and_macro_actions() {
        let mut library = Library::default();
        let first = next_chord(&[], &library, &BTreeSet::new(), false).unwrap();
        assert_eq!(first.usage, 104);
        let l = Link {
            chord: first,
            action: Destination::Cycle {
                model: 1,
                backward: false,
            },
            enabled: false,
        };
        let m = Sequence {
            steps: vec![Step::Down(105), Step::Up(105)],
            ..Default::default()
        };
        library.macros.push(m);
        assert_eq!(
            next_chord(&[l], &library, &BTreeSet::new(), false)
                .unwrap()
                .usage,
            106
        );
    }
}
