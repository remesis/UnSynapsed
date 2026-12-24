//! CPU and GPU temperatures beside the menu bar icon. One background thread
//! samples the sensors for the menu bar, the Performance chart and the widgets.
//! AppKit objects stay on the main thread even when the window is hidden.
use super::{widgets, *};
use crate::catalog::system::cooling::{mac_sample, profile::Sensor};
use block2::RcBlock;
use objc2::runtime::{AnyObject, Bool};
use objc2_app_kit::{
    NSAccessibility, NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSCellImagePosition, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImageCacheMode, NSStringDrawing, NSVariableStatusItemLength,
};
use objc2_foundation::{NSArray, NSDictionary, NSPoint, NSRect};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// CPU and GPU in tenths of a degree.
pub(super) type Pair = [Option<u16>; 2];
const EVERY: Duration = Duration::from_secs(2);
const KEEP: Duration = Duration::from_secs(120);

struct Display {
    status: Retained<NSStatusItem>,
    icon: Retained<NSImage>,
    samples: Vec<(Instant, Pair)>,
    notice: bool,
    /// A Mac without readable sensors keeps the plain icon.
    supported: bool,
    alive: Arc<AtomicBool>,
}
thread_local! {
    static DISPLAY: RefCell<Option<Display>> = const { RefCell::new(None) };
}
/// The last two minutes, for the Performance page.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn history() -> Vec<(Instant, Pair)> {
    DISPLAY.with_borrow(|v| v.as_ref().map(|d| d.samples.clone()).unwrap_or_default())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Heat {
    Normal,
    Warm,
    Hot,
}
fn heat(value: Option<u16>) -> Heat {
    // Judge the whole degrees on show, so one number never has two colours.
    match value.map_or(0, degrees) {
        95.. => Heat::Hot,
        80.. => Heat::Warm,
        _ => Heat::Normal,
    }
}
fn degrees(deci: u16) -> u16 {
    (deci + 5) / 10
}
fn whole(value: Option<u16>) -> String {
    value.map_or_else(|| "—".to_owned(), |t| format!("{}°", degrees(t)))
}
fn details([cpu, gpu]: Pair) -> String {
    let exact = |v: Option<u16>| {
        v.map_or_else(
            || "—".to_owned(),
            |t| format!("{:.1} °C", f32::from(t) / 10.),
        )
    };
    format!("UnSynapsed\nCPU   {}\nGPU   {}", exact(cpu), exact(gpu))
}

fn ink(heat: Heat) -> Retained<NSColor> {
    // SAFETY: AppKit's constant appearance names live for the whole process.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let is_dark = NSAppearance::currentDrawingAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark]))
        .is_some_and(|name| &*name == dark);
    // The system orange and red are too pale for small text on a light bar.
    match (heat, is_dark) {
        (Heat::Normal, _) => NSColor::labelColor(),
        (Heat::Warm, true) => NSColor::systemOrangeColor(),
        (Heat::Hot, true) => NSColor::systemRedColor(),
        (Heat::Warm, false) => NSColor::colorWithSRGBRed_green_blue_alpha(0.66, 0.29, 0., 1.),
        (Heat::Hot, false) => NSColor::colorWithSRGBRed_green_blue_alpha(0.76, 0.13, 0.1, 1.),
    }
}
/// Draw text centered on `x`. The degree sign hangs past the centered digits.
fn write(text: &str, font: &NSFont, color: &NSColor, x: f64, y: f64) {
    // SAFETY: Both keys are AppKit constants paired with their documented types.
    let style = unsafe {
        NSDictionary::<_, AnyObject>::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font as &AnyObject, color as &AnyObject],
        )
    };
    let digits = NSString::from_str(text.trim_end_matches('°'));
    // SAFETY: The attributes above match their keys.
    unsafe {
        let width = digits.sizeWithAttributes(Some(&style)).width;
        NSString::from_str(text)
            .drawAtPoint_withAttributes(NSPoint::new(x - width / 2., y), Some(&style));
    }
}
/// The icon followed by two stacked columns. Each column fits "100°" so other
/// menu bar items stay put. Colors resolve while drawing, so the text follows
/// a light or dark menu bar on each display.
fn image(icon: &Retained<NSImage>, pair: Pair) -> Retained<NSImage> {
    const HEIGHT: f64 = 22.;
    const ICON: f64 = 17.;
    const LEAD: f64 = 5.;
    const COLUMN: f64 = 31.;
    let icon = icon.clone();
    let draw = RcBlock::new(move |_: NSRect| {
        icon.drawInRect(NSRect::new(
            NSPoint::new(0., (HEIGHT - ICON) / 2.),
            NSSize::new(ICON, ICON),
        ));
        let (label, value) = (
            NSFont::systemFontOfSize_weight(7.5, 0.3),
            NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.3),
        );
        let muted = NSColor::labelColor().colorWithAlphaComponent(0.7);
        for (i, (name, v)) in ["CPU", "GPU"].into_iter().zip(pair).enumerate() {
            let x = ICON + LEAD + COLUMN * (i as f64 + 0.5) - 2.;
            write(name, &label, &muted, x, 12.);
            write(&whole(v), &value, &ink(heat(v)), x, -0.5);
        }
        Bool::YES
    });
    let size = NSSize::new(ICON + LEAD + COLUMN * 2., HEIGHT);
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
    image.setCacheMode(NSImageCacheMode::Never);
    image
}

