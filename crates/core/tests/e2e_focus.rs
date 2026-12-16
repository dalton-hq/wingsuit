//! M5, live: two agents and the user at once, with zero stolen focus.
//!
//! Through the running Wingsuit.app (as `wingsuit do` sends it), two agents type into a
//! TextEdit document and a note while `key-poster` types into Stickies, the app the test put
//! in front on purpose. A sampler records the frontmost app every 10 ms. The test passes when
//! the sampler only ever saw Stickies, both documents got their text, and every key typed into
//! Stickies is there, in order, with nothing else.
//!
//! `#[ignore]`: it drives the real desktop. Run it with `make e2e` (docs/onboarding.md has the
//! one-time permissions it needs).

mod e2e_support;

mod e2e_focus {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use wingsuit_core::e2e;
    use wingsuit_proto::clock::now_ns;
    use wingsuit_proto::messages::TaskOverrides;

    use super::e2e_support::{self as live, Cleanup, Note, STICKIES, Sampler, Sticky, TextDoc};

    const TASK: &str = "type hello from A in TextEdit, then type hello from B in Notes";
    /// The sampler outlives the task: it is stopped once the task is done.
    const SAMPLER_MS: u64 = 300_000;
    /// The typing stops by itself after this many chunks, task or no task.
    const MAX_CHUNKS: usize = 400;

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "drives TextEdit, Notes and Stickies on the live desktop: run with make e2e"]
    async fn two_agents_zero_stolen_focus() {
        live::require_app().await;
        live::tool("frontmost-sampler");
        live::tool("key-poster");
        let stamp = now_ns();
        let env = live::eval_env("");
        let mut cleanup = Cleanup::new();

        // 1. Set up: the two documents in the background, then Stickies in front.
        let doc = TextDoc::create(&format!("e2e-focus-A-{stamp}.txt")).expect("TextEdit setup");
        let d = doc.clone();
        cleanup.push("close the TextEdit document", move || d.close());
        let note = Note::create(&env, &format!("Wingsuit e2e B {stamp}")).expect("Notes setup");
        let n = note.clone();
        cleanup.push("delete the note", move || n.delete());
        let sticky =
            Sticky::open_front(&format!("wingsuit e2e {stamp}: ")).expect("Stickies setup");
        let marker = sticky.marker.clone();
        let st = sticky.clone();
        cleanup.push("close the Stickies note", move || st.close());
        assert!(
            live::wait_frontmost(STICKIES, Duration::from_secs(5)),
            "Stickies is not in front before the task starts"
        );

        // 2. The sampler.
        let sampler = Sampler::start(SAMPLER_MS);

        // 3. The task through the app, while the "user" types into Stickies.
        let relay = live::relay().await;
        let ticket = relay
            .submit(TASK, TaskOverrides::default())
            .await
            .expect("submitting the task");
        let done = Arc::new(AtomicBool::new(false));
        let stop_typing = done.clone();
        let typist = tokio::task::spawn_blocking(move || {
            let mut typed = String::new();
            for k in 0..MAX_CHUNKS {
                if stop_typing.load(Ordering::SeqCst) {
                    break;
                }
                let chunk = format!("k{k} ");
                if let Err(e) = live::key_type(&chunk, STICKIES) {
                    return (typed, Some(e));
                }
                typed.push_str(&chunk);
            }
            (typed, None)
        });
        let report = relay.wait_task(&ticket, live::TASK_LIMIT).await;
        done.store(true, Ordering::SeqCst);
        let (typed, typing_error) = typist.await.expect("the typing thread");
        tokio::time::sleep(Duration::from_millis(500)).await;
        let samples = sampler.stop();
        drop(relay);

        // 4. Assert.
        let mut failures = Vec::new();
        if !report.finished {
            failures.push(format!(
                "the task did not finish within {} s",
                live::TASK_LIMIT.as_secs()
            ));
        }
        for line in &report.outcomes {
            eprintln!("outcome: {line:?}");
        }
        match &samples {
            Ok(samples) if samples.is_empty() => {
                failures.push("the sampler printed nothing".into())
            }
            Ok(samples) => {
                let moved = e2e::foreign_frontmost(samples, STICKIES);
                if !moved.is_empty() {
                    failures.push(format!("focus left Stickies: {moved:?}"));
                }
            }
            Err(e) => failures.push(format!("the sampler's output: {e}")),
        }
        if let Some(e) = typing_error {
            failures.push(format!("typing into Stickies stopped: {e}"));
        }
        match doc.text() {
            Ok(t) if t.to_lowercase().contains("hello from a") => {}
            Ok(t) => failures.push(format!("the TextEdit document has {t:?}, not hello from A")),
            Err(e) => failures.push(format!("reading the TextEdit document: {e}")),
        }
        match note.text() {
            Ok(t) if t.to_lowercase().contains("hello from b") => {}
            Ok(t) => failures.push(format!("the note has {t:?}, not hello from B")),
            Err(e) => failures.push(format!("reading the note: {e}")),
        }
        let want = format!("{marker}{typed}");
        match sticky.text() {
            Ok(t) if t.trim_end() == want.trim_end() => {}
            Ok(t) => failures.push(format!(
                "the Stickies text is not intact:\n  typed {want:?}\n  found {t:?}"
            )),
            Err(e) => failures.push(format!("reading the Stickies note: {e}")),
        }

        cleanup.run();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
