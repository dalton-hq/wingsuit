//! Task 44: Voxtral Realtime behind the `Stt` trait.
//!
//! Hermetic: `voxtral.c` is never run. A fake subprocess (a shell script written into the
//! test's tempdir) stands in for it: it records its arguments and its stdin and prints a
//! captured token stream, word by word, as `voxtral --stdin --silent` does. The one test that
//! needs the real binary and the 8.9 GB model is `#[ignore]`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wingsuit_ears::EarsError;
use wingsuit_ears::models;
use wingsuit_ears::stt::{Stt, SttEvent};
use wingsuit_ears::voxtral::{self, Transcript, VoxtralOpts, VoxtralStt};
use wingsuit_proto::frame::AudioChunk;

mod common;

const MS: u64 = 1_000_000;

/// A fake `voxtral` in `dir`: it writes its arguments to `args.txt`, then runs `body`
/// (POSIX sh), then copies stdin to `stdin.raw` until the pipe closes.
fn fake_voxtral(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("voxtral");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{args}'\n{body}\ncat > '{stdin}'\n",
        args = dir.join("args.txt").display(),
        stdin = dir.join("stdin.raw").display(),
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A model directory (its contents never matter to the fake).
fn model_dir(dir: &Path) -> PathBuf {
    let model = dir.join("model");
    std::fs::create_dir_all(&model).unwrap();
    model
}

/// Short timings, so the tests run quickly but still well apart from the script's pauses.
fn quick_opts() -> VoxtralOpts {
    VoxtralOpts {
        settle: Duration::from_millis(150),
        quiet: Duration::from_millis(100),
        deadline: Duration::from_millis(800),
        pad: Duration::from_millis(20),
        ..VoxtralOpts::default()
    }
}

fn chunk(t_ns: u64) -> AudioChunk {
    AudioChunk {
        t_ns,
        samples: (0..512).map(|i| i as i16 - 256).collect(),
    }
}

/// Polls `stt` until `done` says so or `limit` runs out; returns every event seen.
fn poll_until(
    stt: &mut dyn Stt,
    limit: Duration,
    done: impl Fn(&[SttEvent]) -> bool,
) -> Vec<SttEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    while start.elapsed() < limit {
        all.extend(stt.poll());
        if done(&all) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    all
}

fn has_final(events: &[SttEvent]) -> bool {
    events.iter().any(|e| matches!(e, SttEvent::Final { .. }))
}

fn partials(events: &[SttEvent]) -> Vec<(u64, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            SttEvent::Partial {
                utterance, text, ..
            } => Some((*utterance, text.clone())),
            _ => None,
        })
        .collect()
}

