//! Sequential playback for explicitly reviewed desktop shortcuts. Keep
//! small references in the queue, never copies of an expanded timeline.
use super::*;
use playback::Target;
use std::{collections::VecDeque, time::Instant};

#[derive(Clone, Debug)]
pub(super) struct Request {
    pub key: Chord,
    pub name: String,
    pub revision: [u8; 32],
    pub method: Playback,
}
impl Request {
    fn armed(&self, links: &[Link]) -> bool {
        links.iter().any(|l|l.enabled && l.chord==self.key &&
            matches!(&l.action,Destination::Macro{name,revision,method} if name==&self.name && revision==&self.revision && method==&self.method))
    }
}

// One session-only result, scoped to the exact reviewed assignment.
// A completed playback says nothing about what the target consumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultKind {
    Active,
    Finished,
    Stopped,
    Failed,
}
pub(super) struct Report {
    key: Chord,
    revision: [u8; 32],
    method: Playback,
    kind: ResultKind,
}
impl Report {
    pub(super) fn message(&self, link: &Link) -> Option<&'static str> {
        let Destination::Macro {
            revision, method, ..
        } = &link.action
        else {
            return None;
        };
        if !link.enabled
            || link.chord != self.key
            || *revision != self.revision
            || *method != self.method
        {
            return None;
        }
        Some(match self.kind {
            ResultKind::Active => tr("Playback active"),
            ResultKind::Finished => tr(
                "Last playback finished in UnSynapsed. The target app may still ignore the input.",
            ),
            ResultKind::Stopped => tr("Last playback stopped or lost focus."),
            ResultKind::Failed => tr("Last playback failed."),
        })
    }
}

#[derive(Default)]
pub(super) struct Queue(VecDeque<(Instant, Request)>);

impl Queue {
    fn push(&mut self, now: Instant, item: Request) -> bool {
        if self.0.len() >= 31 {
            return false;
        }
        self.0.push_back((now, item));
        true
    }
    fn pop(&mut self, now: Instant, links: &[Link]) -> Option<Request> {
        let (t, r) = self.0.pop_front()?;
        if now.saturating_duration_since(t) >= Duration::from_secs(120) || !r.armed(links) {
            self.0.clear();
            return None;
        }
        Some(r)
    }
}

impl State {
    fn trigger_available(&self, key: Chord) -> bool {
        // A lost X11 listener can leave the saved link enabled but unable
        // to stop an active toggle. Do not continue or advance its queue.
        !cfg!(target_os = "linux") || self.registry.registered(key)
    }

    // A new attempt must be distinguishable from an earlier successful
    // test of the same shortcut. Refreshes and releases reuse its number.
    pub(super) fn report_attempt(&mut self, report: Report) {
        self.macro_attempt = self.macro_attempt.saturating_add(1);
        self.last_macro = Some(report);
    }

    // A second ordinary press is a stop, never an implicit queue. A press
    // for a different shortcut needs its own result unless the original
    // playback failed to release, which must remain visible.
    pub(super) fn stop_for_press(&mut self, key: Chord, revision: [u8; 32], method: Playback) {
        let stopping = self.last_macro.as_ref().is_some_and(|r| {
            r.kind == ResultKind::Active
                && r.key == key
                && r.revision == revision
                && r.method == method
        });
        self.cancel_playback();
        if !stopping && self.stop_error.is_none() {
            self.report_attempt(Report {
                key,
                revision,
                method,
                kind: ResultKind::Stopped,
            });
        }
    }

    pub(super) fn cancel_button6(&mut self) {
        if let Some(mut session) = self.button6.take()
            && let Err(error) = session.stop()
        {
            self.stop_error.get_or_insert_with(|| error.to_string());
        }
    }
    pub(super) fn cancel_playback(&mut self) {
        self.device_step = None;
        let result = self
            .playing
            .take()
            .map(|mut session| session.stop())
            .transpose();
        if let Some(r) = &mut self.last_macro
            && r.kind == ResultKind::Active
        {
            r.kind = if result.is_ok() {
                ResultKind::Stopped
            } else {
                ResultKind::Failed
            };
        }
        if let Err(error) = result {
            self.stop_error.get_or_insert_with(|| error.to_string());
        }
        self.queue.0.clear();
    }
}

