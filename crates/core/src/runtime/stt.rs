//! Which engine transcribes speech (Task 44), kept out of the loop's main file.
//!
//! - **Apple** (the default): the shell's transcriber sends `transcript.partial` and
//!   `transcript.final`, and the core's turn end sends it `stt.finalize`.
//! - **Voxtral** (`models.stt = "voxtral"`): `voxtral.c` runs on the ears thread, next to the
//!   VAD and Smart Turn, and hears the same chunks. Its events reach the loop as the shell's
//!   transcripts do. The turn end (or a push-to-talk release) closes its utterance instead of
//!   `stt.finalize`, and whatever the shell still sends is ignored.
//!
//! **The turn end waits for Voxtral's final.** `voxtral.c` decodes about one interval behind
//! the audio, so at the turn end the last words (often all of a short command) are still
//! coming, and the pilot waits only 300 ms for a final. So the ears thread holds the turn end
//! (and everything the ears hear after it, in order) until Voxtral's final comes, at most
//! the final's deadline: the pilot then gets the final and the turn end together and acts on the
//! whole utterance. That is the added end-of-turn latency: the final's own wait
//! ([`VoxtralOpts`]: 0.4 s at the least, 1.5 s at the most).
//!
//! The shell runs Apple's transcriber only while `stt.engine` says `apple`. It hears `apple`
//! until Voxtral is really running. When Voxtral can't run (no binary or model, no ears, the
//! spawn fails, the process dies) the core falls back to Apple, says so to the shell, leaves an
//! `stt.fallback` mark with the reason, and tries again only when the setting changes.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use wingsuit_ears::models::{voxtral_binary, voxtral_model};
use wingsuit_ears::voxtral::{VoxtralOpts, VoxtralStt};
use wingsuit_ears::{EarEvent, Stt, SttEvent};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{CoreMsg, HotkeyAction, SttEngine};
use wingsuit_trace::names;

use super::{Core, Heard, ToEars};
use crate::config::SttEngine as SttSetting;

/// How often the ears thread looks for Voxtral's output while no audio comes (the mic may be
/// closed while a final is still due).
const POLL: Duration = Duration::from_millis(20);

/// How much longer than Voxtral's final deadline a turn end waits for it at most: a margin for
/// the poll. An utterance with no words has no final, so the hold is what lets it go on.
const HOLD_MARGIN: Duration = Duration::from_millis(100);

// ---------------------------------------------------------------- the ears thread's side

/// The engine on the ears thread, if one runs there.
#[derive(Default)]
pub(super) struct EarsStt {
    /// How Voxtral runs; each start sets its own first utterance.
    opts: VoxtralOpts,
    engine: Option<Box<dyn Stt>>,
    /// The engine's generation, echoed in what the thread reports.
    generation: u64,
    out: Vec<Heard>,
    /// A turn end waiting for Voxtral's final, and what the ears heard after it.
    held: Vec<Heard>,
    held_since: Option<Instant>,
}

impl EarsStt {
    pub(super) fn new(opts: VoxtralOpts) -> Self {
        Self {
            opts,
            ..Self::default()
        }
    }

    /// The longest a turn end waits for Voxtral's final.
    fn hold_max(&self) -> Duration {
        self.opts.deadline + HOLD_MARGIN
    }

    /// The next message. While an engine runs it waits at most [`POLL`] (`Ok(None)`), so
    /// output due without audio still goes out. `Err` when the loop is gone.
    pub(super) fn recv(&self, rx: &Receiver<ToEars>) -> Result<Option<ToEars>, ()> {
        if self.engine.is_none() {
            return rx.recv().map(Some).map_err(|_| ());
        }
        match rx.recv_timeout(POLL) {
            Ok(msg) => Ok(Some(msg)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(()),
        }
    }

    /// Starts Voxtral (generation `generation`), replacing any engine. Reports
    /// [`Heard::SttStarted`] or [`Heard::SttFailed`].
    pub(super) fn start(&mut self, generation: u64, first_utterance: u64) {
        self.engine = None;
        self.generation = generation;
        let opts = VoxtralOpts {
            first_utterance,
            ..self.opts.clone()
        };
        match start_voxtral(opts) {
            Ok(engine) => {
                self.engine = Some(engine);
                self.out.push(Heard::SttStarted { generation });
            }
            Err(reason) => self.out.push(Heard::SttFailed { generation, reason }),
        }
    }

    /// Stops the engine (`voxtral.c` gets end of input, then is killed if it lingers).
    pub(super) fn stop(&mut self) {
        self.engine = None;
        self.release();
    }

    /// What the ears heard (or a settle request), for the loop. A turn end while Voxtral runs
    /// waits for its final, and whatever follows waits behind it.
    pub(super) fn pass(&mut self, heard: Heard) {
        let turn_end = matches!(&heard, Heard::Events { events, .. }
            if events.iter().any(|e| matches!(e, EarEvent::TurnEnd { .. })));
        if self.held_since.is_none() && !(turn_end && self.engine.is_some()) {
            self.out.push(heard);
            return;
        }
        self.held_since.get_or_insert_with(Instant::now);
        self.held.push(heard);
    }

    /// Hands on what was held.
    fn release(&mut self) {
        self.held_since = None;
        self.out.append(&mut self.held);
    }

    /// A chunk, before the ears hear it.
    pub(super) fn audio(&mut self, chunk: &AudioChunk) {
        if let Some(e) = self.engine.as_mut() {
            let events = e.push(chunk);
            self.report(events);
        }
    }

    /// The ears' events for a chunk: a turn end closes the utterance.
    pub(super) fn heard(&mut self, events: &[EarEvent]) {
        if events.iter().any(|e| matches!(e, EarEvent::TurnEnd { .. })) {
            self.end();
        }
    }

    /// Closes the utterance (a turn end, or the push-to-talk key let go).
    pub(super) fn end(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            e.end_utterance();
        }
    }

