//! One browser observation and its read-only decisions share a lease and
//! viewport. Even a pause that ends before a reply arrives invalidates it.
use super::*;
use wingsuit_proto::screen::WindowRef;

/// Only fixed categories go into the trace. Neither driver errors nor
/// page values, titles or window identifiers are safe diagnostic strings.
pub(super) struct Probe<'a> {
    pub ctx: &'a AgentCtx,
    pub transition: Transition,
    pub phase: &'static str,
}

impl Probe<'_> {
    pub(super) fn reject(&self, reason: &'static str, message: &'static str) -> StepOutcome {
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            None,
            Some(&self.ctx.name),
            json!({"rule":"web.observe", "transition":format!("{:?}",self.transition),
                "phase":self.phase, "reason":reason}),
        );
        failed(message)
    }

    pub(super) fn driver_error(&self, error: wingsuit_hands::DriverError) -> StepOutcome {
        use wingsuit_hands::DriverError::*;
        self.reject(
            match error {
                NotFound(_) => "not_found",
                StaleElement(_) => "stale_element",
                BackgroundUnsupported(_) => "background_unsupported",
                Permission(_) => "permission",
                Io(_) => "io",
                Protocol(_) => "protocol",
                UnsupportedVersion { .. } => "unsupported_version",
                Timeout => "driver_timeout",
                Unavailable(_) => "unavailable",
            },
            CHANGED,
        )
    }
}

fn lease_error(ctx: &AgentCtx) -> StepOutcome {
    Probe {
        ctx,
        transition: Transition::Same,
        phase: "lease",
    }
    .reject("lease_changed", CHANGED)
}

/// Count the actual control IDs still offered after exclusions and overlay
/// handling. Location notes, visual hints and navigation advice have no ID.
#[derive(Default)]
pub(super) struct Available {
    pub total: usize,
    pub links: usize,
    pub truncated: bool,
}

impl Available {
    pub(super) fn count(screen: &Screen) -> Self {
        let mut count = Self::default();
        for line in screen.controls.lines() {
            if line == TRUNCATED {
                count.truncated = true;
            }
            if let Some((id, description)) = line.split_once(' ')
                && id.parse::<usize>().is_ok_and(|n| n > 0)
            {
                count.total += 1;
                count.links += usize::from(description.starts_with("Link "));
            }
        }
        count
    }

    pub(super) fn sparse(&self) -> bool {
        self.total <= 5 || self.total == self.links || self.truncated
    }
}

pub(super) struct Observation<'a> {
    ctx: &'a AgentCtx,
    win: WindowRef,
    generation: u64,
    viewport: u64,
    gate: tokio::sync::watch::Receiver<bool>,
}

impl<'a> Observation<'a> {
    pub(super) fn new(ctx: &'a AgentCtx, win: WindowRef) -> Result<Self, StepOutcome> {
        let gate = ctx.gate.watch();
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        if leases.holder(win).as_deref() != Some(&ctx.name) {
            drop(leases);
            return Err(lease_error(ctx));
        }
        Ok(Self {
            ctx,
            win,
            generation: leases.generation(win).ok_or_else(|| lease_error(ctx))?,
            viewport: leases.viewport(win),
            gate,
        })
    }

    fn viewport(&self) -> Result<u64, StepOutcome> {
        if self.ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        let leases = self.ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        // Reacquiring even the same window in the same slot ends this task.
        if leases.generation(self.win) != Some(self.generation) {
            drop(leases);
            return Err(lease_error(self.ctx));
        }
        Ok(leases.viewport(self.win))
    }

    /// Only a fresh page read can start a new observation. A takeover
    /// also revokes any pending preview and permission to follow a link.
    pub(super) async fn begin(&mut self) -> Result<bool, StepOutcome> {
        interruptible(self.ctx, self.ctx.gate.wait()).await?;
        let next = self.ctx.gate.watch();
        let interrupted = self.gate.has_changed().unwrap_or(true);
        self.gate = next;
        self.viewport = self.viewport()?;
        Ok(interrupted)
    }

    pub(super) fn current(&self) -> Result<bool, StepOutcome> {
        Ok(self.viewport()? == self.viewport
            && !*self.gate.borrow()
            && !self.gate.has_changed().unwrap_or(true))
    }