fn finals(events: &[SttEvent]) -> Vec<(u64, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            SttEvent::Final {
                utterance, text, ..
            } => Some((*utterance, text.clone())),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------- the subprocess

#[test]
fn parses_incremental_output() {
    let dir = tempfile::tempdir().unwrap();
    // A captured stream: tokens carry their own leading spaces, and the é of "café" comes
    // split across two writes (UTF-8 bytes C3 A9).
    let bin = fake_voxtral(
        dir.path(),
        r"printf ' Open'; sleep 0.03
printf ' the'; sleep 0.03
printf ' caf\303'; sleep 0.03
printf '\251 menu'; sleep 0.03
printf '.'",
    );
    let model = model_dir(dir.path());
    let mut stt = VoxtralStt::spawn_with(&bin, &model, quick_opts()).unwrap();
    let pushed = stt.push(&chunk(1_000 * MS));
    let mut events = pushed;
    events.extend(poll_until(&mut stt, Duration::from_secs(5), |ev| {
        partials(ev)
            .last()
            .is_some_and(|(_, t)| t == "Open the café menu.")
    }));
    stt.end_utterance();
    events.extend(poll_until(&mut stt, Duration::from_secs(5), has_final));

    let ps = partials(&events);
    assert!(!ps.is_empty(), "partials while it speaks: {events:?}");
    for (u, _) in &ps {
        assert_eq!(*u, 1, "utterances count from 1");
    }
    // Each partial carries the whole utterance so far: every one extends the one before.
    for w in ps.windows(2) {
        assert!(
            w[1].1.starts_with(w[0].1.trim_end_matches('.')),
            "partials grow: {ps:?}"
        );
    }
    assert_eq!(ps.last().unwrap().1, "Open the café menu.");
    assert_eq!(finals(&events), [(1, "Open the café menu.".to_string())]);

    drop(stt);
    // The command line `voxtral.c` is run with.
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(
        args,
        [
            "-d",
            model.to_str().unwrap(),
            "--stdin",
            "-I",
            "1",
            "--silent"
        ]
    );
    // Its stdin: raw s16le, 16 kHz mono. A little silence goes first, so the stream can
    // never start with a RIFF header and be taken for a WAV file; then the chunk, then the
    // end-of-utterance padding (silence).
    let raw = std::fs::read(dir.path().join("stdin.raw")).unwrap();
    let lead = VoxtralStt::LEAD_SAMPLES * 2;
    assert!(raw[..lead].iter().all(|&b| b == 0), "leading silence");
    let want: Vec<u8> = chunk(0)
        .samples
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    assert_eq!(&raw[lead..lead + want.len()], &want[..], "the chunk, s16le");
    let pad = &raw[lead + want.len()..];
    assert_eq!(pad.len(), 16_000 * 2 * 20 / 1000, "20 ms of padding");
    assert!(pad.iter().all(|&b| b == 0), "the padding is silence");
}

#[test]
fn utterances_increment_on_final() {
    let dir = tempfile::tempdir().unwrap();
    // The first utterance's words; the next one's only once the second chunk is in (the lead,
    // a chunk and the padding are 1_984 bytes), so they never race the first one's final.
    let bin = fake_voxtral(
        dir.path(),
        "printf ' One two.'; head -c 2500 > /dev/null; printf ' Three four.'",
    );
    let model = model_dir(dir.path());
    let opts = VoxtralOpts {
        first_utterance: 7,
        ..quick_opts()
    };
    let mut stt = VoxtralStt::spawn_with(&bin, &model, opts).unwrap();
    stt.push(&chunk(1_000 * MS));
    let first = poll_until(&mut stt, Duration::from_secs(5), |ev| {
        !partials(ev).is_empty()
    });
    assert_eq!(partials(&first).last().unwrap().0, 7, "{first:?}");
    stt.end_utterance();
    let closed = poll_until(&mut stt, Duration::from_secs(5), has_final);
    assert_eq!(finals(&closed), [(7, "One two.".to_string())]);

    // Words after the Final belong to the next utterance (the ears heard it start), never
    // to the closed one.
    stt.speech_start();
    stt.push(&chunk(2_000 * MS));
    let next = poll_until(&mut stt, Duration::from_secs(5), |ev| {
        partials(ev).last().is_some_and(|(_, t)| t == "Three four.")
    });
    for (u, t) in partials(&next) {
        assert_eq!(u, 8, "{t}");
        assert!(!t.contains("One"), "{t}");
    }
    stt.end_utterance();
    let closed = poll_until(&mut stt, Duration::from_secs(5), has_final);
    assert_eq!(finals(&closed), [(8, "Three four.".to_string())]);
}

#[test]
fn an_end_with_no_audio_since_the_last_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_voxtral(dir.path(), "printf ' Hi.'");
    let model = model_dir(dir.path());
    let mut stt = VoxtralStt::spawn_with(&bin, &model, quick_opts()).unwrap();
    // Nothing heard yet: no padding goes out.
    stt.end_utterance();
    stt.push(&chunk(1_000 * MS));
    poll_until(&mut stt, Duration::from_secs(5), |ev| {
        !partials(ev).is_empty()
    });
    stt.end_utterance();
    // A second end (push-to-talk released, then the turn end) adds nothing.
    stt.end_utterance();
    let closed = poll_until(&mut stt, Duration::from_secs(5), has_final);
    assert_eq!(finals(&closed), [(1, "Hi.".to_string())]);
    drop(stt);
    let raw = std::fs::read(dir.path().join("stdin.raw")).unwrap();
    let want = VoxtralStt::LEAD_SAMPLES * 2 + 512 * 2 + 16_000 * 2 * 20 / 1000;
    assert_eq!(raw.len(), want, "one chunk and one padding");
}