    /// What came due without audio, and a held turn end whose wait is over.
    pub(super) fn poll(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            let events = e.poll();
            self.report(events);
        }
        let hold_max = self.hold_max();
        if self.held_since.is_some_and(|t| t.elapsed() >= hold_max) {
            self.release();
        }
    }

    /// Everything to hand the loop, in order.
    pub(super) fn take(&mut self) -> Vec<Heard> {
        std::mem::take(&mut self.out)
    }

    fn report(&mut self, events: Vec<SttEvent>) {
        let closed = events.iter().any(|e| matches!(e, SttEvent::Final { .. }));
        if !events.is_empty() {
            self.out.push(Heard::Stt(events));
        }
        // The final is out: the turn end it waited for follows it.
        if closed {
            self.release();
        }
        let failure = self.engine.as_mut().and_then(|e| e.failure());
        if let Some(reason) = failure {
            self.engine = None;
            self.release();
            self.out.push(Heard::SttFailed {
                generation: self.generation,
                reason,
            });
        }
    }
}

/// Voxtral from the models cache: the model directory and the binary must be there.
fn start_voxtral(opts: VoxtralOpts) -> Result<Box<dyn Stt>, String> {
    let model = voxtral_model();
    if !model.is_dir() {
        return Err(format!(
            "the Voxtral model is missing at {} (run scripts/fetch-voxtral.sh)",
            model.display()
        ));
    }
    let Some(binary) = voxtral_binary() else {
        return Err("voxtral.c is not installed (run scripts/fetch-voxtral.sh)".into());
    };
    VoxtralStt::spawn_with(&binary, &model, opts)
        .map(|s| Box::new(s) as Box<dyn Stt>)
        .map_err(|e| format!("voxtral: {e}"))
}

// ---------------------------------------------------------------- the loop's side

/// The loop's view: what the config asks for and what runs.
#[derive(Debug, Default)]
pub(super) struct SttState {
    /// The engine transcribing now (what the shell was last told).
    active: Active,
    /// Voxtral was asked for and has not answered yet; its generation.
    starting: Option<u64>,
    generation: u64,
    numbers: Numbers,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Active {
    #[default]
    Apple,
    Voxtral,
}

impl SttState {
    pub(super) fn voxtral(&self) -> bool {
        self.active == Active::Voxtral
    }

    fn engine(&self) -> SttEngine {
        match self.active {
            Active::Apple => SttEngine::Apple,
            Active::Voxtral => SttEngine::Voxtral,
        }
    }
}

/// Utterance numbers the pilot sees. The shell and Voxtral each count on their own, so after
/// a switch the newcomer's numbers are moved past everything given out before: the pilot never
/// sees a number twice.
#[derive(Debug, Default, Clone)]
pub(super) struct Numbers {
    /// Added to the shell's numbers.
    offset: u64,
    /// The highest number given out.
    high: u64,
    /// Voxtral ran since the shell's last transcript: rebase the shell's next number.
    rebase: bool,
}

impl Numbers {
    /// The pilot's number for the shell's utterance `u`.
    pub(super) fn shell(&mut self, u: u64) -> u64 {
        if std::mem::take(&mut self.rebase) && u.saturating_add(self.offset) <= self.high {
            self.offset = self.high + 1 - u;
        }
        let n = u.saturating_add(self.offset);
        self.high = self.high.max(n);
        n
    }