impl Display {
    fn paint(&self) {
        if self.notice || !self.supported {
            return;
        }
        let Some(button) = MainThreadMarker::new().and_then(|mtm| self.status.button(mtm)) else {
            return;
        };
        let pair = self
            .samples
            .last()
            .filter(|(t, _)| t.elapsed() < EVERY * 3)
            .map_or([None, None], |(_, v)| *v);
        self.status.setLength(NSVariableStatusItemLength);
        button.setTitle(&NSString::from_str(""));
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        button.setImage(Some(&image(&self.icon, pair)));
        let details = NSString::from_str(&details(pair));
        button.setToolTip(Some(&details));
        button.setAccessibilityLabel(Some(&details));
    }
}
/// A notice borrows the item. Readings return once it clears.
pub(super) fn notice(active: bool) {
    DISPLAY.with_borrow_mut(|slot| {
        if let Some(d) = slot {
            d.notice = active;
            d.paint();
        }
    });
}
pub(super) fn start(status: &Retained<NSStatusItem>, icon: &Retained<NSImage>) {
    let alive = Arc::new(AtomicBool::new(true));
    DISPLAY.set(Some(Display {
        status: status.clone(),
        icon: icon.clone(),
        samples: vec![],
        notice: false,
        supported: false,
        alive: alive.clone(),
    }));
    let _ = std::thread::Builder::new()
        .name("mac-temperatures".into())
        .spawn(move || {
            let mut feed = widgets::Feed::new();
            let mut supported = false;
            while alive.load(Ordering::Relaxed) {
                let v = mac_sample(Sensor::Both);
                let pair = [v.cpu, v.gpu];
                supported |= pair != [None, None];
                if !supported {
                    // Look again later without searching for sensors constantly.
                    std::thread::park_timeout(Duration::from_secs(60));
                    continue;
                }
                if let Some(feed) = &mut feed {
                    feed.push(pair);
                }
                let (stamp, token) = (Instant::now(), alive.clone());
                dispatch2::DispatchQueue::main().exec_async(move || {
                    DISPLAY.with_borrow_mut(|slot| {
                        if let Some(d) = slot
                            && Arc::ptr_eq(&d.alive, &token)
                        {
                            d.supported = true;
                            d.samples.retain(|(t, _)| t.elapsed() < KEEP);
                            d.samples.push((stamp, pair));
                            d.paint();
                        }
                    });
                });
                std::thread::sleep(EVERY);
            }
        });
}
pub(super) fn stop() {
    if let Some(d) = DISPLAY.take() {
        d.alive.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_readings_round_and_keep_missing_values_visible() {
        assert_eq!(whole(Some(525)), "53°");
        assert_eq!(whole(Some(494)), "49°");
        assert_eq!(whole(None), "—");
        assert_eq!(
            details([Some(525), None]),
            "UnSynapsed\nCPU   52.5 °C\nGPU   —"
        );
    }
    #[test]
    fn color_marks_only_high_readings() {
        for (value, expected) in [
            (None, Heat::Normal),
            (Some(794), Heat::Normal),
            (Some(795), Heat::Warm),
            (Some(944), Heat::Warm),
            (Some(945), Heat::Hot),
        ] {
            assert_eq!(heat(value), expected);
        }
    }
}
