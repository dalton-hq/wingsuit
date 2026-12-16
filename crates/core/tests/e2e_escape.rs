//! M3, live: Esc Esc stops everything in under 100 ms.
//!
//! A long task runs through the running Wingsuit.app in a TextEdit document of the test's own.
//! Once it is acting, `key-poster esc-esc --gap-ms 120` posts two real Esc key-downs (into
//! Stickies, which the test put in front on purpose, so the keys land nowhere that matters).
//! The app's event tap hears them and the core stops every agent. From `traces.db`:
//! `stop_all.done − stop_all.requested < 100 ms`.
//!
//! `#[ignore]`: it drives the real desktop and needs Wingsuit.app's Input Monitoring. Run it
//! with `make e2e`.

mod e2e_support;

mod e2e_escape {
    use std::time::Duration;

    use wingsuit_core::e2e;
    use wingsuit_proto::clock::now_ns;
    use wingsuit_proto::messages::TaskOverrides;
    use wingsuit_trace::names;

    use super::e2e_support::{self as live, Cleanup, STICKIES, Sticky, TextDoc};

    /// Many steps, so the task is still acting when Esc Esc lands.
    const LONG_TASK: &str = "in TextEdit, type one, then type two, then type three, then type four, \
                             then type five, then type six, then type seven, then type eight";
    /// The M3 target.
    const STOP_LIMIT_NS: u64 = 100_000_000;
    /// The gap between the two Esc key-downs (the app takes two within 400 ms).
    const GAP_MS: u64 = 120;

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "drives TextEdit and Stickies and posts Esc Esc on the live desktop: run with make e2e"]
    async fn esc_esc_under_100ms() {
        live::require_app().await;
        live::tool("frontmost-sampler");
        live::tool("key-poster");
        let stamp = now_ns();
        let mut cleanup = Cleanup::new();

        let doc = TextDoc::create(&format!("e2e-escape-{stamp}.txt")).expect("TextEdit setup");
        let d = doc.clone();
        cleanup.push("close the TextEdit document", move || d.close());
        let sticky =
            Sticky::open_front(&format!("wingsuit e2e esc {stamp}: ")).expect("Stickies setup");
        let st = sticky.clone();
        cleanup.push("close the Stickies note", move || st.close());

        // Start the long task and wait until it is acting.
        let relay = live::relay().await;
        let t0 = now_ns();
        let ticket = relay
            .submit(LONG_TASK, TaskOverrides::default())
            .await
            .expect("submitting the task");
        let acting = live::wait_spans(t0, Duration::from_secs(90), |spans| {
            spans.iter().any(|s| s.name == names::DRIVER_ACTION)
        })
        .await;
        let mut failures = Vec::new();
        if !acting.iter().any(|s| s.name == names::DRIVER_ACTION) {
            failures.push(
                "the long task never acted within 90 s, so there was nothing to stop".to_string(),
            );
        }

        // Esc Esc, as the user would press it.
        let t_esc = now_ns();
        let keys = live::esc_esc(GAP_MS, STICKIES);
        let stops = live::wait_spans(t_esc, Duration::from_secs(10), |spans| {
            e2e::stop_latency_ns(spans).is_some()
        })
        .await;
        let report = relay.wait_task(&ticket, Duration::from_secs(10)).await;
        drop(relay);

        match &keys {
            Ok(downs) => eprintln!("Esc key-downs at {downs:?}"),
            Err(e) => failures.push(format!("posting Esc Esc: {e}")),
        }
        match e2e::stop_latency_ns(&stops) {
            Some(ns) => {
                eprintln!(
                    "stop_all.done − stop_all.requested = {:.1} ms",
                    ns as f64 / 1e6
                );
                if ns >= STOP_LIMIT_NS {
                    failures.push(format!(
                        "Esc Esc took {:.1} ms to stop everything (target < 100 ms)",
                        ns as f64 / 1e6
                    ));
                }
            }
            None => failures.push(
                "no stop_all.requested/stop_all.done pair in traces.db after Esc Esc: did the app \
                 hear it? (Wingsuit.app needs Input Monitoring)"
                    .into(),
            ),
        }
        if !report.finished {
            failures.push("the task was still running 10 s after Esc Esc".into());
        }

        cleanup.run();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