    /// Voxtral gave out `u` (it starts at [`Self::next`]).
    pub(super) fn core(&mut self, u: u64) {
        self.high = self.high.max(u);
        self.rebase = true;
    }

    /// The first number for an engine starting now.
    pub(super) fn next(&self) -> u64 {
        self.high + 1
    }
}

impl Core {
    /// Starts the engine the config asks for, or stops Voxtral. Called at start and when
    /// `models.stt` changes; never again on its own (a failure falls back, it does not retry).
    pub(super) fn choose_stt(&mut self) {
        let want_voxtral = self.cfg.models.stt == SttSetting::Voxtral;
        self.stt.generation += 1;
        self.stt.starting = None;
        if !want_voxtral {
            self.send_ears(ToEars::SttStop);
            self.set_active(Active::Apple);
            return;
        }
        if self.ears.is_none() {
            let why = if self.ears_missing {
                "Voxtral needs the ears, and the speech models are missing"
            } else {
                "Voxtral needs the ears, and they are off"
            };
            self.stt_fallback(why);
            return;
        }
        let generation = self.stt.generation;
        self.stt.starting = Some(generation);
        self.send_ears(ToEars::SttStart {
            generation,
            first_utterance: self.stt.numbers.next(),
        });
    }

    /// Sends the ears thread `msg`; a thread that is gone loses the ears.
    fn send_ears(&mut self, msg: ToEars) {
        let sent = self.ears.as_ref().map(|e| e.tx.send(msg).is_ok());
        if sent == Some(false) {
            self.lose_ears();
        }
    }

    /// Tells the shell which engine transcribes (on connect, and on every change).
    pub(super) fn announce_stt(&self) {
        self.link.send(CoreMsg::SttEngine {
            engine: self.stt.engine(),
        });
    }

    fn set_active(&mut self, next: Active) {
        if self.stt.active != next {
            self.stt.active = next;
            self.announce_stt();
        }
    }

    /// Voxtral can't run: Apple transcribes from now on, until the setting changes again.
    pub(super) fn stt_fallback(&mut self, reason: &str) {
        tracing::warn!("speech to text falls back to Apple's: {reason}");
        self.tracer.mark_at(
            names::STT_FALLBACK,
            now_ns(),
            None,
            None,
            serde_json::json!({ "reason": reason }),
        );
        self.stt.starting = None;
        if self.stt.active == Active::Voxtral {
            self.stt.numbers.rebase = true;
        }
        self.send_ears(ToEars::SttStop);
        self.set_active(Active::Apple);
    }

    /// The ears thread started Voxtral (generation `generation`).
    pub(super) fn stt_started(&mut self, generation: u64) {
        if self.stt.starting == Some(generation) {
            self.stt.starting = None;
            self.set_active(Active::Voxtral);
        }
    }

    /// Voxtral would not start, or died.
    pub(super) fn stt_failed(&mut self, generation: u64, reason: &str) {
        if generation == self.stt.generation && self.cfg.models.stt == SttSetting::Voxtral {
            self.stt_fallback(reason);
        }
    }

    /// The ears are gone, and Voxtral with them.
    pub(super) fn stt_lost_ears(&mut self) {
        if self.stt.voxtral() || self.stt.starting.is_some() {
            self.stt_fallback("the ears stopped");
        }
    }

    /// Voxtral's events, handled as the shell's transcripts are.
    pub(super) async fn stt_events(&mut self, events: Vec<SttEvent>) {
        if !self.stt.voxtral() {
            return;
        }
        for ev in events {
            match ev {
                SttEvent::Partial {
                    utterance,
                    text,
                    t_ns,
                } => {
                    self.stt.numbers.core(utterance);
                    self.transcript_partial(utterance, text, t_ns).await;
                }
                SttEvent::Final {
                    utterance,
                    text,
                    t_ns,
                } => {
                    self.stt.numbers.core(utterance);
                    self.transcript_final(utterance, text, t_ns).await;
                }
            }
        }
    }

    /// The pilot's number for a shell transcript's utterance, or `None` when Voxtral
    /// transcribes and the shell's transcript is ignored.
    pub(super) fn shell_transcript(&mut self, utterance: u64) -> Option<u64> {
        if self.stt.voxtral() {
            None
        } else {
            Some(self.stt.numbers.shell(utterance))
        }
    }