    /// Navigation can initially expose an empty activity and restore an
    /// earlier session during planning. Re-read only the bound document
    /// before the first input. This sample can veto, never authorize.
    pub(super) async fn first_input_changed(&self, screen: &Screen) -> Result<bool, StepOutcome> {
        let result = self
            .read_only(tokio::time::timeout(
                Duration::from_millis(1700),
                self.ctx.driver.page_snapshot(&self.ctx.session, self.win),
            ))
            .await?;
        let Some(Ok(Ok(fresh))) = result else {
            return Ok(true);
        };
        Ok(!same_document(&fresh, &screen.snap.info, &screen.page)
            || control_state(&fresh) != control_state(&screen.snap))
    }

    /// A site can load controls after the first observation. A changed control
    /// list or active workspace deserves one new decision. A timer tick,
    /// redraw or new AX token does not. This sample never authorizes input.
    pub(super) async fn refresh(&self, screen: &Screen) -> Result<Option<bool>, StepOutcome> {
        interruptible(self.ctx, sleep(Duration::from_millis(250))).await?;
        let mut win = screen.snap.info.clone();
        let Some(read) = self
            .read_only(Screen::read(self.ctx, &mut win, &screen.page))
            .await?
        else {
            return Ok(None);
        };
        let fresh = read?;
        if fresh.page != screen.page {
            return Err(failed(CHANGED));
        }
        let secrets = self.ctx.typed_secrets();
        fn identity(el: &Element) -> (&str, &str, &str, bool, bool) {
            (
                &el.role,
                &el.path,
                &el.label,
                el.focused,
                commit::is_text_role(&el.role)
                    && el.value.as_deref().is_some_and(|v| !v.is_empty()),
            )
        }
        let changed = fresh.close.is_some()
            || link::active_context(&fresh.snap) != link::active_context(&screen.snap)
            || controls(&fresh.snap, &secrets)
                .into_iter()
                .map(identity)
                .ne(controls(&screen.snap, &secrets).into_iter().map(identity));
        Ok(Some(changed))
    }

    /// Only wrap read-only work. A dispatched input owns its receipt and
    /// must run to completion even when a scroll invalidates the old view.
    pub(super) async fn read_only<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<Option<T>, StepOutcome> {
        if !self.current()? {
            return Ok(None);
        }
        let mut gate = self.gate.clone();
        let reply = tokio::select! {
            biased;
            () = self.ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
            _ = gate.changed() => None,
            result = work => Some(result),
        };
        // The reply itself may race a pause/resume or a viewport change.
        if self.current()? { Ok(reply) } else { Ok(None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::{DriverCall, FakeDriver};
    use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmResponse, fake::FakeLlm};
    use wingsuit_trace::{MemorySink, Tracer};

    const WIN: WindowRef = WindowRef {
        pid: 12,
        window_id: 20,
    };
    const URL: &str = "https://example.org/exercise";
    const CLICK: &str = r#"{"action":"click","target":1,"note":"Answer","value":""}"#;
    const SCOPE: &str = r#"{"suitable":true,"evidence":"W1","reason":"The exercise is active."}"#;
    const FINISH: &str =
        r#"{"action":"finish","target":0,"note":"Done","value":"Exercise completed","proof":"R1"}"#;
    const COMPLETE: &str = r#"{"status":"complete","reason":"The exercise is complete."}"#;
    const ASK: &str = r#"{"action":"ask","target":0,"note":"","value":"Which exercise?"}"#;

    fn snapshot() -> WindowSnapshot {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let info = WindowInfo {
            win: WIN,
            app_name: "Safari".into(),
            bundle_id: "com.apple.Safari".into(),
            title: "Exercise".into(),
            frame: rect(0., 0., 800., 600.),
            on_screen: true,
            focused: true,
        };
        let elements = [
            ("AXWebArea", "Exercise", rect(0., 60., 800., 540.)),
            (
                "AXTextField",
                "smart search field",
                rect(100., 20., 280., 24.),
            ),
            (
                "AXStaticText",
                "Exercise started",
                rect(40., 115., 180., 24.),
            ),
            ("AXButton", "A", rect(40., 180., 64., 30.)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (role, label, frame))| Element {
            idx: i as u32,
            role: role.into(),
            label: label.into(),
            frame,
            path: match i {
                0 => "AXWindow/AXWebArea".into(),
                1 => "AXWindow/AXToolbar/AXTextField".into(),
                _ => format!("AXWindow/AXWebArea/{role}"),
            },
            token: format!("m:{i}"),
            value: (i < 2).then(|| URL.into()),
            enabled: true,
            focused: false,
            secure: false,
        })
        .collect();
        WindowSnapshot {
            info,
            elements,
            t_ns: 0,
        }
    }

    // Fire inside complete(), after the request was issued but before its
    // answer is visible. The final screen and pause value are identical.
    struct Model {
        replies: FakeLlm,
        turn: usize,
        interrupt: Box<dyn Fn() + Send + Sync>,
    }

    #[async_trait]
    impl LlmClient for Model {
        async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
            let reply = self.replies.complete(model, req).await?;
            if self.replies.requests().len() == self.turn {
                (self.interrupt)();
            }
            Ok(reply)
        }
        async fn stream(
            &self,
            _: &str,
            _: &LlmRequest,
            _: tokio::sync::mpsc::Sender<LlmEvent>,
        ) -> Result<LlmResponse, LlmError> {
            unreachable!()
        }
        fn provider(&self) -> &'static str {
            "fake"
        }
    }

