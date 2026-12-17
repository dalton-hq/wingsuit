# What Wingsuit should learn from Freefall and OpenDive

I inspected both public source trees on December 16, 2026. The Freefall repository calls the app Glide in its Swift sources. These links pin the revisions inspected. This is a code review. No competitor latency or task-success results were measured.

## A person should be able to see the work and interrupt it

[Glide's command panel](https://github.com/kendrekaran/freefall/blob/c319bca9f0fe7b14d89af9bd7f91d489c60311cf/Sources/Glide/UI/CommandPanelView.swift#L252-L316) keeps a short description, elapsed time and Stop in the same area. Its [panel model](https://github.com/kendrekaran/freefall/blob/c319bca9f0fe7b14d89af9bd7f91d489c60311cf/Sources/Glide/UI/CommandPanelModel.swift#L241-L306) distinguishes steering, errors and recovery. [OpenDive positions the input panel](https://github.com/zicojiao/opendive/blob/30ea89989b41eae3e79d24875b8fce691f993495/Sources/OpenDive/Overlays.swift#L104-L135) using the pointer and the visible bounds of its screen.

Wingsuit keeps a stable Stop all control and a separate stop per agent. The same colored initial identifies a worker in the pill and the panel. The app name and arrow form one clickable target to reveal that worker's window. The expanded panel uses the same warning state as the pill and folds repeated summaries. Elapsed time follows overlapping work, updates once a second while visible and disappears on disconnect. Replies and new tasks have different input hints. Typing a new request never implies that a running action has already stopped.

Check the [panel](../../shell/Sources/UI/PanelView.swift), [clock](../../shell/Sources/UI/UIState.swift), [result timing](../../shell/Sources/UI/PillState.swift) and [presenter](../../shell/Sources/App/AppController.swift).

## Wait for evidence when a page is changing

[Glide's settle tracker](https://github.com/kendrekaran/freefall/blob/c319bca9f0fe7b14d89af9bd7f91d489c60311cf/Sources/GlideCore/SettleTracker.swift#L1-L35) revisits an unchanged screen at increasing intervals. When it sees a late change it looks for stability. [OpenDive's observation loop](https://github.com/zicojiao/opendive/blob/30ea89989b41eae3e79d24875b8fce691f993495/Sources/DiveKit/Agent/Agent.swift#L665-L685) uses [local frame differences](https://github.com/zicojiao/opendive/blob/30ea89989b41eae3e79d24875b8fce691f993495/Sources/DiveKit/Screen/FrameDiff.swift#L1-L21). Ads, animations and the assistant's own pointer can all move during a stalled action.

Wingsuit's [post-submit wait](../../crates/pilot/src/drive/interactive/settle.rs) reads the same leased document and relevant local evidence. Stable changes can shorten the 1.8 second wait. Partial or missing feedback retains the cap. A timing signal only tells the pilot when to inspect the result. It cannot authorize new input or prove that the user’s goal was met.

## A stale decision cannot control a new view

[OpenDive's session tickets](https://github.com/zicojiao/opendive/blob/30ea89989b41eae3e79d24875b8fce691f993495/Sources/DiveKit/Agent/LiveSessionState.swift#L6-L48) bind a decision to the current observation. [Glide's controller](https://github.com/kendrekaran/freefall/blob/c319bca9f0fe7b14d89af9bd7f91d489c60311cf/Sources/GlideCore/AgentController.swift#L508-L553) uses action and observation fingerprints to detect repeated attempts without progress.

Wingsuit checks [the affected window's observation](../../crates/pilot/src/drive/interactive/observation.rs) during planning, recovery and completion. A scroll invalidates the old view, so the worker reads again. A deliberate takeover still pauses its worker. Other windows keep running. A brief interruption that ends before the model replies also invalidates the proposal. Once input may have landed, the new observation must account for it before another attempt.

## Success should be independently observable

[Glide verifies certain final actions](https://github.com/kendrekaran/freefall/blob/c319bca9f0fe7b14d89af9bd7f91d489c60311cf/Sources/GlideCore/DoneCheck.swift). [OpenDive refreshes evidence before accepting a result](https://github.com/zicojiao/opendive/blob/30ea89989b41eae3e79d24875b8fce691f993495/Sources/DiveKit/Agent/Agent.swift#L623-L638).

For Wingsuit, opening a requested window means verifying its identity and visibility. Starting a stopwatch requires evidence of progression. A requested series of wins requires a distinct result for each round. An edited file must satisfy the requested content and destination checks. In live QA the checker inspects the actual outcome separately, including source preservation where specified. A self-report alone earns no credit.

The risks still worth measuring are time to the first visible action, interruption latency, incorrect success reports, accidental focus changes, and how often a user has to intervene. Any product comparison should hold prompts, starting state, permissions, hardware, and outcome checks constant.

## Recovering when a page changes

A successful browser click can leave the same document in place. A new ad might cover it, or Safari might open another tab with the same title. Wingsuit now checks three things separately.

1. **Which document is active?** The native [Safari location check](../../crates/hands/src/ax/location.rs) follows a single short path from the focused window to its document root. It reads only the root address. The page still has to pass [the toolbar and document checks](../../crates/pilot/src/web.rs). A split view, an edited address, conflicting addresses or a changed window can veto the action.
2. **Can the next action reach the right control?** The [interaction loop](../../crates/pilot/src/drive/interactive.rs) can attempt one small scroll when a labeled, docked frame covers part of an on-screen keypad. Wingsuit re-reads the controls, discards stale identifiers and checks the local commit button. Repeated attempts to submit through an inaccessible keypad have a fixed limit. A restored session stays protected. A separately offered section can be opened only after checking the user's request and a fresh, same-site navigation link.
3. **What earned the result?** A manual scroll, automatically uncovering a control, or dismissing a cover cannot by itself establish completion. The [recovery tests](../../crates/pilot/tests/web/recovery.rs) include both failure directions. An old result must not count, and a valid result must survive a layout change. Persistent steps in the [activity panel](../../crates/pilot/src/status.rs) record the operation separately from its eventual outcome and omit arbitrary planner text.

The replay and fake-driver tests protect these rules. A live public site adds rendering time, provider availability and overlays. Measure those runs separately from isolated document workflows.