    /// The push-to-talk key let go, or a hands-free session toggled: with Voxtral, that closes
    /// the utterance (the shell finalizes Apple's own). Closing with no audio since the last
    /// close does nothing, so a toggle that starts a session is harmless.
    pub(super) fn stt_hotkey(&mut self, action: HotkeyAction) {
        if self.stt.voxtral() && matches!(action, HotkeyAction::PttUp | HotkeyAction::Toggle) {
            self.send_ears(ToEars::SttEnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// An engine whose next poll returns what the test put there.
    struct Scripted(Arc<Mutex<Vec<SttEvent>>>);

    impl Stt for Scripted {
        fn push(&mut self, _chunk: &AudioChunk) -> Vec<SttEvent> {
            Vec::new()
        }
        fn end_utterance(&mut self) {}
        fn poll(&mut self) -> Vec<SttEvent> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    fn with_engine() -> (EarsStt, Arc<Mutex<Vec<SttEvent>>>) {
        let next = Arc::new(Mutex::new(Vec::new()));
        let stt = EarsStt {
            engine: Some(Box::new(Scripted(next.clone()))),
            ..EarsStt::default()
        };
        (stt, next)
    }

    fn turn_end() -> Heard {
        Heard::Events {
            events: vec![EarEvent::TurnEnd {
                t_ns: 5,
                prob: 1.0,
                forced: false,
            }],
            utterance: 1,
        }
    }

    fn speech_start() -> Heard {
        Heard::Events {
            events: vec![EarEvent::SpeechStart { t_ns: 9 }],
            utterance: 2,
        }
    }

    /// What `take` handed on, by kind.
    fn kinds(out: &[Heard]) -> Vec<&'static str> {
        out.iter()
            .map(|h| match h {
                Heard::Events { events, .. } => match events[0] {
                    EarEvent::TurnEnd { .. } => "turn_end",
                    EarEvent::SpeechStart { .. } => "speech_start",
                    _ => "ears",
                },
                Heard::Settled(_) => "settled",
                Heard::Stt(ev) if matches!(ev.last(), Some(SttEvent::Final { .. })) => "final",
                Heard::Stt(_) => "partial",
                Heard::SttStarted { .. } => "started",
                Heard::SttFailed { .. } => "failed",
            })
            .collect()
    }

    #[test]
    fn a_turn_end_waits_for_the_final_and_what_follows_waits_behind_it() {
        let (mut stt, next) = with_engine();
        stt.pass(turn_end());
        stt.pass(speech_start());
        let (tx, _rx) = tokio::sync::oneshot::channel();
        stt.pass(Heard::Settled(tx));
        stt.poll();
        assert!(stt.take().is_empty(), "all held until the final");
        next.lock().unwrap().push(SttEvent::Final {
            utterance: 1,
            text: "Click reply.".into(),
            t_ns: 7,
        });
        stt.poll();
        assert_eq!(
            kinds(&stt.take()),
            ["final", "turn_end", "speech_start", "settled"]
        );
        // Nothing held any more: the next events go straight on.
        stt.pass(speech_start());
        assert_eq!(kinds(&stt.take()), ["speech_start"]);
    }

    #[test]
    fn a_turn_end_with_no_final_goes_on_after_hold_max() {
        let (mut stt, _next) = with_engine();
        stt.pass(turn_end());
        stt.poll();
        assert!(stt.take().is_empty());
        stt.held_since = Some(Instant::now() - stt.hold_max());
        stt.poll();
        assert_eq!(kinds(&stt.take()), ["turn_end"]);
    }

    #[test]
    fn without_voxtral_nothing_is_held() {
        let mut stt = EarsStt::default();
        stt.pass(turn_end());
        assert_eq!(kinds(&stt.take()), ["turn_end"]);
    }

    #[test]
    fn stopping_voxtral_hands_on_a_held_turn_end() {
        let (mut stt, _next) = with_engine();
        stt.pass(turn_end());
        stt.stop();
        assert_eq!(kinds(&stt.take()), ["turn_end"]);
    }

    #[test]
    fn shell_numbers_pass_through_until_voxtral_has_run() {
        let mut n = Numbers::default();
        assert_eq!(n.shell(7), 7);
        assert_eq!(n.shell(7), 7, "a partial and its final share a number");
        assert_eq!(n.shell(8), 8);
        assert_eq!(n.next(), 9);
    }

    #[test]
    fn after_voxtral_the_shell_numbers_move_past_its_numbers() {
        let mut n = Numbers::default();
        assert_eq!(n.shell(3), 3);
        // Voxtral starts at 4 and gives out 4..=6.
        assert_eq!(n.next(), 4);
        for u in 4..=6 {
            n.core(u);
        }
        // Back to Apple, whose transcriber goes on from its own 4.
        assert_eq!(n.shell(4), 7);
        assert_eq!(n.shell(4), 7);
        assert_eq!(n.shell(5), 8);
        assert_eq!(n.next(), 9);
    }

    #[test]
    fn a_shell_already_past_voxtral_keeps_its_numbers() {
        let mut n = Numbers::default();
        n.core(1);
        assert_eq!(n.shell(40), 40);
    }
}