#[test]
fn spawn_refuses_a_missing_model() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_voxtral(dir.path(), "");
    let err = VoxtralStt::spawn(&bin, &dir.path().join("no-model")).unwrap_err();
    assert!(matches!(err, EarsError::ModelMissing(_)), "{err:?}");
}

#[test]
fn spawn_refuses_a_missing_binary() {
    let dir = tempfile::tempdir().unwrap();
    let model = model_dir(dir.path());
    let err = VoxtralStt::spawn(&dir.path().join("no-voxtral"), &model).unwrap_err();
    assert!(matches!(err, EarsError::Stt(_)), "{err:?}");
}

#[test]
fn a_subprocess_that_dies_is_reported_once_and_never_blocks() {
    let dir = tempfile::tempdir().unwrap();
    // It reads nothing and exits at once: every write afterwards meets a closed pipe.
    let path = dir.path().join("voxtral");
    std::fs::write(&path, "#!/bin/sh\nprintf ' Half'\nexit 3\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let model = model_dir(dir.path());
    let mut stt = VoxtralStt::spawn_with(&path, &model, quick_opts()).unwrap();
    let start = Instant::now();
    let mut failure = None;
    while start.elapsed() < Duration::from_secs(5) && failure.is_none() {
        // Far more audio than a pipe holds: a blocking write would hang here.
        for k in 0..50 {
            stt.push(&chunk(k * 32 * MS));
        }
        stt.poll();
        failure = stt.failure();
        std::thread::sleep(Duration::from_millis(5));
    }
    let failure = failure.expect("the death is reported");
    assert!(failure.contains("voxtral"), "{failure}");
    assert!(start.elapsed() < Duration::from_secs(5));
    // Dead: nothing more comes out, and pushing is still harmless.
    assert!(stt.push(&chunk(0)).is_empty());
    stt.end_utterance();
    assert!(stt.poll().is_empty());
}

/// Whether `pid` is still in the process table (a zombie still is).
fn listed(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.trim_ascii().is_empty())
}

#[test]
fn dropping_never_blocks_and_the_process_is_still_reaped() {
    let dir = tempfile::tempdir().unwrap();
    // Ignores SIGTERM and never reads stdin: closing stdin does not stop it.
    let path = dir.path().join("voxtral");
    std::fs::write(
        &path,
        "#!/bin/sh\ntrap '' TERM\nprintf ' Hi'\nwhile :; do sleep 0.05; done\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let model = model_dir(dir.path());
    let mut stt = VoxtralStt::spawn_with(&path, &model, quick_opts()).unwrap();
    // Its first output: the trap is set.
    poll_until(&mut stt, Duration::from_secs(10), |ev| {
        !partials(ev).is_empty()
    });
    let pid = stt.pid();
    assert!(listed(pid));

    let start = Instant::now();
    drop(stt);
    let took = start.elapsed();
    assert!(
        took < Duration::from_millis(50),
        "drop runs on the ears thread and must not wait: {took:?}"
    );
    // A reaper waits, signals and reaps it: gone from the process table, not a zombie.
    let start = Instant::now();
    while listed(pid) && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!listed(pid), "pid {pid} was never reaped");
}

/// A fake made from `script` alone (no argument or stdin capture).
fn raw_fake(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("voxtral");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Pushes audio and polls until `stt` fails or `limit` runs out; every event seen.
fn feed_until_failed(stt: &mut VoxtralStt, limit: Duration) -> Vec<SttEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    while start.elapsed() < limit && stt.failure().is_none() {
        for k in 0..20 {
            all.extend(stt.push(&chunk(k * 32 * MS)));
        }
        all.extend(stt.poll());
        std::thread::sleep(Duration::from_millis(5));
    }
    all
}