impl App {
    pub(super) fn play_link(&mut self, request: Request, expected: Option<&Target>) {
        if let Some(active) = &self.shortcuts.playing {
            // The foreground may already have returned to the previous
            // window. Never append another window's press to its queue.
            if request.method != Playback::Queue || !active.target.accepts(expected) {
                self.shortcuts
                    .stop_for_press(request.key, request.revision, request.method);
                return;
            }
            if !active.target.active() {
                self.shortcuts.cancel_playback();
                if self.shortcuts.stop_error.is_some() {
                    return;
                }
            } else if matches!(active.method, Playback::Held | Playback::Toggle)
                || active.combined.is_some()
            {
                self.msg = "Stop the current shortcut before starting a queue.".into();
                return;
            } else {
                if !self.shortcuts.queue.push(Instant::now(), request) {
                    self.shortcuts.cancel_playback();
                    self.info("Macro queue full. Playback stopped.");
                }
                return;
            }
        }
        self.start_item(request, expected);
    }
    fn start_item(&mut self, r: Request, target: Option<&Target>) {
        let next = self
            .shortcuts
            .sequences
            .get(&r.key)
            .filter(|s| s.0 == r.revision)
            .map_or(0, |s| s.1);
        let triggers = self
            .global_links()
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.chord)
            .collect::<Vec<_>>();
        let mut report = Report {
            key: r.key,
            revision: r.revision,
            method: r.method,
            kind: ResultKind::Active,
        };
        match playback::Session::start(
            r.key,
            &self.shortcuts.registry,
            playback::Shortcut {
                name: &r.name,
                library: &self.library.macros,
                approved: r.revision,
                triggers: &triggers,
                method: r.method,
                target,
            },
            &self.shortcuts.writer,
            next,
            &self.wake,
        ) {
            Ok(session) => self.shortcuts.playing = Some(session),
            Err(e) => {
                self.shortcuts.cancel_playback();
                report.kind = ResultKind::Failed;
                self.info(e.to_string());
            }
        }
        self.shortcuts.report_attempt(report);
    }
    pub(super) fn poll_button6(&mut self, ctx: &Context) {
        let Some(mut session) = self.shortcuts.button6.take() else {
            return;
        };
        // Check the release even when the physical source has disappeared.
        if self.editor.game_take.is_some() || !self.global_links().iter().any(|l| {
            l.enabled
                && matches!(l.action, Destination::MouseButton6 { model } if self.button6_available(model))
                && self.shortcuts.trigger_available(l.chord)
                && session.trigger.is_some_and(|key| l.conflicts(key, false))
        }) {
            self.shortcuts.button6 = Some(session);
            self.shortcuts.cancel_button6();
            return;
        }
        match session.tick() {
            Ok(playback::Progress::Playing) => {
                self.shortcuts.button6 = Some(session);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Ok(playback::Progress::Done | playback::Progress::Interrupted) => {}
            Err(e) => self.info(e.to_string()),
        }
    }
    pub(super) fn poll_shortcut_playback(&mut self, ctx: &Context) {
        let Some(mut s) = self.shortcuts.playing.take() else {
            return;
        };
        let links = self.global_links();
        let armed = (s.trigger.is_none()
            && self
                .active_stand_id()
                .is_some_and(|v| self.shortcuts.stand.is_active(v)))
            || links.iter().any(|l| {
                l.enabled
                    && Some(l.chord) == s.trigger
                    && self.shortcuts.trigger_available(l.chord)
                    && match &l.action {
                        Destination::Macro {
                            revision, method, ..
                        } => s.combined.is_none() && *revision == s.revision && *method == s.method,
                        Destination::Combined(c) => Some(c) == s.combined.as_ref(),
                        _ => false,
                    }
            });
        if !armed
            || self
                .shortcuts
                .queue
                .0
                .iter()
                .any(|(_, q)| !q.armed(links) || !self.shortcuts.trigger_available(q.key))
        {
            self.shortcuts.playing = Some(s);
            self.shortcuts.cancel_playback();
            return;
        }
        if let Some(r) = s.request() {
            self.perform_macro_control(r, s.target.active());
            self.shortcuts.playing = Some(s);
            return;
        }
        let progress = s.tick();
        if s.combined.is_none()
            && let Some(key) = s.trigger
        {
            self.shortcuts.last_macro = Some(Report {
                key,
                revision: s.revision,
                method: s.method,
                kind: match &progress {
                    Ok(playback::Progress::Playing) => ResultKind::Active,
                    Ok(playback::Progress::Done) => ResultKind::Finished,
                    Ok(playback::Progress::Interrupted) => ResultKind::Stopped,
                    Err(_) => ResultKind::Failed,
                },
            });
        }
        match progress {
            Ok(playback::Progress::Playing) => {
                self.shortcuts.playing = Some(s);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Ok(playback::Progress::Done) => {
                // Starting a worker doesn't mean it delivered the step. An
                // interruption must leave the sequence on the unfinished part.
                if s.combined.is_none()
                    && let Some(key) = s.trigger
                {
                    self.shortcuts
                        .sequences
                        .insert(key, (s.revision, s.next_command()));
                }
                if !self.shortcuts.queue.0.is_empty() {
                    let links = self.global_links().to_vec();
                    if let Some(r) = self.shortcuts.queue.pop(Instant::now(), &links) {
                        self.start_item(r, Some(&s.target));
                    }
                }
            }
            Ok(playback::Progress::Interrupted) => self.shortcuts.cancel_playback(),
            Err(e) => {
                self.shortcuts.cancel_playback();
                self.info(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_repeated_taps_and_cancel_on_edit_or_expiry() {
        let mut q = Queue::default();
        let now = Instant::now();
        let links = [104, 105].map(|usage| Link {
            chord: Chord { usage, mods: 0 },
            enabled: true,
            action: Destination::Macro {
                name: usage.to_string(),
                revision: [usage; 32],
                method: Playback::Queue,
            },
        });
        let entry = |usage: u8| Request {
            key: Chord { usage, mods: 0 },
            name: usage.to_string(),
            revision: [usage; 32],
            method: Playback::Queue,
        };
        for i in [105, 105, 104, 105] {
            assert!(q.push(now, entry(i)));
        }
        for i in [105, 105] {
            assert_eq!(q.pop(now, &links).unwrap().key.usage, i);
        }
        let mut stale = links.clone();
        stale[0].enabled = false;
        assert!(q.pop(now, &stale).is_none() && q.0.is_empty());
        for _ in 0..31 {
            assert!(q.push(now, entry(105)));
        }
        assert!(!q.push(now, entry(105)));
        assert!(q.pop(now + Duration::from_secs(120), &links).is_none() && q.0.is_empty());
    }
    #[test]
    fn a_second_press_cannot_hide_a_stop_or_release_failure() {
        let a = Chord {
            usage: 104,
            mods: 0,
        };
        let b = Chord {
            usage: 105,
            mods: 0,
        };
        let mut state = State::default();
        let active = || Report {
            key: a,
            revision: [1; 32],
            method: Playback::Toggle,
            kind: ResultKind::Active,
        };
        state.report_attempt(active());
        state.stop_for_press(a, [1; 32], Playback::Toggle);
        assert_eq!(state.macro_attempt, 1);
        assert_eq!(state.last_macro.as_ref().unwrap().kind, ResultKind::Stopped);
        state.report_attempt(active());
        state.stop_for_press(b, [2; 32], Playback::Once);
        assert_eq!(state.macro_attempt, 3);
        assert_eq!(state.last_macro.as_ref().unwrap().key, b);
        assert_eq!(state.last_macro.as_ref().unwrap().kind, ResultKind::Stopped);
        state.last_macro = Some(Report {
            kind: ResultKind::Failed,
            ..active()
        });
        state.stop_error = Some("Failed release".into());
        state.stop_for_press(b, [2; 32], Playback::Queue);
        assert_eq!(state.macro_attempt, 3);
        assert_eq!(state.last_macro.unwrap().kind, ResultKind::Failed);
    }

    #[test]
    fn shortcut_feedback_is_local_to_the_active_assignment_and_clears_on_edit() {
        let key = Chord {
            usage: 104,
            mods: 0,
        };
        let mut link = Link {
            chord: key,
            enabled: true,
            action: Destination::Macro {
                name: "example".into(),
                revision: [1; 32],
                method: Playback::Once,
            },
        };
        let mut state = State::default();
        for attempt in 1..=2 {
            state.report_attempt(Report {
                key,
                method: Playback::Once,
                revision: [1; 32],
                kind: ResultKind::Active,
            });
            state.cancel_playback();
            assert_eq!(state.macro_attempt, attempt);
        }
        let report = state.last_macro.unwrap();
        assert_eq!(report.kind, ResultKind::Stopped);
        assert!(report.message(&link).is_some());
        link.enabled = false;
        assert!(report.message(&link).is_none());
        link.enabled = true;
        link.chord.usage += 1;
        assert!(report.message(&link).is_none());
        link.chord = key;
        if let Destination::Macro { revision, .. } = &mut link.action {
            *revision = [2; 32];
        }
        assert!(report.message(&link).is_none());
    }

    #[test]
    fn previous_saved_desktop_links_still_play_once() {
        let mut old = serde_json::json!({"Macro":{"name":"sample","revision":vec![1;32]}});
        let d = serde_json::from_value::<Destination>(old.take()).unwrap();
        assert!(matches!(
            d,
            Destination::Macro {
                method: Playback::Once,
                ..
            }
        ));
    }
}
