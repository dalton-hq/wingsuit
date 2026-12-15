//! Voxtral Realtime through `voxtral.c`, as a streaming subprocess.
//!
//! `voxtral -d <model> --stdin -I <interval> --silent` reads raw s16le 16 kHz mono PCM on
//! stdin (the core's [`AudioChunk`] format) and prints tokens to stdout as it decodes them,
//! word by word, with no utterance boundaries and no newlines. Everything here returns at once:
//! a writer thread feeds stdin through a bounded queue (a full queue drops audio rather than
//! wait), and a reader thread hands stdout back through a channel.
//!
//! **Utterances.** The core says when a turn ended ([`Stt::end_utterance`]); the words for the
//! end of the utterance arrive after that, because `voxtral.c` decodes about one interval
//! behind the audio. So the end does three things:
//! - it writes [`VoxtralOpts::pad`] of silence, which makes `voxtral.c` encode and decode the
//!   tail at once instead of waiting for more speech (its CLI has no flush);
//! - it keeps the utterance open while the tail comes in;
//! - the [`SttEvent::Final`] comes once a token has followed the end and then `quiet` has
//!   passed with none, but never before `settle` after the end. With no token after the end it
//!   comes at `deadline`, and never later ([`Transcript`] pins the rule). Waiting for a token
//!   or the deadline keeps a slow tail (a cold GPU, an M1) out of the next utterance.
//!
//! Words that come after the Final are never added to the closed utterance. Before the ears
//! hear the next speech start they are its slow tail, and are dropped (only counted, as
//! [`SttEvent::LateWords`]); after it, they start the next utterance. An utterance with no
//! words ends without a Final and keeps its number, as the shell's transcriber does.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;

use crate::EarsError;
use crate::stt::{Stt, SttEvent};

/// 16 kHz mono s16le: bytes per second of audio.
const BYTES_PER_SEC: u64 = 16_000 * 2;
/// Audio chunks queued for the writer before new ones are dropped (about 8 s of 32 ms chunks):
/// the buffer's cap while `voxtral.c` loads or falls behind.
pub const AUDIO_QUEUE: usize = 256;
/// How long `voxtral.c` may go without progress before it counts as stalled: no stdout while
/// it owes words for speech the ears heard, a write to its stdin that does not finish, or a
/// full audio queue.
pub const VOXTRAL_STALL: Duration = Duration::from_secs(3);
/// How long a new `voxtral.c` may take before its first output (loading about 9 GB from a cold
/// cache) before the stall rules apply. Audio sent meanwhile waits in the queue, up to its cap
/// ([`AUDIO_QUEUE`] chunks); past that it is dropped and counted.
pub const VOXTRAL_START: Duration = Duration::from_secs(20);

/// How long the reaper waits for `voxtral.c` to exit once its stdin is closed, and again after
/// SIGTERM, before it kills it.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// How `voxtral.c` is run and when an utterance's final comes.
#[derive(Debug, Clone, PartialEq)]
pub struct VoxtralOpts {
    /// `-I`: how much new audio `voxtral.c` gathers before it encodes. 1.0–2.0 s suits real
    /// time; below 0.5 s most of the GPU time is per-call overhead.
    pub interval_s: f32,
    /// The least time from the end of an utterance to its final: the tail is still being
    /// encoded and decoded.
    pub settle: Duration,
    /// Once a token has followed the end, the final waits until none has come for this long.
    pub quiet: Duration,
    /// The most time from the end of an utterance to its final, and when it comes if no token
    /// follows the end.
    pub deadline: Duration,
    /// Silence written at the end of an utterance, so the tail is decoded without waiting for
    /// more speech: one interval, plus the decoder's delay window, plus a margin.
    pub pad: Duration,
    /// The first utterance's number.
    pub first_utterance: u64,
    /// [`VOXTRAL_STALL`].
    pub stall: Duration,
    /// [`VOXTRAL_START`].
    pub start: Duration,
}

