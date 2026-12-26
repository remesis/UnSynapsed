//! Volatile, opt-in screen color sampling. Only explicit live actions can
//! construct a request. No screen images are saved, sent or returned to the UI.
mod plan;
use crate::studio::{
    Layer, Program, Rgb, Timeline,
    ambient::{Grid, HEIGHT, TILES, WIDTH},
    quick::Area,
};
use anyhow::{Result, ensure};
pub use plan::plan;
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux::color as sample;
#[cfg(target_os = "macos")]
use mac::color as sample;
#[cfg(windows)]
use windows::color as sample;

#[cfg(target_os = "linux")]
#[derive(Default)]
enum Capture {
    #[default]
    Idle,
    Sharing(crate::screencast::Subscription),
    Stopped(Option<&'static str>),
}

/// One lighting tick. Sampling the same area for a group of devices
/// costs one downsample, independent of the number of LEDs.
pub(super) struct Batch {
    now: Instant,
    grids: BTreeMap<(u64, Area), Arc<Grid>>,
}
impl Default for Batch {
    fn default() -> Self {
        Self {
            now: Instant::now(),
            grids: BTreeMap::new(),
        }
    }
}
impl Batch {
    #[cfg(test)]
    pub(super) fn synthetic(token: u64, area: Area, grid: Grid) -> Self {
        Self {
            grids: [((token, area), Arc::new(grid))].into(),
            ..Default::default()
        }
    }
    fn grid(&mut self, token: u64, area: Area) -> Result<&Grid> {
        Ok(match self.grids.entry((token, area)) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                ensure!(
                    !crate::TEST_SUPPORT,
                    "Could not read the selected screen region."
                );
                let mut grid = Grid([[0; 3]; TILES]);
                sample(area, Some(&mut grid))?;
                e.insert(Arc::new(grid))
            }
        })
    }
}

fn paint(layer: &mut Layer, grid: &Grid) {
    if let Some(projection) = &mut layer.projection {
        let average = projection.apply(grid);
        for stop in layer.stops.values_mut() {
            *stop = average;
        }
    }
}

fn enabled(t: &Timeline) -> bool {
    t.layers
        .iter()
        .any(|l| l.enabled() && l.quick.is_some_and(|q| q.screen.is_some()))
}

/// Global brightness applies to the temporary colors. Ambient keeps the
/// exact hardware brightness of each zone, including ports set to zero.
pub(super) fn adjust(t: &Timeline, colors: &mut [u8]) {
    if t.level < 100 && enabled(t) {
        for value in colors {
            *value = super::adaptive::scale(*value, t.level);
        }
    }
}

#[derive(Default)]
pub(super) struct Ambient {
    sampled: Option<Instant>,
    interrupted: bool,
    #[cfg(target_os = "linux")]
    capture: Capture,
}

