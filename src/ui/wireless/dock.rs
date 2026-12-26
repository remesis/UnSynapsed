//! Both generations of Mouse Dock share a connection card. Show observed
//! slots separately from verified routes. Only the latter can open an editor.
use super::*;

fn link(ui: &mut Ui, name: &str) -> bool {
    ui.add(
        Label::new(RichText::new(name).underline())
            .sense(Sense::click())
            .wrap(),
    )
    .clicked()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Child {
    Routed,
    Asleep,
    Conflict(u16),
    Unavailable,
}

impl hardware::Browser {
    fn slots(&self, receiver: u16) -> Option<Radios> {
        let unit = self.arrivals.get(&receiver)?;
        self.receiver_slots.get(&receiver).copied().filter(|s| {
            self.connected.contains(&receiver)
                && !unit.bluetooth
                && unit.pid == receiver
                && s.receiver == receiver
        })
    }

    // connected includes logical radio children. Only an actual competing
    // endpoint, or another receiver reporting this awake model, is evidence
    // of a duplicate. A dormant original dongle is still a USB endpoint.
    pub(super) fn competing_connection(&self, receiver: u16, pid: u16) -> Option<u16> {
        let products = &crate::catalog::PRODUCTS;
        let model = products.get(&pid)?.model;
        let same = |id| products.get(&id).is_some_and(|p| p.model == model);
        self.connected.iter().copied().find(|&id| {
            id != receiver
                && !self.radios.contains_key(&id)
                && (same(id)
                    || self.slots(id).is_some_and(|slots| {
                        slots.known() && slots.devices().any(|d| d.awake && same(d.pid))
                    }))
        })
    }
}

pub(super) fn conflict(ui: &mut Ui, other: u16) {
    caption(
        ui,
        trf!(
            "Another connection for this model was found. To use this receiver, disconnect {0} and rescan USB.",
            notice(crate::catalog::PRODUCTS[&other].connection_id())
        ),
    );
}

impl App {
    fn receiver_children(&self, receiver: u16) -> Result<Vec<(u16, Child)>, &'static str> {
        if !self.hardware.connected.contains(&receiver) {
            return Err(tr("Receiver offline"));
        }
        let slots = self
            .hardware
            .slots(receiver)
            .ok_or_else(|| tr("Could not read paired devices. Check the receiver again."))?;
        if !slots.known() {
            return Err(tr(
                "The receiver reported an unknown pairing. Changes are disabled.",
            ));
        }
        let mut children = Vec::new();
        for device in slots.devices() {
            let pid = device.pid;
            let routed = self.hardware.radios.get(&pid) == Some(&receiver)
                || crate::routes::paired_route(receiver, pid)
                    .is_some_and(|r| self.hardware.paired_routes.contains(&r.id));
            let status = if !device.awake {
                Child::Asleep
            } else if let Some(other) = self.hardware.competing_connection(receiver, pid) {
                Child::Conflict(other)
            } else if routed {
                Child::Routed
            } else {
                Child::Unavailable
            };
            children.push((pid, status));
        }
        if children.is_empty() {
            return Err(tr("No paired devices."));
        }
        Ok(children)
    }

    fn receiver_rows(
        &self,
        ui: &mut Ui,
        children: &Result<Vec<(u16, Child)>, &'static str>,
        mut active: impl FnMut(&mut Ui, u16, &str),
    ) {
        match children {
            Err(message) => {
                ui.label(*message);
            }
            Ok(children) => {
                for &(pid, status) in children {
                    let name = format!("Razer {}", radio_name(pid));
                    if status != Child::Routed {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(&name);
                            caption(
                                ui,
                                if status == Child::Asleep {
                                    tr("Asleep")
                                } else {
                                    tr("Awake")
                                },
                            );
                        });
                    }
                    match status {
                        Child::Asleep => caption(ui, tr("Wake the paired device and refresh.")),
                        Child::Conflict(other) => conflict(ui, other),
                        Child::Unavailable => caption(ui, tr("Check the receiver again.")),
                        Child::Routed => active(ui, pid, &name),
                    }
                }
            }
        }
    }

    pub(in crate::ui) fn receiver_summary(&self, ui: &mut Ui, receiver: u16) {
        if self.hardware.connected.contains(&receiver) {
            self.receiver_rows(ui, &self.receiver_children(receiver), |ui, _, name| {
                ui.label(name);
                caption(ui, tr("Awake"));
            });
        }
    }

    pub(in crate::ui) fn dock_pairing_page(&mut self, ui: &mut Ui, p: &crate::catalog::Product) {
        self.dock_wireless_card(ui, p.pid);
    }

    pub(in crate::ui) fn dock_wireless_card(&mut self, ui: &mut Ui, receiver: u16) {
        let width = ui.available_width();
        let (photo, _) = ui.allocate_exact_size(vec2(width, 275.), Sense::hover());
        let center = photo.center();
        for y in 1..12 {
            for x in 1..(width / 22.) as usize {
                let dot = photo.min + vec2(x as f32 * 22., y as f32 * 22.);
                let opacity = (1. - ((dot.x - center.x) / (width / 2.).max(1.)).powi(2)).max(0.);
                ui.painter().circle_filled(
                    dot,
                    0.95,
                    Color32::from_gray(37 + (opacity * 24.) as u8),
                );
            }
        }
        let bounds = Rect::from_center_size(center, vec2(190., 220.));
        if !self.photos.draw(ui, receiver, bounds) {
            self.artwork.draw(ui, "dock", bounds);
        }
        let connected = self.hardware.connected.contains(&receiver);
        let devices = self.receiver_children(receiver);
        let enabled = self.pending.is_none() && !self.pair.busy();
        let card_width = width.min(620.);
        let mut inspect = false;
        let mut utility = false;
        let mut settings = false;
        let mut open = None;
        ui.vertical_centered(|ui| {
            ui.allocate_ui_with_layout(vec2(card_width, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(card_width);
                card(ui, |ui| {
                    let at = ui.max_rect().right_top() + vec2(-2., 0.);
                    help(ui, at, tr("Check the receiver for paired devices, including sleeping ones. Unpairing requires confirmation."));
                    heading(ui, "HyperPolling Wireless");
                    let mut details = |ui: &mut Ui| {
                        self.receiver_rows(ui, &devices, |ui, pid, name| {
                            let product = crate::catalog::PRODUCTS.get(&pid).filter(|p| p.variant != "Shared");
                            // A dedicated editor can be on a different USB route.
                            let dedicated = Screen::dedicated(pid).is_some();
                            let active = self.online
                                && ((self.pid == pid && self.hardware.radios.get(&pid) == Some(&receiver))
                                    || crate::routes::paired_route(receiver, pid)
                                        .is_some_and(|r| self.pid == r.id));
                            if let Some(p) = product.filter(|_| !dedicated || active) {
                                ui.push_id(pid, |ui| {
                                    if link(ui, name) {
                                        open = Some((p, false));
                                    }
                                    if (dedicated || p.polling_tab().is_some()) && link(ui, tr("Configure Polling Rate")) {
                                        open = Some((p, true));
                                    }
                                });
                            } else {
                                ui.label(name);
                            }
                        });
                        if receiver == DOCK {
                            settings = link(ui, tr("Connection settings"));
                        }
                    };
                    let mut actions = |ui: &mut Ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            inspect |= link(ui, tr("Check connection"));
                            utility = link(ui, tr("Open Pairing Utility"));
                            if devices.as_ref().is_ok_and(|rows| rows.iter().any(|(_, status)| *status == Child::Routed)) {
                                inspect |= command(ui, tr("Unpair…")).on_hover_text(tr("Review paired devices before removing a pairing")).clicked();
                            }
                        });
                    };
                    ui.horizontal_top(|ui| {
                        if ui.available_width() >= 320. {
                            let (icon, _) = ui.allocate_exact_size(Vec2::splat(42.), Sense::hover());
                            self.artwork.symbol(ui, "pair", icon.center(), 40.);
                        }
                        let available = ui.available_width();
                        if available >= 410. {
                            ui.vertical(|ui| {
                                ui.set_width(available - 180.);
                                details(ui);
                            });
                            ui.vertical(&mut actions);
                        } else {
                            ui.vertical(|ui| {
                                details(ui);
                                ui.add_space(6.);
                                actions(ui);
                            });
                        }
                    });
                });
            });
        });
        if inspect || utility {
            self.pair.receiver_for(receiver);
            if inspect {
                self.discover();
                if connected {
                    self.pair.checking = true;
                    self.send(Job::InspectDock(receiver));
                    if self.pending.is_none() {
                        self.pair.checking = false;
                        self.pair.message = self.msg.clone();
                    }
                }
            }
        } else if settings {
            self.go(Screen::General);
        } else if let Some((p, performance)) = open {
            if !performance {
                self.open_product(p.pid);
            } else if Screen::dedicated(p.pid).is_some() {
                self.go(Screen::Performance);
            } else {
                self.open_performance(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::units::Unit, pairing::DOCK_PRO, worker::Inventory};

    fn receiver(id: u16, data: [u8; 7]) -> Inventory {
        let mut link = unsynapsed_engine::simulation::dock(data);
        link.pid = id;
        let slots = Radios::read(&mut link).unwrap();
        Inventory {
            usb: vec![id],
            arrivals: [(id, Unit::new(id, b"receiver", 1))].into(),
            receiver_slots: [(id, slots)].into(),
            ..Default::default()
        }
    }

    #[test]
    fn original_dock_keeps_observed_naga_separate_from_control_access() {
        let mut app = App::workspace(&Context::default());
        let awake = receiver(DOCK_PRO, [1, 1, 0, 0xa8, 0, 0, 0]);
        for id in [0xa7, 0xa8, 0xa9] {
            let mut scan = awake.clone();
            scan.usb.push(id);
            app.hardware.refresh(Ok(scan), false);
            assert_eq!(
                app.receiver_children(DOCK_PRO),
                Ok(vec![(0xa8, Child::Conflict(id))])
            );
            assert!(app.hardware.radios.is_empty() && app.pair.radios.is_none());
        }
        let mut scan = awake.clone();
        scan.radios.insert(0xa8, DOCK_PRO);
        app.hardware.refresh(Ok(scan), false);
        assert_eq!(
            app.receiver_children(DOCK_PRO),
            Ok(vec![(0xa8, Child::Routed)])
        );
        app.open_product(0xa8);
        let target = crate::catalog::buttons::Target {
            pid: 0xa8,
            id: 4,
            shift: true,
        };
        app.receive_catalog_button(target, Err("Incorrect layer echo".into()), false, None);
        assert_eq!(app.hardware.message, "Incorrect layer echo");
        app.catalog_memory_received(0xa8, Err("Incorrect layer echo".into()));
        app.open_product(DOCK_PRO);
        assert!(app.product.opened(DOCK_PRO));
        assert_eq!(app.hardware.arrival(0xa8), Some(awake.arrivals[&DOCK_PRO]));
        assert_eq!(
            app.receiver_children(DOCK_PRO),
            Ok(vec![(0xa8, Child::Routed)])
        );
        let asleep = receiver(DOCK_PRO, [1, 0, 0, 0xa8, 0, 0, 0]);
        app.hardware.refresh(Ok(asleep), false);
        assert_eq!(
            app.receiver_children(DOCK_PRO),
            Ok(vec![(0xa8, Child::Asleep)])
        );
        let empty = receiver(DOCK_PRO, [1, 0, 255, 255, 0, 0, 0]);
        app.hardware.refresh(Ok(empty), false);
        assert_eq!(
            app.receiver_children(DOCK_PRO),
            Err(tr("No paired devices."))
        );
        let mut unread = awake;
        unread.receiver_slots.clear();
        app.hardware.refresh(Ok(unread), false);
        assert_eq!(
            app.receiver_children(DOCK_PRO),
            Err(tr(
                "Could not read paired devices. Check the receiver again."
            ))
        );
        app.hardware.refresh(Err("Unplugged".into()), false);
        assert_eq!(app.receiver_children(DOCK_PRO), Err(tr("Receiver offline")));
    }

    #[test]
    fn duplicate_awake_receivers_and_stale_review_never_turn_into_editor_links() {
        let mut app = App::workspace(&Context::default());
        let mut scan = receiver(DOCK_PRO, [1, 1, 0, 0xa8, 0, 0, 0]);
        let second = receiver(DOCK, [2, 1, 0, 0xa8, 0, 255, 255]);
        scan.usb.push(DOCK);
        scan.arrivals.extend(second.arrivals);
        scan.receiver_slots.extend(second.receiver_slots);
        app.hardware.refresh(Ok(scan.clone()), false);
        for (id, other) in [(DOCK, DOCK_PRO), (DOCK_PRO, DOCK)] {
            assert_eq!(
                app.receiver_children(id),
                Ok(vec![(0xa8, Child::Conflict(other))])
            );
        }
        app.pair.receiver_for(DOCK_PRO);
        app.pair.checking = true;
        let slots = scan.receiver_slots[&DOCK_PRO];
        app.pair.inspected(&mut app.hardware, Ok(slots));
        app.pair.remove = Some(0xa8);
        app.pair.retain_review(&app.hardware, Some(&scan));
        assert_eq!(app.pair.radios, Some(slots));
        scan.arrivals
            .insert(DOCK_PRO, Unit::new(DOCK_PRO, b"receiver", 2));
        app.pair.retain_review(&app.hardware, Some(&scan));
        assert!(app.pair.radios.is_none() && app.pair.remove.is_none());
        app.pair.inspected(&mut app.hardware, Ok(slots));
        assert!(app.pair.radios.is_none());
    }

    #[test]
    fn sleeping_second_receiver_does_not_mask_a_live_route_or_enable_a_new_one() {
        let mut app = App::workspace(&Context::default());
        let mut scan = receiver(crate::pairing::HYPERPOLLING, [1, 1, 0, 0xab, 0, 0, 0]);
        let mat = receiver(0xcf, [2, 0, 0, 0xab, 1, 2, 0x90]);
        scan.usb.push(0xcf);
        scan.arrivals.extend(mat.arrivals);
        scan.receiver_slots.extend(mat.receiver_slots);
        scan.radios.insert(0xab, crate::pairing::HYPERPOLLING);
        app.hardware.refresh(Ok(scan), false);
        assert_eq!(
            app.receiver_children(crate::pairing::HYPERPOLLING),
            Ok(vec![(0xab, Child::Routed)])
        );
        // A reported awake device without a verified route still gets no link.
        assert_eq!(
            app.receiver_children(0xcf),
            Ok(vec![(0xab, Child::Asleep), (0x290, Child::Unavailable)])
        );
        app.pair.receiver_for(0xcf);
        app.pair.checking = true;
        app.pair
            .inspected(&mut app.hardware, Err("Timed out".into()));
        assert!(app.receiver_children(0xcf).is_err());
        assert!(app.pair.radios.is_none());
        assert_eq!(app.hardware.radios.len(), 1);
    }

    #[test]
    fn ambiguous_dock_card_names_the_other_connection_without_exposing_controls() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let mut scan = receiver(DOCK_PRO, [1, 1, 0, 0xa8, 0, 0, 0]);
        scan.usb.push(0xa8);
        app.hardware.refresh(Ok(scan), false);
        for &language in Language::ALL {
            language.activate();
            configure_fonts(&ctx);
            let frame = crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 840.))),
                    ..Default::default()
                },
                |ui| {
                    app.dock_wireless_card(ui, DOCK_PRO);
                    assert!(
                        ui.min_rect().right() <= 321.,
                        "{language:?} · {:?}",
                        ui.min_rect()
                    );
                },
            );
            let shown = |name: &str| {
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(name)))
            };
            assert!(shown("Naga V2 Pro") && shown("1532:00A8"), "{language:?}");
            assert!(!shown(tr("Configure Polling Rate")) && !shown(tr("Unpair…")));
            assert!(!app.pair.open && app.pending.is_none() && app.scan.is_none());
        }
        Language::English.activate();
    }

    #[test]
    fn shared_receiver_tracks_both_categories_without_crossing_docks() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let older = DOCK_PRO;
        let mut scan = receiver(DOCK, [2, 1, 0, DONGLE as u8, 1, 2, 0xd5]);
        let other = receiver(older, [1, 1, 0, 0xab, 0, 0, 0]);
        scan.usb.push(older);
        scan.arrivals.extend(other.arrivals);
        scan.receiver_slots.extend(other.receiver_slots);
        scan.radios = [(0x02d5, DOCK), (0x00ab, older)].into();
        scan.paired_routes.insert(DOCK);
        app.hardware.refresh(Ok(scan), false);
        assert_eq!(
            app.receiver_children(DOCK),
            Ok(vec![(DONGLE, Child::Routed), (0x02d5, Child::Routed)])
        );
        assert_eq!(
            app.receiver_children(older),
            Ok(vec![(0x00ab, Child::Routed)])
        );
        for &language in Language::ALL {
            language.activate();
            configure_fonts(&ctx);
            for width in [320., 510., 980.] {
                let _ = crate::ui::offscreen_frame(
                    &ctx,
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 800.))),
                        ..Default::default()
                    },
                    |ui| {
                        app.dock_wireless_card(ui, DOCK);
                        assert!(
                            ui.min_rect().right() <= width + 1.,
                            "{language:?} at {width} · {:?}",
                            ui.min_rect()
                        );
                    },
                );
                assert!(!app.pair.open && app.pending.is_none() && app.scan.is_none());
            }
        }
        Language::English.activate();
        app.hardware.connected = vec![older];
        assert_eq!(app.receiver_children(DOCK), Err(tr("Receiver offline")));
        app.hardware.radios.insert(0x02d5, older);
        assert_eq!(
            app.receiver_children(older),
            Ok(vec![(0x00ab, Child::Routed)])
        );
    }
}