impl Default for VoxtralOpts {
    fn default() -> Self {
        Self {
            interval_s: 1.0,
            settle: Duration::from_millis(400),
            quiet: Duration::from_millis(250),
            deadline: Duration::from_millis(1500),
            pad: Duration::from_millis(1600),
            first_utterance: 1,
            stall: VOXTRAL_STALL,
            start: VOXTRAL_START,
        }
    }
}

// ---------------------------------------------------------------- the text

/// Turns `voxtral.c`'s token stream into utterances. Pure: every call takes its time.
///
/// Text accumulates into the open utterance; [`tick`](Self::tick) reports it as a partial when
/// it changed. After [`end`](Self::end) the utterance is closing: tokens still join it until
/// its final is due: at `max(end + settle, last token + quiet)` once a token has followed the
/// end, else at `end + deadline`, and never after `end + deadline`. The final is stamped when
/// it is sent (the tick or token that finds it due), so latency is measured as it was.
///
/// **Late words.** A token that arrives once the final was due closes the utterance first. If
/// the ears have heard no speech start since that utterance's end (or the token was printed
/// before the speech started), it is the closed utterance's slow tail: it is dropped and only
/// counted ([`SttEvent::LateWords`]), so it never starts the next command. Words after the
/// next speech start open the next utterance.
#[derive(Debug, Clone)]
pub struct Transcript {
    settle_ns: u64,
    quiet_ns: u64,
    deadline_ns: u64,
    utterance: u64,
    /// The open utterance's tokens, as printed.
    raw: String,
    /// The last partial sent for the open utterance.
    sent: String,
    /// When the latest token came.
    last_ns: u64,
    closing: Option<Closing>,
    /// When the ears last heard speech start.
    speech: Option<u64>,
    /// When the last closed utterance ended: speech after it is not finalized yet.
    closed_end: u64,
    /// Tokens are dropped as late until one comes after a fresh speech start.
    late: bool,
    /// Late words not reported yet, and the utterance they belong to.
    late_count: usize,
    late_utterance: u64,
}

#[derive(Debug, Clone, Copy)]
struct Closing {
    /// When the utterance ended.
    since: u64,
    /// The latest token since then.
    last: Option<u64>,
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

impl Transcript {
    pub fn new(opts: &VoxtralOpts) -> Self {
        Self {
            settle_ns: nanos(opts.settle),
            quiet_ns: nanos(opts.quiet),
            deadline_ns: nanos(opts.deadline),
            utterance: opts.first_utterance,
            raw: String::new(),
            sent: String::new(),
            last_ns: 0,
            closing: None,
            speech: None,
            closed_end: 0,
            late: false,
            late_count: 0,
            late_utterance: 0,
        }
    }

    /// The open utterance's number.
    pub fn utterance(&self) -> u64 {
        self.utterance
    }

    /// A piece of output that arrived at `t_ns`. Returns the previous utterance's final when
    /// it was due by then.
    pub fn text(&mut self, piece: &str, t_ns: u64) -> Vec<SttEvent> {
        let mut out = Vec::new();
        self.close_if_due(t_ns, &mut out);
        if self.late && !piece.trim().is_empty() {
            if self.fresh_speech().is_some_and(|s| t_ns >= s) {
                self.late = false;
            } else {
                self.late_count += piece.split_whitespace().count();
                return out;
            }
        }
        if !piece.is_empty() {
            self.raw.push_str(piece);
            self.last_ns = t_ns;
            if let Some(c) = self.closing.as_mut() {
                c.last = Some(t_ns);
            }
        }
        out
    }

    /// The turn ended at `t_ns`. A second end while the utterance is closing changes nothing.
    pub fn end(&mut self, t_ns: u64) {
        if self.closing.is_none() {
            self.closing = Some(Closing {
                since: t_ns,
                last: None,
            });
        }
    }

    /// The ears heard speech start at `t_ns`.
    pub fn speech_start(&mut self, t_ns: u64) {
        self.speech = Some(t_ns);
    }

    /// An utterance is closing with speech in it that has not been finalized: its final (or
    /// its close with no words) is still to come.
    pub fn pending(&self) -> bool {
        self.closing.is_some() && self.fresh_speech().is_some()
    }

