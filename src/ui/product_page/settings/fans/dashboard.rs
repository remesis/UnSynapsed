//! Cooling pad dashboard. Only the parent dispatches reviewed device actions.
use super::*;
use std::time::Instant;

const LIME: Color32 = Color32::from_rgb(116, 235, 98);
const ICE: Color32 = Color32::from_rgb(92, 202, 255);
const MUTE: Color32 = Color32::from_rgb(164, 173, 177);
const LINE: Color32 = Color32::from_gray(53);
const WHITE: Color32 = Color32::from_gray(242);
type Samples = Vec<(Instant, [Option<u16>; 2])>;

fn panel(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Color32::from_gray(25))
        .stroke(Stroke::new(1., LINE))
        .corner_radius(12)
        .inner_margin(18)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            f(ui);
        });
}
fn text(p: &Painter, at: Pos2, align: Align2, value: impl ToString, size: f32, color: Color32) {
    p.text(at, align, value, FontId::proportional(size), color);
}
fn gauge(ui: &mut Ui, current: Option<Reading>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 198.), Sense::hover());
    let p = ui.painter();
    let center = rect.center() + vec2(0., 16.);
    let (rpm, label) = match current {
        Some(Reading::PadTargets {
            software: [_, step],
            ..
        }) => (Some(u16::from(step) * 50), tr("Software target")),
        Some(Reading::Pad {
            step, mode: 0..=2, ..
        }) if step >= 10 => (Some(u16::from(step) * 50), tr("Fan target")),
        Some(Reading::Pad { mode: 6, .. }) => (None, tr("Off preset")),
        Some(Reading::Pad { .. }) => (None, tr("On device")),
        _ => (None, tr("Target unavailable")),
    };
    let ratio = f32::from(rpm.unwrap_or_default()) / 2700.;
    for i in 0..61 {
        let t = i as f32 / 60.;
        let dir = Vec2::angled((145. + 250. * t).to_radians());
        let color = if t <= ratio && rpm.is_some() {
            LIME
        } else {
            LINE
        };
        p.line_segment(
            [center + dir * 82., center + dir * 94.],
            Stroke::new(3., color),
        );
    }
    text(
        p,
        center - vec2(0., 23.),
        Align2::CENTER_CENTER,
        rpm.map_or_else(|| "—".to_owned(), |n| n.to_string()),
        42.,
        WHITE,
    );
    text(
        p,
        center + vec2(0., 10.),
        Align2::CENTER_CENTER,
        "RPM",
        13.,
        MUTE,
    );
    text(
        p,
        center + vec2(0., 41.),
        Align2::CENTER_CENTER,
        label,
        15.,
        WHITE,
    );
    text(
        p,
        center + vec2(0., 70.),
        Align2::CENTER_CENTER,
        tr("Target only · No tachometer"),
        12.,
        MUTE,
    );
}
fn temperatures(ui: &mut Ui, history: &Samples) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 198.), Sense::hover());
    let p = ui.painter();
    let now = Instant::now();
    let values = history
        .last()
        .filter(|(t, _)| t.elapsed().as_secs() < 8)
        .map_or([None, None], |s| s.1);
    let plot = Rect::from_min_max(rect.min + vec2(0., 74.), rect.max - vec2(36., 22.));
    for c in [20, 40, 60, 80, 100] {
        let y = plot.bottom() - (c - 20) as f32 / 100. * plot.height();
        p.hline(plot.x_range(), y, Stroke::new(1., LINE));
        text(
            p,
            pos2(plot.right() + 7., y),
            Align2::LEFT_CENTER,
            format!("{c}°"),
            11.,
            MUTE,
        );
    }
    for (i, (name, color)) in [("CPU", LIME), ("GPU", ICE)].into_iter().enumerate() {
        let at = rect.min + vec2(rect.width() * 0.5 * i as f32, 0.);
        p.circle_filled(at + vec2(4., 9.), 4., color);
        text(p, at + vec2(16., 9.), Align2::LEFT_CENTER, name, 13., MUTE);
        let v = values[i].map_or_else(|| "—".into(), |n| format!("{:.1} °C", f32::from(n) / 10.));
        text(p, at + vec2(0., 23.), Align2::LEFT_TOP, v, 27., WHITE);
        let mut prev: Option<(Pos2, f32)> = None;
        for (t, pair) in history {
            let age = now.saturating_duration_since(*t).as_secs_f32();
            let Some(n) = pair[i].filter(|_| age <= 120.) else {
                prev = None;
                continue;
            };
            let pt = pos2(
                plot.right() - plot.width() * age / 120.,
                plot.bottom() - plot.height() * ((f32::from(n) - 200.) / 1000.).clamp(0., 1.),
            );
            if let Some((last, a)) = prev
                && a - age < 8.
            {
                p.line_segment([last, pt], Stroke::new(2., color));
            }
            prev = Some((pt, age));
        }
        if let Some((pt, _)) = prev {
            p.circle_filled(pt, 3., color);
        }
    }
    text(
        p,
        rect.left_bottom(),
        Align2::LEFT_BOTTOM,
        tr("2 min ago"),
        11.,
        MUTE,
    );
    text(
        p,
        pos2(plot.right(), rect.bottom()),
        Align2::RIGHT_BOTTOM,
        tr("Now"),
        11.,
        MUTE,
    );
}
pub(super) fn overview(ui: &mut Ui, current: Option<Reading>, connected: bool) {
    // Only macOS samples temperatures outside a running curve.
    #[cfg(all(target_os = "macos", not(test)))]
    let samples = Some(if connected { history(ui) } else { vec![] });
    #[cfg(any(not(target_os = "macos"), test))]
    let samples: Option<Samples> = cfg!(test).then(Vec::new);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr("Fan control"))
                .size(23.)
                .strong()
                .color(WHITE),
        );
        ui.add_space(6.);
        let (name, col) = if current.is_some() {
            (tr("USB connected"), LIME)
        } else if connected {
            (tr("Waiting for pad"), MUTE)
        } else {
            (tr("Offline"), MUTE)
        };
        ui.label(RichText::new(name).size(13.).color(col));
    });
    ui.add_space(10.);
    match samples {
        Some(samples) if ui.available_width() > 690. => {
            ui.columns(2, |cols| {
                panel(&mut cols[0], |ui| gauge(ui, current));
                panel(&mut cols[1], |ui| temperatures(ui, &samples));
            });
        }
        samples => {
            panel(ui, |ui| gauge(ui, current));
            if let Some(samples) = samples {
                ui.add_space(6.);
                panel(ui, |ui| temperatures(ui, &samples));
            }
        }
    }
    if let Some(v) = current {
        ui.add_space(6.);
        ui.label(RichText::new(notice(v.title())).color(MUTE).size(13.));
    }
    ui.add_space(10.);
}
fn choice(ui: &mut Ui, label: &str, selected: bool, width: f32, enabled: bool) -> bool {
    let (bg, fg, border) = if selected {
        (Color32::from_rgb(28, 53, 33), LIME, LIME)
    } else {
        (Color32::from_gray(36), WHITE, LINE)
    };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).color(fg).size(14.))
            .min_size(vec2(width, 36.))
            .fill(bg)
            .stroke(Stroke::new(1., border))
            .corner_radius(7),
    )
    .clicked()
}
pub(super) fn controls(ui: &mut Ui, program: &mut Program, current: Option<Reading>) {
    let locked = current.is_some_and(|v| !v.allows(Mode::Curve));
    ui.horizontal_wrapped(|ui| {
        for (mode, label) in [
            (Mode::Fixed, "Fixed RPM"),
            (Mode::Auto, "On device"),
            (Mode::Curve, "Smart Fan Curve"),
            (Mode::Off, "Fan off"),
        ] {
            if choice(
                ui,
                tr(label),
                program.mode == mode,
                108.,
                mode != Mode::Curve || !locked,
            ) {
                program.mode = mode;
            }
        }
    });
    ui.add_space(8.);
    if locked {
        let msg = if matches!(current, Some(Reading::PadTargets { .. })) {
            tr(
                "Smart Fan Curve needs one restorable target. This pad reports separate firmware and software targets.",
            )
        } else {
            tr("Read a verified fan setting to unlock Smart Fan Curve.")
        };
        ui.label(RichText::new(msg).color(MUTE).size(13.));
        ui.add_space(6.);
    }
    match program.mode {
        Mode::Off => {
            ui.colored_label(Color32::from_rgb(255,186,108),tr("Turning off the fan stops airflow. Select a speed or use the pad button to restart it."));
        }
        Mode::Curve => {
            if !locked {
                let labels = program.options(PAD).into_iter().map(tr).collect::<Vec<_>>();
                if let Some(i) = option_strip(ui, &labels, program.index as usize) {
                    program.index = i as u8;
                }
                ui.horizontal_wrapped(|ui| {
                    for &s in vent::sources(PAD) {
                        if ui.selectable_label(program.source == s, s.name()).clicked() {
                            program.source = s;
                        }
                    }
                });
                super::super::performance::graph::external(ui, PAD, program, true);
            }
        }
        Mode::Auto | Mode::Fixed => {
            let fixed = program.mode == Mode::Fixed;
            let selected = program.index_for(PAD) as usize;
            let names = program.options(PAD);
            ui.columns(3, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    let name = if fixed {
                        format!("{}   {} RPM", tr(names[i]), program.levels[i])
                    } else {
                        tr(names[i]).to_owned()
                    };
                    if choice(col, &name, i == selected, col.available_width(), true) {
                        if fixed {
                            program.fixed = i as u8
                        } else {
                            program.index = i as u8
                        }
                    }
                }
            });
            ui.add_space(10.);
            if fixed {
                let n = &mut program.levels[program.fixed as usize];
                let (lo, hi) = vent::limits(PAD);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{} RPM", *n))
                            .strong()
                            .size(20.)
                            .color(WHITE),
                    );
                    ui.label(
                        RichText::new(trf!("{0}% of maximum", u32::from(*n) * 100 / u32::from(hi)))
                            .color(MUTE),
                    );
                    if ui.small_button(tr("Reset speed")).clicked() {
                        *n = Program::default_for(PAD).levels[program.fixed as usize];
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(*n > lo, Button::new("− 50").min_size(vec2(56., 30.)))
                        .clicked()
                    {
                        *n = (*n - 50).max(lo);
                    }
                    ui.spacing_mut().slider_width =
                        (ui.available_width() - 56. - ui.spacing().item_spacing.x).max(60.);
                    ui.add(
                        Slider::new(n, lo..=hi)
                            .step_by(50.)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if ui
                        .add_enabled(*n < hi, Button::new("+ 50").min_size(vec2(56., 30.)))
                        .clicked()
                    {
                        *n = (*n + 50).min(hi);
                    }
                });
                ui.horizontal(|ui| {
                    ui.colored_label(MUTE, "500 RPM");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(MUTE, "2,700 RPM");
                    });
                });
            } else {
                ui.colored_label(
                    MUTE,
                    tr("The pad manages fan speed using the selected firmware preset."),
                );
            }
        }
    }
    ui.add_space(8.);
}

#[cfg(all(target_os = "macos", not(test)))]
fn history(ui: &mut Ui) -> Samples {
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs(2));
    crate::tray::temperature_history()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dual_targets_remain_separate_and_render_without_writing() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let p = &crate::catalog::PRODUCTS[&PAD];
        app.hardware.connected.push(PAD);
        app.hardware.selected = Some(PAD);
        let reading = Reading::PadTargets {
            firmware: [0, 32],
            software: [1, 44],
        };
        app.hardware
            .received(PAD, Ok(vec![(Control::Vent(1), Ok(Value::Vent(reading)))]));
        for width in [430., 800., 1160.] {
            let mut form = Form::default();
            let out = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
                ui.set_width(width);
                app.fan_card(ui, p, &mut form);
            });
            let labels = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                labels.contains("2200") && labels.contains("1600"),
                "{labels}"
            );
            assert!(labels.contains("Smart Fan Curve needs"), "{labels}");
            assert!(!labels.contains("Review fan settings"));
            assert!(form.draft.is_empty());
            assert!(app.pending.is_none() && app.confirmation.is_none());
        }
    }
}