impl Ambient {
    /// A controller writes all its ports together. Wait for the first complete
    /// sample instead of sending placeholder colors during the consent dialog.
    pub(super) fn refresh(
        &mut self,
        p: &mut Program,
        token: u64,
        batch: &mut Batch,
    ) -> Result<bool> {
        let Program::Layers(t) = p else {
            #[cfg(target_os = "linux")]
            self.interrupt();
            return Ok(true);
        };
        let projection = t
            .layers
            .iter()
            .find_map(|l| l.projection.as_ref().map(|m| m.rate));
        if (self.interrupted || t.level == 0) && enabled(t) {
            // Both Studio and Quick Effects need a new explicit start.
            // Keep the last sample while other port effects continue.
            self.interrupt();
            ensure!(
                self.sampled.is_some(),
                "Ambient screen capture failed. The desktop closed the session."
            );
            return Ok(true);
        }
        let interval = projection.map_or(Duration::from_millis(150), |rate| rate.interval());
        let recent = self
            .sampled
            .is_some_and(|s| batch.now.saturating_duration_since(s) < interval);
        #[cfg(target_os = "linux")]
        if !matches!(self.capture, Capture::Idle)
            || (!crate::TEST_SUPPORT && crate::foreground::LINUX_SESSION.wayland)
        {
            return self.wayland(t, token, batch, recent);
        }
        if recent {
            return Ok(true);
        }
        let mut colors = BTreeMap::new();
        for l in t.layers.iter_mut().filter(|l| l.enabled()) {
            if let Some(a) = l.quick.and_then(|q| q.screen) {
                if l.projection.is_some() {
                    paint(l, batch.grid(token, a)?);
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(e) = colors.entry(a) {
                    ensure!(
                        !crate::TEST_SUPPORT,
                        "Could not read the selected screen region."
                    );
                    e.insert(sample(a, None)?);
                }
                for value in l.stops.values_mut() {
                    *value = colors[&a];
                }
            }
        }
        self.sampled = Some(if projection.is_some() {
            batch.now
        } else {
            Instant::now()
        });
        Ok(true)
    }

    #[cfg(target_os = "linux")]
    fn wayland(
        &mut self,
        t: &mut crate::studio::Timeline,
        token: u64,
        batch: &mut Batch,
        recent: bool,
    ) -> Result<bool> {
        let areas: std::collections::BTreeSet<_> = t
            .layers
            .iter()
            .filter(|l| l.enabled())
            .filter_map(|l| l.quick.and_then(|q| q.screen))
            .collect();
        if areas.is_empty() {
            self.interrupt();
            return Ok(true);
        }
        match &mut self.capture {
            Capture::Idle => {
                let user = crate::screencast::Subscription::start(areas)
                    .map_err(|e| anyhow::anyhow!("Ambient screen capture failed. {e}"))?;
                self.capture = Capture::Sharing(user);
            }
            Capture::Sharing(user) => user.set_areas(areas),
            Capture::Stopped(_) => {
                ensure!(
                    self.sampled.is_some(),
                    "Ambient screen capture failed. The desktop closed the session."
                );
                return Ok(true);
            }
        }
        if recent {
            return Ok(true);
        }
        let Capture::Sharing(user) = &mut self.capture else {
            unreachable!()
        };
        let projected = t
            .layers
            .iter_mut()
            .find(|l| l.enabled() && l.projection.is_some());
        let result = if let Some(layer) = projected {
            let area = layer
                .quick
                .and_then(|v| v.screen)
                .ok_or_else(|| anyhow::anyhow!("Could not read the selected screen region."))?;
            user.grid().map(|sample| {
                sample.map(|grid| {
                    paint(layer, batch.grids.entry((token, area)).or_insert(grid));
                })
            })
        } else {
            user.read().map(|sample| {
                sample.map(|colors| {
                    for layer in t.layers.iter_mut().filter(|l| l.enabled()) {
                        if let Some(area) = layer.quick.and_then(|q| q.screen) {
                            for value in layer.stops.values_mut() {
                                *value = colors[&area];
                            }
                        }
                    }
                })
            })
        };
        match result {
            Ok(Some(())) => {}
            Ok(None) => return Ok(false),
            Err(reason) => {
                // Once a row has been displayed keep its last measured colors
                // and other effects live. Another Start Ambient gets a new player.
                self.capture = Capture::Stopped(Some(reason));
                ensure!(
                    self.sampled.is_some(),
                    "Ambient screen capture failed. {reason}"
                );
                return Ok(true);
            }
        };
        self.sampled = Some(batch.now);
        Ok(true)
    }

    pub(super) fn interrupt(&mut self) {
        self.interrupted = true;
        #[cfg(target_os = "linux")]
        if matches!(self.capture, Capture::Sharing(_))
            || (matches!(self.capture, Capture::Idle) && crate::foreground::LINUX_SESSION.wayland)
        {
            self.capture = Capture::Stopped(None);
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn take_warning(&mut self) -> Option<anyhow::Error> {
        let Capture::Stopped(reason) = &mut self.capture else {
            return None;
        };
        let reason = reason.take()?;
        Some(anyhow::anyhow!("Ambient screen capture failed. {reason}"))
    }
}
fn mean(it: impl Iterator<Item = Rgb>) -> Result<Rgb> {
    let mut sums = [0u64; 3];
    let mut n = 0;
    for pixel in it {
        for (i, v) in pixel.into_iter().enumerate() {
            sums[i] += u64::from(v)
        }
        n += 1;
    }
    ensure!(n > 0, "Could not read the selected screen region.");
    Ok(sums.map(|v| ((v + n / 2) / n) as u8))
}
#[cfg(test)]
fn spatial_sample(area: Area, rate: crate::studio::ambient::Rate) -> Program {
    use crate::studio::{
        ambient::{Projection, View},
        layout,
        quick::Live,
    };
    let mut t = Timeline::default();
    t.layers[0].quick = Some(Live {
        screen: Some(area),
        random: false,
    });
    let map = layout::find(0x78, 0).unwrap();
    t.layers[0].projection = Some(Projection::new(View::WHOLE, map, false, rate));
    Program::Layers(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_reuses_its_sample_and_observes_the_selected_limit() -> Result<()> {
        use crate::studio::ambient::Rate;
        let area = Area([10, 0, 60, 95]);
        for rate in [Rate::Two, Rate::Five, Rate::Ten] {
            let mut a = Ambient::default();
            let mut b = Ambient::default();
            let mut program = spatial_sample(area, rate);
            let mut first = Batch::synthetic(1, area, Grid([[70, 10, 20]; TILES]));
            let mut next = Batch::synthetic(1, area, Grid([[20, 70, 10]; TILES]));
            let verify = |p: &Program, expected| {
                let Program::Layers(t) = p else {
                    unreachable!()
                };
                assert!(t.layers[0].stops.values().all(|v| *v == expected));
            };
            assert!(a.refresh(&mut program, 1, &mut first)?);
            verify(&program, [70, 10, 20]);
            assert!(b.refresh(&mut program, 1, &mut first)?);
            assert_eq!(first.grids.len(), 1);
            assert_eq!(a.sampled, b.sampled);
            next.now = first.now + rate.interval() - Duration::from_millis(1);
            assert!(a.refresh(&mut program, 1, &mut next)?);
            verify(&program, [70, 10, 20]);
            next.now += Duration::from_millis(1);
            assert!(a.refresh(&mut program, 1, &mut next)?);
            verify(&program, [20, 70, 10]);
            a.interrupt();
            first.now = next.now + Duration::from_secs(1);
            assert!(a.refresh(&mut program, 1, &mut first)?);
            verify(&program, [20, 70, 10]);
            assert!(
                Ambient::default()
                    .refresh(&mut program, 2, &mut first)
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn quick_ports_cannot_recapture_after_darkening_or_a_brief_game() -> Result<()> {
        use crate::{
            catalog::{
                Value,
                scenes::{Bank, tests::fixture},
            },
            studio::{Output, quick::Live},
        };
        for cause in ["idle", "game", "toggle"] {
            let (_, panel, mut player) = fixture()?;
            let Program::Layers(t) = &mut player.program else {
                unreachable!()
            };
            let mut unrelated = t.layers[0].clone();
            unrelated.mask = [28].into();
            t.layers.push(unrelated);
            t.level = 100;
            t.layers[0].kind = crate::studio::Kind::Static;
            t.layers[0].quick = Some(Live {
                screen: Some(Area([0, 0, 100, 100])),
                random: false,
            });
            for stop in t.layers[0].stops.values_mut() {
                *stop = [12, 34, 56];
            }
            let last = player.program.clone();
            // A prior sample is old enough to require a new screen read. Test
            // support rejects any attempt, even after the game or dimmer exits.
            let sampled = Instant::now() - Duration::from_secs(1);
            player.ambient.sampled = Some(sampled);
            let target = Output::Product(panel.pid);
            let mut bank = Bank::default();
            if cause == "game" {
                let paint = crate::chroma::fixture(
                    crate::chroma::Kind::Mousepad,
                    serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":1234}}),
                );
                player.attach_game(&panel, &paint)?;
                bank.0.insert(target, player);
                // A game may exit before its first frame is due.
                bank.end_games(&Default::default())?;
            } else if cause == "idle" {
                player.scale = 0;
                player.frame()?;
                assert_eq!(player.zones[&26].last.level, Value::Brightness(0));
                player.scale = 100;
                bank.0.insert(target, player);
            } else {
                use crate::brightness::{Memory, Scope, Turns};
                let mut rules = crate::catalog::scenes::adaptive::Rules::default();
                let mut memory = Memory::default();
                let mut turns = Turns::default();
                turns.push(crate::catalog::backlight::Action::Toggle);
                let scope = Scope {
                    pid: panel.pid,
                    slot: None,
                    turns: &turns,
                };
                bank.0.insert(target, player);
                for level in [0, 100] {
                    assert_eq!(
                        rules.brightness(&mut bank, &Default::default(), &mut memory, scope)?,
                        level
                    );
                    let z = &bank.0[&target].zones[&26];
                    assert_eq!(z.last.level, z.saved.level);
                    if level == 0 {
                        assert_eq!(z.last.color, Value::Effect(1, [0; 3]));
                    }
                }
            }
            bank.tick()?;
            let active = &bank.0[&target];
            assert!(active.program == last);
            assert_eq!(active.ambient.sampled, Some(sampled));
            assert_eq!(active.zones[&26].last.color, Value::Effect(1, [12, 34, 56]));
            bank.stop(None, None, None)?;
        }
        Ok(())
    }

    #[test]
    fn stopping_a_target_interrupts_only_its_own_capture_before_cleanup() -> Result<()> {
        use crate::{
            catalog::scenes::{Bank, tests::fixture},
            studio::Output,
        };
        let mut bank = Bank::default();
        let [a, b, c] = [0x26c, 0xf2c, 0x78].map(Output::Product);
        for (target, token) in [(a, 7), (b, 7), (c, 8)] {
            let (_, _, mut player) = fixture()?;
            player.token = token;
            bank.0.insert(target, player);
        }
        bank.interrupt_ambient(8, Some(a));
        assert!(bank.0.values().all(|p| !p.ambient.interrupted));
        bank.interrupt_ambient(7, Some(b));
        assert!(bank.0[&b].ambient.interrupted);
        assert!(!bank.0[&a].ambient.interrupted && !bank.0[&c].ambient.interrupted);
        bank.interrupt_ambient(7, None);
        assert!(bank.0[&a].ambient.interrupted && !bank.0[&c].ambient.interrupted);
        Ok(())
    }

    #[test]
    fn three_channels_are_averaged_separately() {
        assert!(mean(std::iter::empty()).is_err());
        assert_eq!(
            mean([[10, 20, 30], [20, 40, 50]].into_iter()).unwrap(),
            [15, 30, 40]
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod wayland_tests {
    use super::*;
    use crate::{
        catalog::{
            Value,
            scenes::{Bank, Panel, Player, tests::fixture},
        },
        screencast::Simulated,
        studio::{Output, quick::Live},
    };

    fn playing() -> Result<(Panel, Player, Simulated)> {
        let (_, panel, mut player) = fixture()?;
        let Program::Layers(t) = &mut player.program else {
            unreachable!()
        };
        let area = Area([0, 0, 100, 100]);
        t.layers[0].quick = Some(Live {
            screen: Some(area),
            random: false,
        });
        let (user, worker) = Simulated::start(area);
        player.ambient.capture = Capture::Sharing(user);
        Ok((panel, player, worker))
    }

    #[test]
    fn spatial_projection_waits_for_wayland_consent_and_does_not_reopen() -> Result<()> {
        let area = Area([25, 25, 75, 75]);
        let (user, mut worker) = Simulated::start(area);
        let mut ambient = Ambient {
            capture: Capture::Sharing(user),
            ..Default::default()
        };
        let mut program = spatial_sample(area, crate::studio::ambient::Rate::Five);
        let original = program.clone();
        let mut batch = Batch::default();
        assert!(!ambient.refresh(&mut program, 1, &mut batch)?);
        assert!(program == original && batch.grids.is_empty());
        worker.frame([32, 64, 128]);
        assert!(ambient.refresh(&mut program, 1, &mut batch)?);
        let Program::Layers(t) = &program else {
            unreachable!()
        };
        assert!(t.layers[0].stops.values().all(|v| *v == [32, 64, 128]));
        worker.fail("The desktop closed the session.");
        let last = program.clone();
        batch.now += Duration::from_secs(1);
        assert!(ambient.refresh(&mut program, 1, &mut batch)?);
        assert!(worker.stopped());
        assert!(ambient.take_warning().is_some());
        assert!(ambient.refresh(&mut program, 1, &mut batch)?);
        assert!(program == last && ambient.take_warning().is_none());
        Ok(())
    }

    #[test]
    fn pending_and_denied_capture_do_not_write_placeholder_colors() -> Result<()> {
        let (panel, mut player, mut worker) = playing()?;
        let region = panel.zones[&26];
        let before = region.read(&mut player.link)?;
        player.frame()?;
        assert_eq!(region.read(&mut player.link)?, before);
        worker.fail("Desktop permission denied or cancelled.");
        let error = player.frame().unwrap_err();
        assert_eq!(
            error.to_string(),
            "Ambient screen capture failed. Desktop permission denied or cancelled."
        );
        assert_eq!(region.read(&mut player.link)?, before);
        assert!(worker.stopped());
        Ok(())
    }

    #[test]
    fn pending_stop_and_lost_permission_never_overwrite_external_changes() -> Result<()> {
        for pending in [true, false] {
            let (panel, mut player, mut worker) = playing()?;
            let region = panel.zones[&26];
            if !pending {
                worker.frame([25, 40, 50]);
            }
            player.frame()?;
            let level = region.read(&mut player.link)?.level;
            let changed = Value::Brightness(230);
            region
                .level()
                .write_at(&mut player.link, 0, level, changed)?;
            if pending {
                player.scale = 0;
            } else {
                player.ambient.sampled = Some(Instant::now() - Duration::from_secs(1));
                worker.fail("The desktop closed the session.");
            }
            assert_eq!(player.frame().is_err(), pending);
            assert!(worker.stopped());
            assert_eq!(region.read(&mut player.link)?.level, changed);
        }
        Ok(())
    }

    #[test]
    fn lost_permission_freezes_only_screen_colors_reports_once_and_never_reopens() -> Result<()> {
        let (panel, mut player, mut worker) = playing()?;
        let target = Output::Product(panel.pid);
        let Program::Layers(t) = &mut player.program else {
            unreachable!()
        };
        let mut unrelated = t.layers[0].clone();
        unrelated.quick = None;
        unrelated.mask = [28].into();
        let saved = unrelated.stops.clone();
        t.layers.push(unrelated);

        worker.frame([12, 34, 56]);
        player.frame()?;
        let Program::Layers(t) = &player.program else {
            unreachable!()
        };
        assert!(t.layers[0].stops.values().all(|&c| c == [12, 34, 56]));
        assert_eq!(t.layers[1].stops, saved);
        player.ambient.sampled = Some(Instant::now() - Duration::from_secs(1));
        worker.fail("The desktop closed the session.");
        let mut bank = Bank::default();
        bank.0.insert(target, player);
        assert_eq!(
            bank.tick().unwrap_err().to_string(),
            "Ambient screen capture failed. The desktop closed the session."
        );
        assert!(worker.stopped());
        worker.frame([220, 220, 220]);
        bank.tick()?;
        let Program::Layers(t) = &bank.0[&target].program else {
            unreachable!()
        };
        assert!(t.layers[0].stops.values().all(|&c| c == [12, 34, 56]));
        assert_eq!(t.layers[1].stops, saved);
        assert!(matches!(
            bank.0[&target].ambient.capture,
            Capture::Stopped(None)
        ));
        Ok(())
    }

    #[test]
    fn stop_disable_removal_and_hidden_layers_release_pending_user() -> Result<()> {
        for action in ["stop", "disable", "unplug", "hidden"] {
            let (panel, player, mut worker) = playing()?;
            let mut bank = Bank::default();
            let target = Output::Product(panel.pid);
            bank.0.insert(target, player);
            bank.stop(Some(22), Some(target), None)?;
            assert!(!worker.stopped());
            match action {
                "stop" => bank.stop(Some(7), Some(target), None)?,
                "disable" => bank.relinquish(),
                "unplug" => bank.retain(&[]),
                _ => {
                    let player = bank.0.get_mut(&target).unwrap();
                    let Program::Layers(t) = &mut player.program else {
                        unreachable!()
                    };
                    t.layers[0].visible = false;
                    assert!(player.ambient.wayland(
                        t,
                        player.token,
                        &mut Batch::default(),
                        false
                    )?);
                }
            }
            assert!(worker.stopped(), "{action}");
        }
        Ok(())
    }

    #[test]
    fn darkening_the_player_ends_capture_until_a_new_explicit_start() -> Result<()> {
        let (_, mut player, mut worker) = playing()?;
        worker.frame([1, 2, 3]);
        player.frame()?;
        player.scale = 0;
        player.frame()?;
        assert!(worker.stopped());
        player.scale = 100;
        player.frame()?;
        assert!(matches!(player.ambient.capture, Capture::Stopped(None)));
        Ok(())
    }
}