    /// What is due at `now_ns`: the open utterance's partial if its text changed, its final if
    /// that is due, and a count of late words dropped since the last tick.
    pub fn tick(&mut self, now_ns: u64) -> Vec<SttEvent> {
        let mut out = Vec::new();
        self.partial(&mut out);
        self.close_if_due(now_ns, &mut out);
        if self.late_count > 0 {
            out.push(SttEvent::LateWords {
                utterance: self.late_utterance,
                count: std::mem::take(&mut self.late_count),
                t_ns: now_ns,
            });
        }
        out
    }

    /// The latest speech start since the last closed utterance ended.
    fn fresh_speech(&self) -> Option<u64> {
        self.speech.filter(|&s| s > self.closed_end)
    }

    /// When the closing utterance's final is due.
    fn due(&self) -> Option<u64> {
        let c = self.closing?;
        let deadline = c.since.saturating_add(self.deadline_ns);
        let Some(last) = c.last else {
            return Some(deadline);
        };
        let settled = c.since.saturating_add(self.settle_ns);
        Some(
            settled
                .max(last.saturating_add(self.quiet_ns))
                .min(deadline),
        )
    }

    fn close_if_due(&mut self, now_ns: u64, out: &mut Vec<SttEvent>) {
        if self.due().is_none_or(|d| d > now_ns) {
            return;
        }
        let Some(closing) = self.closing.take() else {
            return;
        };
        self.partial(out);
        let text = tidy(&self.raw);
        self.raw.clear();
        self.sent.clear();
        self.closed_end = closing.since;
        self.late = true;
        self.late_utterance = self.utterance;
        if !text.is_empty() {
            out.push(SttEvent::Final {
                utterance: self.utterance,
                text,
                t_ns: now_ns,
            });
            self.utterance += 1;
        }
    }

    fn partial(&mut self, out: &mut Vec<SttEvent>) {
        let text = tidy(&self.raw);
        if !text.is_empty() && text != self.sent {
            self.sent = text.clone();
            out.push(SttEvent::Partial {
                utterance: self.utterance,
                text,
                t_ns: self.last_ns,
            });
        }
    }
}

/// Tokens carry their own leading spaces; newlines (one comes at the end of input) and runs of
/// spaces become one space, and the ends are trimmed.
fn tidy(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------- the subprocess

/// From the reader and writer threads.
enum Out {
    /// Text printed on stdout, and when it arrived.
    Text(String, u64),
    /// Stdout closed: the process is gone.
    Closed,
    /// Writing audio failed.
    WriteFailed(String),
}

/// `voxtral.c` running as a subprocess, behind [`Stt`].
pub struct VoxtralStt {
    /// `None` only once dropped (the reaper has it).
    child: Option<Child>,
    /// To the writer thread; `None` once the engine is shutting down.
    audio: Option<SyncSender<Vec<u8>>>,
    out: Receiver<Out>,
    transcript: Transcript,
    pad_bytes: usize,
    /// Audio went out since the last end of utterance.
    heard_since_end: bool,
    failed: Option<String>,
    /// Chunks dropped because the writer had fallen behind.
    dropped: u64,
    /// The watchdog's clocks.
    watch: Watch,
    stall_reason: Option<&'static str>,
}

/// What the watchdog looks at. Times are `now_ns()`.
#[derive(Debug)]
struct Watch {
    stall_ns: u64,
    /// When the start allowance runs out.
    start_until: u64,
    /// When the first stdout byte came.
    first_out: Option<u64>,
    /// When the writer's current write to stdin began; 0 while it is not writing.
    writing: Arc<AtomicU64>,
    /// Since when the queue has been full.
    full_since: Option<u64>,
    /// The first speech start since the last stdout byte: words are owed.
    owed_since: Option<u64>,
    /// Chunks dropped in the current full spell, and dropped chunks not reported yet.
    spell: u64,
    unreported: u64,
}

impl Watch {
    /// Why the engine counts as stalled at `now`, if it does. Nothing does while it starts:
    /// until its first output, or [`VoxtralOpts::start`] after the spawn. After that each clock
    /// counts from when the start ended at the earliest.
    fn stalled(&self, now: u64) -> Option<&'static str> {
        let live = match self.first_out {
            Some(t) => t.min(self.start_until),
            None if now >= self.start_until => self.start_until,
            None => return None,
        };
        let over = |since: u64| now.saturating_sub(since.max(live)) >= self.stall_ns;
        let writing = self.writing.load(Ordering::Relaxed);
        if writing != 0 && over(writing) {
            return Some("voxtral.c has not read its audio");
        }
        if self.full_since.is_some_and(over) {
            return Some("the audio queue stayed full");
        }
        if self.owed_since.is_some_and(over) {
            return Some("voxtral.c printed nothing for the speech it heard");
        }
        None
    }
}

impl VoxtralStt {
    /// Silence written before any audio: 10 ms. `voxtral --stdin` takes input that starts
    /// with `RIFF` for a WAV file, and raw audio could happen to start with those bytes.
    pub const LEAD_SAMPLES: usize = 160;