/// A watchdog that trips quickly, and a start allowance that never ends in a test.
fn watchdog(stall_ms: u64, start: Duration) -> VoxtralOpts {
    VoxtralOpts {
        stall: Duration::from_millis(stall_ms),
        start,
        ..quick_opts()
    }
}

#[test]
fn the_watchdog_defaults() {
    let o = VoxtralOpts::default();
    assert_eq!(o.stall, Duration::from_secs(3));
    assert_eq!(o.start, Duration::from_secs(20));
    assert_eq!(
        (o.stall, o.start),
        (voxtral::VOXTRAL_STALL, voxtral::VOXTRAL_START)
    );
}

#[test]
fn a_voxtral_that_reads_no_audio_is_stalled_once_its_start_allowance_is_over() {
    let dir = tempfile::tempdir().unwrap();
    // Alive, but it never reads stdin (a hung GPU): the pipe and then the queue fill up.
    let bin = raw_fake(dir.path(), "exec sleep 60");
    let model = model_dir(dir.path());
    let opts = watchdog(100, Duration::from_secs(1));
    let earliest_stall = opts.start + opts.stall;
    let started = Instant::now();
    let mut stt = VoxtralStt::spawn_with(&bin, &model, opts).unwrap();
    // Fill in one burst. Sleeping between batches can let the blocked write trip
    // the watchdog before the queue fills, especially on a busy runner.
    let audio = chunk(0);
    while stt.dropped() == 0 && stt.failure().is_none() && started.elapsed() < earliest_stall {
        stt.push(&audio);
    }
    assert!(stt.dropped() > 0, "expected the writer queue to fill");
    assert_eq!(stt.failure(), None, "still starting");
    feed_until_failed(&mut stt, Duration::from_secs(20));
    assert_eq!(stt.failure().as_deref(), Some("stalled"));
    assert!(
        started.elapsed() >= earliest_stall,
        "stalled during startup"
    );
    let why = stt.stall_reason().unwrap_or_default();
    assert!(why.contains("read") || why.contains("full"), "{why}");
    assert!(!stt.pending());
}

#[test]
fn a_voxtral_that_stops_printing_while_speech_comes_is_stalled() {
    let dir = tempfile::tempdir().unwrap();
    // It reads every byte, but after its first word it never prints again.
    let bin = raw_fake(dir.path(), "printf ' Hi'; cat > /dev/null");
    let model = model_dir(dir.path());
    let opts = watchdog(150, Duration::from_secs(600));
    let mut stt = VoxtralStt::spawn_with(&bin, &model, opts).unwrap();
    stt.push(&chunk(0));
    poll_until(&mut stt, Duration::from_secs(20), |ev| {
        !partials(ev).is_empty()
    });
    // Silence prints nothing, and that is no stall: only speech is owed words.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        stt.push(&chunk(0));
        stt.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stt.failure(), None);
    // The ears hear speech, audio keeps coming, and nothing is printed.
    stt.speech_start();
    feed_until_failed(&mut stt, Duration::from_secs(20));
    assert_eq!(stt.failure().as_deref(), Some("stalled"));
    assert!(
        stt.stall_reason()
            .unwrap_or_default()
            .contains("printed nothing"),
        "{:?}",
        stt.stall_reason()
    );
}