    enum Event {
        Pause,
        Scroll,
        Reacquire,
        OtherAgent,
        Cancel,
    }

    fn agent(name: &str, driver: Arc<FakeDriver>) -> AgentCtx {
        let tracer = Tracer::new("observation", Arc::new(MemorySink::new()));
        let fake = Arc::new(FakeDecider::new(|_| panic!("no independent decisions")));
        let (mut ctx, _) = AgentCtx::new(
            name,
            driver,
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            Arc::new(crate::ui::NullUi),
            tracer,
            Arc::new(Default::default()),
        );
        Arc::make_mut(&mut ctx.cfg).cursor_speed_ms = 0;
        ctx
    }

    async fn run(
        event: Event,
        turn: usize,
        replies: &[&str],
        clicks: usize,
    ) -> Result<Result<String, Unavailable>, StepOutcome> {
        let driver = Arc::new(FakeDriver::default());
        driver.add_window(snapshot());
        driver.on_click("m:3", |s| {
            s.elements[2].label = "Exercise completed".into();
            s.elements[3].label = "Again".into();
        });
        let mut ctx = agent("A", driver.clone());
        let leases = ctx.leases.clone();
        leases.lock().unwrap().acquire(&ctx.name, WIN).unwrap();
        let gate = ctx.gate.clone();
        let cancel = ctx.cancel.clone();
        let mut other = agent("B", driver.clone());
        other.leases = leases.clone();
        let second = WindowRef {
            window_id: 21,
            ..WIN
        };
        other
            .leases
            .lock()
            .unwrap()
            .acquire(&other.name, second)
            .unwrap();
        let model = Arc::new(Model {
            replies: FakeLlm::new(
                replies
                    .iter()
                    .map(|s| {
                        Ok(LlmResponse {
                            text: (*s).into(),
                            stop: StopReason::EndTurn,
                            input_tokens: 1,
                            output_tokens: 1,
                        })
                    })
                    .collect(),
            ),
            turn,
            interrupt: Box::new(move || match event {
                Event::Pause => {
                    gate.pause();
                    gate.resume();
                }
                Event::Scroll => leases.lock().unwrap().scrolled(WIN),
                Event::Reacquire => {
                    let mut leases = leases.lock().unwrap();
                    leases.release("A", WIN);
                    leases.acquire("A", WIN).unwrap();
                }
                Event::OtherAgent => {
                    other.gate.pause();
                    other.leases.lock().unwrap().scrolled(second);
                    other.gate.resume();
                }
                Event::Cancel => cancel.cancel(),
            }),
        });
        ctx.llm = Some(Arc::new(LlmRouter::new(
            Default::default(),
            None,
            model.clone(),
            false,
        )));
        let goal = Goal {
            utterance: 11,
            text: "Finish the current exercise".into(),
        };
        let mut page = WebRequest {
            url: URL.into(),
            browser: None,
        };
        let plan = destination::Plan {
            choose_method: false,
            pages: vec![page.clone()],
            intent: destination::Intent::Act,
            count: 1,
            success: "Completed".into(),
        };
        let mut session = Session {
            ctx: &ctx,
            win: snapshot().info,
            goal: &goal,
            host: &crate::drive::NoHost,
            plan: &plan,
            completed: 0,
            actions: 0,
            taken: false,
        };
        let result = session.round(&mut page, &mut None).await;
        let requests = model.replies.requests();
        let calls = driver.calls();
        assert_eq!(
            calls
                .iter()
                .filter(|c| matches!(c, DriverCall::Click { .. }))
                .count(),
            clicks,
            "{result:?}"
        );
        assert_eq!(requests.len(), replies.len(), "{result:?}");
        if turn == 4 && replies.len() > 4 {
            assert!(format!("{:?}", requests[4].1.messages).contains("read-only recheck"));
        }
        result
    }