    /// Starts `binary` on the model directory `model` with the default options.
    pub fn spawn(binary: &Path, model: &Path) -> Result<Self, EarsError> {
        Self::spawn_with(binary, model, VoxtralOpts::default())
    }

    /// Starts `binary` on `model`. Fails when the model directory is missing or the binary
    /// will not start; a process that starts and then dies is reported by
    /// [`Stt::failure`].
    pub fn spawn_with(binary: &Path, model: &Path, opts: VoxtralOpts) -> Result<Self, EarsError> {
        if !model.is_dir() {
            return Err(EarsError::ModelMissing(model.to_path_buf()));
        }
        let mut child = Command::new(binary)
            .args(Self::args(model, &opts))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| EarsError::Stt(format!("starting {}: {e}", binary.display())))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(EarsError::Stt("voxtral has no stdin or stdout".into()));
        };
        let spawned = now_ns();
        let (out_tx, out) = mpsc::channel();
        let (audio, audio_rx) = mpsc::sync_channel::<Vec<u8>>(AUDIO_QUEUE);
        let writing = Arc::new(AtomicU64::new(0));
        let threads = spawn_writer(stdin, audio_rx, out_tx.clone(), writing.clone())
            .and_then(|()| spawn_reader(stdout, out_tx));
        if let Err(e) = threads {
            let _ = child.kill();
            let _ = child.wait();
            return Err(EarsError::Stt(format!("starting the voxtral threads: {e}")));
        }
        let _ = audio.try_send(vec![0; Self::LEAD_SAMPLES * 2]);
        let pad_bytes = u64::try_from(opts.pad.as_millis()).unwrap_or(0) * BYTES_PER_SEC / 1000;
        Ok(Self {
            child: Some(child),
            audio: Some(audio),
            out,
            transcript: Transcript::new(&opts),
            pad_bytes: usize::try_from(pad_bytes).unwrap_or(0) & !1,
            heard_since_end: false,
            failed: None,
            dropped: 0,
            watch: Watch {
                stall_ns: nanos(opts.stall),
                start_until: spawned.saturating_add(nanos(opts.start)),
                first_out: None,
                writing,
                full_since: None,
                owed_since: None,
                spell: 0,
                unreported: 0,
            },
            stall_reason: None,
        })
    }

    /// The command line after the binary: `-d <model> --stdin -I <interval> --silent`.
    pub fn args(model: &Path, opts: &VoxtralOpts) -> Vec<OsString> {
        vec![
            "-d".into(),
            model.as_os_str().to_owned(),
            "--stdin".into(),
            "-I".into(),
            opts.interval_s.to_string().into(),
            "--silent".into(),
        ]
    }

    /// The subprocess's pid.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }

    /// Audio chunks dropped so far because `voxtral.c` fell behind.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn send(&mut self, bytes: Vec<u8>) {
        let Some(audio) = &self.audio else { return };
        let w = &mut self.watch;
        match audio.try_send(bytes) {
            Ok(()) => {
                // The queue moves again: the spell's drops get reported.
                w.full_since = None;
                w.unreported += std::mem::take(&mut w.spell);
            }
            Err(TrySendError::Full(_)) => {
                self.dropped += 1;
                w.spell += 1;
                w.full_since.get_or_insert_with(now_ns);
            }
            // The writer is gone; it said why through `out`.
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Takes everything the threads sent and whatever is due now.
    fn collect(&mut self) -> Vec<SttEvent> {
        let mut events = Vec::new();
        loop {
            match self.out.try_recv() {
                Ok(Out::Text(text, t_ns)) => {
                    let w = &mut self.watch;
                    w.first_out.get_or_insert(t_ns);
                    if w.owed_since.is_some_and(|s| t_ns >= s) {
                        w.owed_since = None;
                    }
                    events.extend(self.transcript.text(&text, t_ns));
                }
                Ok(Out::WriteFailed(e)) => self.fail(format!("writing audio to voxtral: {e}")),
                Ok(Out::Closed) | Err(mpsc::TryRecvError::Disconnected) => {
                    let status = match self.child.as_mut().map(Child::try_wait) {
                        Some(Ok(Some(status))) => format!(" ({status})"),
                        _ => String::new(),
                    };
                    self.fail(format!("voxtral exited{status}"));
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if self.failed.is_some() {
            return events;
        }
        let now = now_ns();
        if let Some(why) = self.watch.stalled(now) {
            self.stall_reason = Some(why);
            self.fail("stalled".into());
            return events;
        }
        events.extend(self.transcript.tick(now));
        if self.watch.unreported > 0 {
            events.push(SttEvent::AudioDropped {
                chunks: std::mem::take(&mut self.watch.unreported),
                t_ns: now,
            });
        }
        events
    }

    /// Why the watchdog failed the engine, when it did (the failure itself says `stalled`).
    pub fn stall_reason(&self) -> Option<&'static str> {
        self.stall_reason
    }

    fn fail(&mut self, why: String) {
        if self.failed.is_none() {
            self.failed = Some(why);
            self.audio = None;
        }
    }
}

impl std::fmt::Debug for VoxtralStt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoxtralStt")
            .field("pid", &self.pid())
            .field("utterance", &self.transcript.utterance())
            .field("failed", &self.failed)
            .field("dropped", &self.dropped)
            .finish_non_exhaustive()
    }
}