#[test]
fn starting_is_not_a_stall_and_its_audio_is_buffered_up_to_a_cap() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("go");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    // It "loads the model" (reads no audio) until the test says go, then works.
    let bin = raw_fake(
        dir.path(),
        &format!(
            "read go < '{}'\nprintf ' Ready'\ncat > /dev/null",
            fifo.display()
        ),
    );
    let model = model_dir(dir.path());
    // The watchdog would trip within its second of no progress, but the start allowance
    // covers the load. (After the load the fake drains the queue: a second is far more than a
    // loaded machine needs for its first read.)
    let opts = watchdog(1_000, Duration::from_secs(600));
    let mut stt = VoxtralStt::spawn_with(&bin, &model, opts).unwrap();
    stt.speech_start();
    // Far more than the pipe and the queue hold: the rest is dropped and counted.
    let mut events = Vec::new();
    for k in 0..600 {
        events.extend(stt.push(&chunk(k * 32 * MS)));
        events.extend(stt.poll());
    }
    // Longer than the stall: had it not been starting, the watchdog would have tripped.
    std::thread::sleep(Duration::from_millis(1_200));
    events.extend(stt.poll());
    assert_eq!(stt.failure(), None, "still starting");
    let dropped = stt.dropped();
    assert!(dropped > 0, "past the cap");
    assert!(dropped < 600, "up to the cap it was buffered: {dropped}");

    // Loaded: the buffered audio goes in, the first word comes out.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&fifo)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"go\n"))
        .unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20)
        && !(partials(&events).iter().any(|(_, t)| t == "Ready")
            && events
                .iter()
                .any(|e| matches!(e, SttEvent::AudioDropped { .. })))
    {
        events.extend(stt.push(&chunk(0)));
        events.extend(stt.poll());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stt.failure(), None, "{events:?}");
    assert!(
        partials(&events).iter().any(|(_, t)| t == "Ready"),
        "{events:?}"
    );
    // The drops are reported once the queue moves again: never silently.
    let reported: u64 = events
        .iter()
        .filter_map(|e| match e {
            SttEvent::AudioDropped { chunks, .. } => Some(*chunks),
            _ => None,
        })
        .sum();
    // (A few more may have been dropped while it drained.)
    assert!(stt.dropped() >= dropped);
    assert_eq!(reported, stt.dropped(), "{events:?}");
}

// ---------------------------------------------------------------- when the Final comes

/// The policy, pinned: after `end`, once a token has followed it, the Final comes when `quiet`
/// has passed since the last token, but never before `settle` (the tail is still being
/// decoded). With no token after the end it comes at `deadline`; never later.
fn policy() -> VoxtralOpts {
    VoxtralOpts {
        settle: Duration::from_millis(400),
        quiet: Duration::from_millis(200),
        deadline: Duration::from_millis(1200),
        ..VoxtralOpts::default()
    }
}

#[test]
fn final_waits_for_settle_then_quiet() {
    let mut t = Transcript::new(&policy());
    assert!(
        t.text(" Click", 1_000 * MS).is_empty(),
        "no partial until a tick"
    );
    let ev = t.tick(1_010 * MS);
    assert_eq!(partials(&ev), [(1, "Click".to_string())]);
    t.end(1_100 * MS);
    // The tail arrives after the end: it is part of this utterance.
    t.text(" reply", 1_350 * MS);
    let ev = t.tick(1_360 * MS);
    assert_eq!(partials(&ev), [(1, "Click reply".to_string())]);
    // 200 ms of quiet after the tail is 1_550; settle (1_100 + 400) is 1_500.
    assert!(finals(&t.tick(1_549 * MS)).is_empty());
    let ev = t.tick(1_550 * MS);
    assert_eq!(finals(&ev), [(1, "Click reply".to_string())]);
    let SttEvent::Final { t_ns, .. } = ev.last().unwrap() else {
        unreachable!()
    };
    assert_eq!(*t_ns, 1_550 * MS, "the Final is stamped when it is sent");
    assert_eq!(t.utterance(), 2);
}

#[test]
fn with_no_token_after_the_end_the_final_waits_for_the_deadline() {
    let mut t = Transcript::new(&policy());
    t.text(" Stop.", 1_000 * MS);
    t.end(1_050 * MS);
    // The tail may still be on its way (a cold GPU decodes slowly): settle is not enough.
    assert!(finals(&t.tick(2_249 * MS)).is_empty());
    assert_eq!(
        finals(&t.tick(2_250 * MS)),
        [(1, "Stop.".to_string())],
        "the deadline after the end: 1200 ms"
    );
}

