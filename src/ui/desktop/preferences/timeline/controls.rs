//! Profile and window transitions all share one unsaved-changes check.
use super::*;

pub(super) enum Intent {
    New(Option<Output>),
    Load(String),
    Delete(String),
    Exit,
}
impl Preferences {
    fn unique_scene(&self, base: &str) -> String {
        let base = base.trim();
        let mut i = 1;
        let mut name = base.to_owned();
        while self.scenes.contains_key(&name) || self.timelines.contains_key(&name) {
            i += 1;
            name = format!("{base} ({i})");
        }
        name
    }
    fn remove_timeline(&mut self, name: &str) {
        self.timelines.remove(name);
        self.hue.retarget(name, None);
        self.startup_lighting.retain(|_, s| s != name);
        self.global.retain(|link| !link.uses_scene(name));
        for game in self.games.values_mut() {
            game.scenes.retain(|_, s| s != name);
        }
    }
    fn write_timeline(&mut self, e: &Editor) -> Result<()> {
        e.validate(self)?;
        let name = e.name.trim();
        if let Some(old) = e.loaded.as_deref()
            && old != name
        {
            ensure!(
                self.timelines.remove(old).is_some(),
                "The original timeline has changed."
            );
            self.hue.retarget(old, Some(name));
            for scene in self.startup_lighting.values_mut().filter(|s| *s == old) {
                *scene = name.into();
            }
            for link in &mut self.global {
                link.rename_scene(old, name);
            }
            for game in self.games.values_mut() {
                for reference in game.scenes.values_mut().filter(|s| *s == old) {
                    *reference = name.into();
                }
            }
        }
        self.timelines.insert(name.into(), e.draft.clone());
        Ok(())
    }
}
impl Editor {
    fn changed(&self, p: &Preferences) -> bool {
        if let Some(old) = self.loaded.as_deref() {
            return old != self.name.trim() || p.timelines.get(old) != Some(&self.draft);
        }
        let mut seed = Timeline::default();
        seed.layers[0].target = self.origin;
        !self.name.trim().is_empty() || self.draft != seed
    }
    fn validate(&self, p: &Preferences) -> Result<()> {
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Enter a timeline name.");
        ensure!(
            name.len() <= 256 && !name.chars().any(char::is_control),
            "Use a shorter name without control characters."
        );
        ensure!(
            !p.scenes.contains_key(name)
                && (self.loaded.as_deref() == Some(name) || !p.timelines.contains_key(name)),
            "This name is already in use. Choose another name."
        );
        self.draft.validate()
    }
    fn header(&mut self, ui: &mut Ui, p: &Preferences) -> (bool, Option<Intent>) {
        let mut action = None;
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            overline(ui, tr("STUDIO"));
            let width = (text_width(ui, tr("New timeline"), 14.) + 44.).max(175.);
            ComboBox::from_id_salt("scene-list")
                .width(width)
                .truncate()
                .selected_text(self.loaded.as_deref().unwrap_or(tr("New timeline")))
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.loaded.is_none(), tr("New timeline"))
                        .clicked()
                    {
                        action = Some(Intent::New(None));
                    }
                    for name in p.timelines.keys() {
                        if ui
                            .selectable_label(self.loaded.as_ref() == Some(name), name)
                            .clicked()
                            && self.loaded.as_ref() != Some(name)
                        {
                            action = Some(Intent::Load(name.clone()));
                        }
                    }
                });
            let width = (text_width(ui, tr("Timeline name"), 14.) + 16.).max(175.);
            let field = title_field(ui, &mut self.name, "Timeline name", width);
            let can_save = self.changed(p) && self.validate(p).is_ok();
            save = primary(ui, tr("Save"), can_save)
                || can_save && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if small(ui, tr("+ New")).clicked() {
                action = Some(Intent::New(None));
            }
            if ui
                .add_enabled(self.loaded.is_some(), Button::new(tr("Save as copy")))
                .clicked()
            {
                self.name = p.unique_scene(&trf!(
                    "{0} copy",
                    self.name.trim().chars().take(37).collect::<String>()
                ));
                self.loaded = None;
                save = self.validate(p).is_ok();
            }
            if let Some(name) = &self.loaded
                && small(ui, tr("Remove")).clicked()
            {
                action = Some(Intent::Delete(name.clone()));
            }
            self.transfer_buttons(ui, p);
        });
        (save, action)
    }
}
impl App {
    pub(in crate::ui) fn studio_dirty(&self) -> bool {
        self.desk.prefs.studio.changed(&self.desk.prefs.data)
    }
    pub(in crate::ui) fn open_studio(&mut self, target: Output) {
        self.go(Screen::GamerRoom);
        let dirty = self.studio_dirty();
        let editor = &mut self.desk.prefs.studio;
        if editor.loaded.is_none() && !dirty {
            editor.origin = Some(target);
            editor.draft.layers[0].target = Some(target);
            editor.canvas.current = Some(target);
            editor.canvas.reset_view();
        } else if let Some(index) = editor
            .draft
            .layers
            .iter()
            .position(|l| l.target == Some(target))
            .or_else(|| editor.draft.layers.iter().position(|l| l.target.is_none()))
        {
            editor.selected = index;
            editor.canvas.current = Some(target);
            editor.canvas.reset_view();
        } else {
            self.studio_request(Intent::New(Some(target)));
        }
    }
    fn store_timeline(&mut self) -> bool {
        let mut next = self.desk.prefs.data.clone();
        if let Err(e) = next.write_timeline(&self.desk.prefs.studio) {
            self.info(format!("{e:#}"));
            return false;
        }
        if !self.store_preferences(next) {
            return false;
        }
        let p = &mut self.desk.prefs;
        let name = p.studio.name.trim();
        if let Some(old) = p.studio.loaded.as_deref().filter(|&old| old != name) {
            self.wifi.hue.retarget_scene(old, Some(name));
        }
        p.studio.loaded = Some(name.into());
        p.studio.name = name.into();
        true
    }
    pub(super) fn studio_request(&mut self, action: Intent) {
        if self.studio_dirty() || matches!(action, Intent::Delete(_)) {
            self.desk.prefs.studio.pending = Some(action);
        } else {
            self.studio_switch(action);
        }
    }
    fn studio_switch(&mut self, action: Intent) {
        let p = &mut self.desk.prefs;
        match action {
            Intent::Load(name) => {
                if let Some(draft) = p.data.timelines.get(&name) {
                    p.studio.load(&name, draft.clone());
                }
            }
            Intent::New(target) => {
                p.studio.load("", Timeline::default());
                p.studio.origin = target;
                p.studio.draft.layers[0].target = target;
            }
            Intent::Delete(name) => {
                let mut next = p.data.clone();
                next.remove_timeline(&name);
                if self.store_preferences(next) {
                    self.wifi.hue.retarget_scene(&name, None);
                    self.studio_switch(Intent::New(None));
                }
            }
            Intent::Exit => {
                self.desk.prefs.studio.leave = true;
            }
        }
    }
    pub(in crate::ui) fn confirm_studio_exit(&mut self) {
        self.desk.prefs.studio.pending = Some(Intent::Exit);
    }
    pub(in crate::ui) fn studio_dialog(&mut self, ctx: &Context) {
        if self.desk.prefs.studio.pending.is_none() {
            self.lighting_files(ctx);
        }
        if let Some(action) = self.desk.prefs.studio.pending.take() {
            let mut proceed = false;
            let mut save = false;
            let mut cancel = false;
            let prefs = &mut self.desk.prefs;
            let state = &mut prefs.studio;
            let m = Modal::new(Id::new("studio-change")).show(ctx, |ui| {
                ui.set_width(420.);
                if let Intent::Delete(name) = &action {
                    heading(ui, tr("Remove timeline"));
                    ui.label(trf!("Remove “{0}” and its game and shortcut links? Unsaved edits to this timeline will be discarded.", name));
                    ui.horizontal(|ui| {
                        proceed = primary(ui, tr("Remove"), true);
                        cancel = command(ui, tr("Cancel")).clicked();
                    });
                } else {
                    heading(ui, tr("Save lighting changes?"));
                    ui.label(tr("The current Studio timeline has unsaved changes."));
                    // A new timeline has no name yet. Ask for it here, so that
                    // saving does not abandon what the user was switching to.
                    let mut entered = false;
                    if state.loaded.is_none() {
                        let field = title_field(ui, &mut state.name, "Timeline name", 260.);
                        entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if !entered && ui.memory(|m| m.focused().is_none()) {
                            field.request_focus();
                        }
                    }
                    let valid = state.validate(&prefs.data);
                    if let Err(e) = &valid {
                        caption(ui, notice(e.to_string()));
                    }
                    ui.horizontal(|ui| {
                        save = primary(ui, tr("Save"), valid.is_ok());
                        proceed = command(ui, tr("Discard changes")).clicked();
                        cancel = command(ui, tr("Cancel")).clicked();
                    });
                    save |= entered && valid.is_ok();
                }
            });
            if proceed || save && self.store_timeline() {
                self.studio_switch(action);
            } else if !save && !cancel && !m.should_close() {
                self.desk.prefs.studio.pending = Some(action);
            }
        }
        if std::mem::take(&mut self.desk.prefs.studio.leave) {
            self.finish_exit(ctx);
        }
    }
    pub(in super::super) fn studio_editor(&mut self, ui: &mut Ui) {
        let zones = self.studio_zones();
        let maps = zones
            .keys()
            .filter_map(|&t| self.studio_map(t).map(|layout| (t, layout)))
            .collect();
        self.studio.panel_status(ui);
        let prefs = &mut self.desk.prefs;
        let mut request = None;
        let mut save = false;
        let state = &mut prefs.studio;
        card(ui, |ui| {
            (save, request) = state.header(ui, &prefs.data);
            state.draw(ui, &zones, &maps, self.snap.battery);
            save |= state.canvas.save && state.changed(&prefs.data);
            if state.changed(&prefs.data)
                && let Err(error) = state.validate(&prefs.data)
            {
                if state.name.trim().is_empty() {
                    caption(ui, notice(error.to_string()));
                } else {
                    ui.colored_label(Color32::LIGHT_RED, notice(error.to_string()));
                }
            }
        });
        if let Some(model) = state.canvas.retry_lighting.take()
            && let Some(pid) = self.hardware.profile_connection(model)
        {
            self.studio.refresh_panel(pid);
        }
        if save {
            self.store_timeline();
        }
        if let Some(action) = request {
            self.studio_request(action);
        }
        self.scene_stop_controls(ui);
        let state = &self.desk.prefs.studio;
        let positions = state.canvas.origins(&state.draft, &zones);
        if state.draft.validate().is_ok() {
            let name = if state.name.is_empty() {
                tr("Timeline").to_owned()
            } else {
                state.name.clone()
            };
            let program = Program::Layers(state.draft.clone());
            // Only a saved timeline can be found again at the next start.
            let saved = state.loaded.clone().filter(|_| !self.studio_dirty());
            self.scene_play_controls(ui, &name, program.clone());
            self.startup_lighting_controls(ui, saved, &program);
        }
        self.studio_ambient(ui, &positions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renaming_preserves_links_and_a_collision_does_not_replace_another_timeline() {
        let mut p = Preferences::default();
        let mut e = Editor {
            name: "Stars".into(),
            ..Default::default()
        };
        p.write_timeline(&e).unwrap();
        p.games
            .entry("game.exe".into())
            .or_default()
            .scenes
            .insert(Output::Mouse, "Stars".into());
        p.scenes.insert("Reserved".into(), Light::default());
        p.startup_lighting.insert(Output::Mouse, "Stars".into());
        e.load("Stars", p.timelines["Stars"].clone());
        assert!(!e.changed(&p));
        e.name = "Reserved".into();
        let old = p.clone();
        assert!(p.write_timeline(&e).is_err());
        assert!(p == old);
        e.name = "Sky".into();
        p.write_timeline(&e).unwrap();
        assert_eq!(p.games["game.exe"].scenes[&Output::Mouse], "Sky");
        assert_eq!(p.startup_lighting[&Output::Mouse], "Sky");
        assert!(!p.timelines.contains_key("Stars"));
        p.remove_timeline("Sky");
        assert!(p.games["game.exe"].scenes.is_empty());
        assert!(p.startup_lighting.is_empty());
    }

    #[test]
    fn a_new_timeline_can_be_named_and_saved_from_the_switch_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.open_studio(Output::Dock);
        app.desk.prefs.studio.draft.level = 88;
        app.open_studio(Output::Mouse);
        let mut frame = |events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 800.))),
                    events,
                    ..Default::default()
                },
                |ui| app.studio_dialog(ui.ctx()),
            );
        };
        let enter = || Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![]);
        // The dialog opens with the name field ready for typing.
        frame(vec![Event::Text("Stars".into())]);
        frame(vec![enter()]);
        assert!(app.desk.prefs.data.timelines.contains_key("Stars"));
        assert!(app.desk.prefs.studio.pending.is_none());
        // The switch the user asked for went through.
        assert_eq!(app.desk.prefs.studio.origin, Some(Output::Mouse));
    }

    #[test]
    fn opening_studio_from_a_device_is_not_an_edit_but_changes_protect_switch_and_exit() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.open_studio(Output::Dock);
        assert!(!app.studio_dirty());
        assert_eq!(
            app.desk.prefs.studio.draft.layers[0].target,
            Some(Output::Dock)
        );
        app.desk.prefs.studio.draft.level = 88;
        app.open_studio(Output::Mouse);
        assert!(app.studio_dirty());
        assert!(matches!(
            app.desk.prefs.studio.pending,
            Some(Intent::New(Some(Output::Mouse)))
        ));
        assert_eq!(app.desk.prefs.studio.draft.level, 88);
        app.request_exit(&ctx);
        assert!(matches!(app.desk.prefs.studio.pending, Some(Intent::Exit)));
        assert!(!app.closing);
    }
}