impl Stt for VoxtralStt {
    fn push(&mut self, chunk: &AudioChunk) -> Vec<SttEvent> {
        if self.failed.is_some() {
            return Vec::new();
        }
        if !chunk.samples.is_empty() {
            let bytes = chunk.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.send(bytes);
            self.heard_since_end = true;
        }
        self.collect()
    }

    fn end_utterance(&mut self) {
        if self.failed.is_some() || !std::mem::take(&mut self.heard_since_end) {
            return;
        }
        if self.pad_bytes > 0 {
            self.send(vec![0; self.pad_bytes]);
        }
        self.transcript.end(now_ns());
    }

    fn speech_start(&mut self) {
        let now = now_ns();
        self.transcript.speech_start(now);
        // Speech is owed words: printing nothing for it is a stall.
        self.watch.owed_since.get_or_insert(now);
    }

    fn dropped(&self) -> u64 {
        self.dropped
    }

    fn pending(&self) -> bool {
        self.failed.is_none() && self.transcript.pending()
    }

    fn poll(&mut self) -> Vec<SttEvent> {
        if self.failed.is_some() {
            return Vec::new();
        }
        self.collect()
    }

    fn failure(&mut self) -> Option<String> {
        self.failed.clone()
    }
}

impl Drop for VoxtralStt {
    /// Closes stdin (`voxtral.c` then finishes and exits) and hands the process to a reaper
    /// thread. Never waits: this runs on the ears thread.
    fn drop(&mut self) {
        self.audio = None;
        if let Some(child) = self.child.take() {
            reap(child);
        }
    }
}