#[test]
fn a_slow_tail_still_joins_its_utterance() {
    let mut t = Transcript::new(&policy());
    t.text(" Click", 1_000 * MS);
    t.end(1_000 * MS);
    // Nothing for 900 ms (past settle), then the tail.
    assert!(finals(&t.tick(1_900 * MS)).is_empty());
    t.text(" reply.", 1_900 * MS);
    assert!(finals(&t.tick(2_099 * MS)).is_empty());
    assert_eq!(
        finals(&t.tick(2_100 * MS)),
        [(1, "Click reply.".to_string())]
    );
}

#[test]
fn final_never_waits_past_the_deadline() {
    let mut t = Transcript::new(&policy());
    t.text(" Keep", 1_000 * MS);
    t.end(1_000 * MS);
    // Tokens keep coming every 150 ms (the last at 2_050): never 200 ms of quiet.
    let mut at = 1_000;
    while at < 2_000 {
        at += 150;
        t.text(" going", at * MS);
    }
    assert!(finals(&t.tick(2_199 * MS)).is_empty());
    let ev = t.tick(2_200 * MS);
    assert_eq!(finals(&ev).len(), 1, "{ev:?}");
    assert_eq!(finals(&ev)[0].0, 1);
}

fn late_words(events: &[SttEvent]) -> Vec<(u64, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            SttEvent::LateWords {
                utterance, count, ..
            } => Some((*utterance, *count)),
            _ => None,
        })
        .collect()
}

#[test]
fn text_after_the_final_and_before_speech_starts_is_dropped() {
    let mut t = Transcript::new(&policy());
    t.speech_start(900 * MS);
    t.text(" Open mail.", 1_000 * MS);
    t.end(1_000 * MS);
    t.text(" Now.", 1_100 * MS);
    // Quiet since 1_100: the Final was due at 1_400 (settle), so it goes out first. The words
    // after it are the closed utterance's slow tail, and no speech has started since: they
    // are dropped, never put in front of the next command.
    let ev = t.text(" Reply", 1_600 * MS);
    assert_eq!(finals(&ev), [(1, "Open mail. Now.".to_string())]);
    let ev = t.tick(1_610 * MS);
    assert!(partials(&ev).is_empty(), "{ev:?}");
    // Only counted, for the trace: no words.
    assert_eq!(late_words(&ev), [(1, 1)]);
    t.text(" and more", 1_700 * MS);
    assert_eq!(late_words(&t.tick(1_710 * MS)), [(1, 2)]);
    assert!(t.tick(1_720 * MS).is_empty(), "each word is counted once");

    // The ears hear speech start: what comes after it is the next utterance.
    t.speech_start(3_000 * MS);
    // A piece printed before the speech started, read only now, is still late.
    t.text(" stale", 2_900 * MS);
    t.text(" Open notes.", 3_500 * MS);
    let ev = t.tick(3_510 * MS);
    assert_eq!(partials(&ev), [(2, "Open notes.".to_string())]);
    assert_eq!(late_words(&ev), [(1, 1)]);
}

#[test]
fn speech_that_starts_while_closing_keeps_its_words() {
    let mut t = Transcript::new(&policy());
    t.speech_start(900 * MS);
    t.text(" Open", 1_000 * MS);
    t.end(1_000 * MS);
    t.text(" mail.", 1_100 * MS);
    // The user speaks again before the Final (always-listening mode).
    t.speech_start(1_200 * MS);
    let ev = t.text(" Reply", 1_600 * MS);
    assert_eq!(finals(&ev), [(1, "Open mail.".to_string())]);
    let ev = t.tick(1_610 * MS);
    assert_eq!(partials(&ev), [(2, "Reply".to_string())]);
    assert!(late_words(&ev).is_empty());
    // That speech has not been finalized: its own end waits for its final.
    t.end(2_000 * MS);
    assert!(t.pending());
}

#[test]
fn an_utterance_with_no_words_ends_without_a_final_and_keeps_its_number() {
    let mut t = Transcript::new(&policy());
    t.speech_start(900 * MS);
    t.end(1_000 * MS);
    assert!(t.tick(5_000 * MS).is_empty());
    assert_eq!(t.utterance(), 1);
    // Words after it and before new speech are its own, too late: dropped.
    t.text(" Cough", 5_010 * MS);
    assert_eq!(late_words(&t.tick(5_020 * MS)), [(1, 1)]);
    t.speech_start(5_050 * MS);
    t.text(" Late", 5_100 * MS);
    assert_eq!(partials(&t.tick(5_100 * MS)), [(1, "Late".to_string())]);
}