    #[tokio::test(start_paused = true)]
    async fn stale_planner_click_is_dropped_before_scope() {
        for event in [Event::Pause, Event::Scroll] {
            assert!(matches!(
                run(event, 1, &[CLICK, ASK], 0).await,
                Err(StepOutcome::Question(_))
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_brief_pause_during_scope_requires_fresh_approval_of_the_same_action() {
        let result = run(
            Event::Pause,
            2,
            &[CLICK, SCOPE, CLICK, SCOPE, FINISH, COMPLETE],
            1,
        )
        .await;
        assert!(matches!(result, Ok(Ok(_))), "{result:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn stale_review_is_rechecked_without_replaying_a_committed_input() {
        for event in [Event::Pause, Event::Scroll] {
            let result = run(
                event,
                4,
                &[CLICK, SCOPE, FINISH, COMPLETE, FINISH, COMPLETE],
                1,
            )
            .await;
            assert!(matches!(result, Ok(Ok(_))), "{result:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn another_agents_pause_and_scroll_leave_this_review_current() {
        let result = run(Event::OtherAgent, 4, &[CLICK, SCOPE, FINISH, COMPLETE], 1).await;
        assert!(matches!(result, Ok(Ok(_))), "{result:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_lease_or_cancellation_ends_the_old_round() {
        assert!(
            matches!(run(Event::Reacquire,2,&[CLICK,SCOPE],0).await,Err(StepOutcome::Failed(message)) if message==CHANGED)
        );
        assert!(matches!(
            run(Event::Cancel, 2, &[CLICK, SCOPE], 0).await,
            Err(StepOutcome::Cancelled)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn capped_list_counts_only_offered_ids_after_excluding_the_current_location() {
        let driver = Arc::new(FakeDriver::default());
        let ctx = agent("A", driver.clone());
        ctx.leases.lock().unwrap().acquire(&ctx.name, WIN).unwrap();
        let mut snap = snapshot();
        let mut link = snap.elements.pop().unwrap();
        link.role = "AXLink".into();
        link.path = "AXWindow/AXWebArea/AXLink".into();
        for i in 0..=MAX_CONTROLS {
            link.idx = i as u32 + 10;
            link.label = format!("Section {i}");
            link.token = format!("link-{i}");
            link.value = (i == 0).then(|| "current".into());
            link.frame.x = 10. + 78. * (i % 10) as f64;
            link.frame.y = 160. + 38. * (i / 10) as f64;
            snap.elements.push(link.clone());
        }
        driver.add_window(snap);
        let page = WebRequest {
            url: URL.into(),
            browser: None,
        };
        let screen = Screen::read(&ctx, &mut snapshot().info, &page)
            .await
            .unwrap();
        let offered = Available::count(&screen);
        assert!(offered.truncated && offered.sparse());
        assert_eq!(offered.total, MAX_CONTROLS - 1);
        assert_eq!(offered.links, offered.total);
        assert!(!screen.controls.contains(&format!("Section {MAX_CONTROLS}")));
    }

    #[tokio::test(start_paused = true)]
    async fn rejection_traces_contain_categories_only_even_when_the_driver_echoes_a_url() {
        let sensitive = "https://example.org/never-record-this?private=1";
        for (phase, reason) in [
            ("snapshot", "protocol"),
            ("snapshot", "timeout"),
            ("address", "toolbar_disagrees"),
            ("address", "toolbar_editing"),
            ("address", "destination_changed"),
            ("address", "title_and_address_changed"),
        ] {
            let driver = Arc::new(FakeDriver::default());
            let mut ctx = agent("A", driver.clone());
            let sink = Arc::new(MemorySink::new());
            ctx.tracer = Tracer::new("diagnostics", sink.clone());
            ctx.leases.lock().unwrap().acquire(&ctx.name, WIN).unwrap();
            let mut snap = snapshot();
            let mut win = snap.info.clone();
            snap.elements[2].label = sensitive.into();
            match reason {
                "protocol" => driver.fail_on(
                    "snapshot",
                    wingsuit_hands::DriverError::Protocol(sensitive.into()),
                ),
                "timeout" => driver.set_latency_for("snapshot", Duration::from_secs(60)),
                "toolbar_disagrees" => snap.elements[1].value = Some(sensitive.into()),
                "toolbar_editing" => snap.elements[1].focused = true,
                _ => {
                    for el in &mut snap.elements[..2] {
                        el.value = Some(sensitive.into());
                    }
                    if reason == "title_and_address_changed" {
                        snap.info.title = sensitive.into();
                    }
                }
            }
            driver.add_window(snap);
            let page = WebRequest {
                url: URL.into(),
                browser: None,
            };
            let result = Screen::read(&ctx, &mut win, &page).await;
            assert!(matches!(result,Err(StepOutcome::Failed(message)) if message==CHANGED));
            let spans = sink.spans();
            assert_eq!(spans.len(), 1);
            assert_eq!(
                spans[0].attrs,
                json!({"rule":"web.observe","transition":"Same","phase":phase,"reason":reason})
            );
            assert!(!format!("{spans:?}").contains("never-record-this"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn settling_backs_off_until_two_fresh_results_match_and_never_presses() {
        for case in [
            "ready",
            "late",
            "moving",
            "unchanged",
            "pause",
            "scroll",
            "timeout",
            "cancel",
        ] {
            let driver = Arc::new(FakeDriver::default());
            let ctx = agent("A", driver.clone());
            ctx.leases.lock().unwrap().acquire(&ctx.name, WIN).unwrap();
            let ticket = Observation::new(&ctx, WIN).unwrap();
            let before = snapshot();
            let page = WebRequest {
                url: URL.into(),
                browser: None,
            };
            let mut done = before.clone();
            done.elements[2].label = "Exercise completed".into();
            if matches!(case, "timeout" | "cancel") {
                driver.set_latency_for("snapshot", Duration::from_secs(60));
            }
            driver.add_window(if matches!(case, "late" | "unchanged") {
                before.clone()
            } else {
                done.clone()
            });
            let change = async {
                sleep(Duration::from_millis(if case == "late" {
                    500
                } else {
                    220
                }))
                .await;
                match case {
                    "late" => driver.add_window(done),
                    "moving" => driver.add_window(before.clone()),
                    "pause" => {
                        ctx.gate.pause();
                        ctx.gate.resume();
                    }
                    "scroll" => ctx.leases.lock().unwrap().scrolled(WIN),
                    "cancel" => ctx.cancel.cancel(),
                    _ => {}
                }
            };
            let start = Instant::now();
            let state = correction::State::default();
            let (result, ()) = tokio::join!(
                settle::wait(&ctx, &ticket, &before, &page, "AB", &state),
                change
            );
            let calls = driver.calls();
            assert!(
                calls.iter().all(|call| matches!(
                    call,
                    DriverCall::Snapshot { win: WIN, .. } | DriverCall::CapturePng { win: WIN, .. }
                )),
                "{case}: {calls:?}"
            );
            let reads = calls
                .iter()
                .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
                .count();
            let elapsed = start.elapsed().as_millis();
            if case == "cancel" {
                assert!(matches!(result, Err(StepOutcome::Cancelled)) && elapsed < 300);
                continue;
            }
            result.unwrap();
            match case {
                "ready" => assert!(
                    reads == 2 && (300..550).contains(&elapsed),
                    "{case}: {reads} reads in {elapsed} ms"
                ),
                "late" => assert!(
                    reads == 4 && (900..1200).contains(&elapsed),
                    "{case}: {reads} reads in {elapsed} ms"
                ),
                _ => {
                    assert!((1800..1810).contains(&elapsed), "{case}: {elapsed} ms");
                    if matches!(case, "pause" | "scroll" | "timeout") {
                        assert_eq!(reads, 1, "{case}");
                    }
                }
            }
        }
    }
}