/// Waits for `child` off the caller's thread: [`EXIT_GRACE`] for it to exit on its own, then
/// SIGTERM and [`EXIT_GRACE`] again, then SIGKILL; it is always reaped, so no zombie is left.
fn reap(child: Child) {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
    let theirs = shared.clone();
    let reaper = std::thread::Builder::new()
        .name("wingsuit-voxtral-reap".into())
        .spawn(move || {
            let Some(mut child) = theirs.lock().ok().and_then(|mut c| c.take()) else {
                return;
            };
            if exited_within(&mut child, EXIT_GRACE) {
                return;
            }
            if let Ok(pid) = libc::pid_t::try_from(child.id()) {
                // SAFETY: the child is not reaped yet, so its pid can't name another process.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            if exited_within(&mut child, EXIT_GRACE) {
                return;
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    if reaper.is_err() {
        // No thread: SIGKILL ends it at once, and it is reaped here.
        if let Some(mut child) = shared.lock().ok().and_then(|mut c| c.take()) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Whether `child` exits (and is reaped) within `limit`.
fn exited_within(child: &mut Child, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) if start.elapsed() >= limit => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Feeds stdin from the queue. `writing` holds when the current `write` began (0 between
/// writes), so the watchdog sees a `voxtral.c` that stopped reading.
fn spawn_writer(
    mut stdin: std::process::ChildStdin,
    audio: Receiver<Vec<u8>>,
    out: Sender<Out>,
    writing: Arc<AtomicU64>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("wingsuit-voxtral-in".into())
        .spawn(move || {
            // Ends when the engine drops its sender (after the queue is written) or a write
            // fails; stdin closes with it.
            while let Ok(bytes) = audio.recv() {
                let mut rest = &bytes[..];
                while !rest.is_empty() {
                    writing.store(now_ns().max(1), Ordering::Relaxed);
                    match stdin.write(rest) {
                        Ok(0) => {
                            let _ = out.send(Out::WriteFailed("stdin took nothing".into()));
                            return;
                        }
                        Ok(n) => rest = &rest[n..],
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            let _ = out.send(Out::WriteFailed(e.to_string()));
                            return;
                        }
                    }
                }
                writing.store(0, Ordering::Relaxed);
            }
        })
        .map(|_| ())
}

fn spawn_reader(mut stdout: std::process::ChildStdout, out: Sender<Out>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("wingsuit-voxtral-out".into())
        .spawn(move || {
            let mut buf = [0u8; 4096];
            let mut utf8 = Utf8Carry::default();
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = out.send(Out::Closed);
                        return;
                    }
                    Ok(n) => {
                        // Every read counts as output for the watchdog, even an incomplete
                        // character.
                        let text = utf8.push(&buf[..n]);
                        if out.send(Out::Text(text, now_ns())).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .map(|_| ())
}

/// Decodes UTF-8 that may arrive split across reads: an incomplete character at the end waits
/// for the next read; invalid bytes become U+FFFD.
#[derive(Debug, Default)]
struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    text.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let (good, after) = rest.split_at(e.valid_up_to());
                    text.push_str(std::str::from_utf8(good).unwrap_or_default());
                    match e.error_len() {
                        Some(bad) => {
                            text.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[bad..];
                        }
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_across_reads_waits_for_the_rest() {
        let mut c = Utf8Carry::default();
        assert_eq!(c.push(b"caf\xc3"), "caf");
        assert_eq!(c.push(b"\xa9 ok"), "\u{e9} ok");
        assert_eq!(c.push(b"\xff!"), "\u{fffd}!");
        assert!(c.pending.is_empty());
    }

    #[test]
    fn default_pad_covers_one_interval_and_the_delay_window() {
        let o = VoxtralOpts::default();
        assert!(o.pad.as_secs_f32() >= o.interval_s + 0.48, "{o:?}");
        assert!(o.settle >= o.quiet && o.deadline > o.settle, "{o:?}");
    }
}