// ---------------------------------------------------------------- what the turn end waits for

#[test]
fn a_final_is_pending_only_for_speech_that_has_not_been_finalized() {
    let mut t = Transcript::new(&policy());
    assert!(!t.pending(), "nothing heard");
    // Audio closed with no speech heard (noise, a second turn end): nothing to wait for.
    t.end(500 * MS);
    assert!(!t.pending());
    t.tick(2_000 * MS);

    t.speech_start(2_100 * MS);
    assert!(!t.pending(), "speech, but the utterance is still open");
    t.text(" Open", 2_200 * MS);
    t.end(2_500 * MS);
    assert!(
        t.pending(),
        "speech since the last final, closing, no final yet"
    );
    t.text(" mail.", 2_600 * MS);
    assert_eq!(finals(&t.tick(2_900 * MS)), [(1, "Open mail.".to_string())]);
    assert!(!t.pending(), "finalized");
    // Another end with no new speech: nothing pending.
    t.end(3_000 * MS);
    assert!(!t.pending());
    t.tick(5_000 * MS);

    // Speech whose utterance closes without words (a cough) stops being pending too.
    t.speech_start(6_000 * MS);
    t.end(6_100 * MS);
    assert!(t.pending());
    assert!(t.tick(7_300 * MS).is_empty());
    assert!(!t.pending(), "closed at the deadline, with no final");
}

#[test]
fn the_final_is_stamped_when_it_is_sent() {
    let mut t = Transcript::new(&policy());
    t.text(" Stop.", 1_000 * MS);
    t.end(1_000 * MS);
    t.text(" now", 1_100 * MS);
    // Due at 1_400 (settle); the poll that sends it comes later.
    let ev = t.tick(1_480 * MS);
    let Some(SttEvent::Final { t_ns, .. }) = ev.last() else {
        panic!("{ev:?}")
    };
    assert_eq!(*t_ns, 1_480 * MS, "when it was sent, not when it was due");
    // Sent by a token that came after it was due: stamped with that token's time.
    t.speech_start(1_500 * MS);
    t.text(" Go", 1_600 * MS);
    t.end(1_600 * MS);
    t.text(" on.", 1_700 * MS);
    // Due at 2_000 (settle); this late token sends it.
    let ev = t.text(" next", 2_100 * MS);
    let Some(SttEvent::Final { t_ns, .. }) = ev.last() else {
        panic!("{ev:?}")
    };
    assert_eq!(*t_ns, 2_100 * MS);
}

#[test]
fn a_second_end_while_closing_keeps_the_first() {
    let mut t = Transcript::new(&policy());
    t.text(" Go", 1_000 * MS);
    t.end(1_000 * MS);
    t.text(" on.", 1_100 * MS);
    // Had this end counted, the Final would wait for 1_700.
    t.end(1_300 * MS);
    assert_eq!(finals(&t.tick(1_400 * MS)), [(1, "Go on.".to_string())]);
}

#[test]
fn whitespace_and_newlines_are_tidied() {
    let mut t = Transcript::new(&policy());
    t.text("  Hello,", 1_000 * MS);
    t.text("\n world ", 1_001 * MS);
    assert_eq!(
        partials(&t.tick(1_002 * MS)),
        [(1, "Hello, world".to_string())]
    );
    // Only a change makes a partial.
    t.text("  ", 1_003 * MS);
    assert!(partials(&t.tick(1_004 * MS)).is_empty());
}

// ---------------------------------------------------------------- paths

#[test]
fn voxtral_paths_live_in_the_models_dir() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path();
    assert_eq!(
        models::voxtral_model_in(models),
        models.join("voxtral").join("model")
    );
    // Nothing installed: no binary.
    assert_eq!(models::voxtral_binary_in(models), None);
    // Only the one in the models dir counts (any `voxtral` on PATH could be anything).
    std::fs::create_dir_all(models.join("voxtral")).unwrap();
    let ours = fake_voxtral(&models.join("voxtral"), "");
    assert_eq!(models::voxtral_binary_in(models), Some(ours));
    // A file that is not executable is not a binary.
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(plain.path().join("voxtral")).unwrap();
    std::fs::write(plain.path().join("voxtral").join("voxtral"), "").unwrap();
    assert_eq!(models::voxtral_binary_in(plain.path()), None);
    // The defaults resolve against the models dir the ONNX models use.
    assert_eq!(
        models::voxtral_model(),
        models::voxtral_model_in(&models::model_dir())
    );
}

#[test]
fn voxtral_is_installed_only_with_the_binary_and_every_model_file() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path();
    assert!(!models::voxtral_installed_in(models));
    // The fetch script makes the model dir first: an empty one is not a model.
    let model = models::voxtral_model_in(models);
    std::fs::create_dir_all(&model).unwrap();
    fake_voxtral(&models.join("voxtral"), "");
    assert!(!models::voxtral_installed_in(models));
    assert_eq!(
        models::voxtral_model_missing(&model),
        ["consolidated.safetensors", "params.json", "tekken.json"]
    );
    for f in ["params.json", "tekken.json"] {
        std::fs::write(model.join(f), "{}").unwrap();
    }
    assert!(
        !models::voxtral_installed_in(models),
        "the weights are missing"
    );
    assert_eq!(
        models::voxtral_model_missing(&model),
        ["consolidated.safetensors"]
    );
    std::fs::write(model.join("consolidated.safetensors"), "w").unwrap();
    assert!(models::voxtral_installed_in(models));
    assert!(models::voxtral_model_missing(&model).is_empty());
    // An empty file is a download that never finished.
    std::fs::write(model.join("tekken.json"), "").unwrap();
    assert!(!models::voxtral_installed_in(models));
    std::fs::write(model.join("tekken.json"), "{}").unwrap();
    // And the binary must be there too.
    std::fs::remove_file(models.join("voxtral").join("voxtral")).unwrap();
    assert!(!models::voxtral_installed_in(models));
}

// ---------------------------------------------------------------- live

/// The real `voxtral.c` and the 8.9 GB model (`scripts/fetch-voxtral.sh`). Feeds a fixture in
/// real time and reports how long the first partial took.
#[test]
#[ignore = "needs voxtral.c and the 8.9 GB Voxtral Realtime model (scripts/fetch-voxtral.sh)"]
fn live_voxtral_first_partial() {
    let model = models::voxtral_model();
    let Some(bin) = models::voxtral_binary() else {
        panic!("voxtral.c not found: run scripts/fetch-voxtral.sh");
    };
    assert!(model.is_dir(), "no model at {}", model.display());
    let audio = common::read_wav("dana.wav");
    let pcm: Vec<i16> = audio.iter().map(|s| (s * 32768.0) as i16).collect();
    let mut stt = VoxtralStt::spawn(&bin, &model).unwrap();
    let start = Instant::now();
    let mut first = None;
    let mut all = Vec::new();
    for (k, c) in pcm.chunks(512).enumerate() {
        let ev = stt.push(&AudioChunk {
            t_ns: k as u64 * 32 * MS,
            samples: c.to_vec(),
        });
        if first.is_none() && !partials(&ev).is_empty() {
            first = Some(start.elapsed());
        }
        all.extend(ev);
        std::thread::sleep(Duration::from_millis(32));
    }
    stt.end_utterance();
    all.extend(poll_until(&mut stt, Duration::from_secs(10), has_final));
    if first.is_none() && !partials(&all).is_empty() {
        first = Some(start.elapsed());
    }
    eprintln!("first partial after {first:?}; events: {all:?}");
    assert!(first.is_some(), "no partial: {all:?}");
    assert!(has_final(&all), "no final: {all:?}");
}
