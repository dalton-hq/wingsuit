import Foundation

// Task 43: the first-run setup window's state. Pure: no permission is checked or asked for here.

private let none = PermissionSnapshot(mic: .notDetermined, accessibility: false, inputMonitoring: false,
                                      screenRecording: false)
private let all = PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true,
                                     screenRecording: true)

private func check(_ id: String, ok: Bool, required: Bool = true, fix: String? = nil) -> DoctorCheckMsg {
    DoctorCheckMsg(id: id, name: id, ok: ok, required: required, detail: "", fix: fix)
}

private let cuaGood = [check("cua_driver", ok: true), check("cua_permissions", ok: true)]
private let signedOut = check("anthropic", ok: true, required: false, fix: "Optional: run ant auth login.")
private let signedIn = check("anthropic", ok: true, required: false)

private func row(_ s: SetupState, _ item: SetupItem) -> SetupRow {
    rows(s).first { $0.item == item }!
}

/// A state with every required row green, with or without completion recorded.
private func allGreen() -> SetupState {
    var s = SetupState()
    _ = reduce(&s, .polled(all, nowNs: 1))
    _ = reduce(&s, .doctor(cuaGood + [signedOut], nowNs: 1))
    return s
}

private func isRequestOrPane(_ e: SetupEffect) -> Bool {
    switch e {
    case .requestMicrophone, .requestAccessibility, .requestInputMonitoring, .requestScreenRecording, .openPane:
        return true
    default:
        return false
    }
}

/// The `open "x-apple.systempreferences:…"` lines in docs/onboarding.md step 5.
private func onboardingPaneURLs() throws -> [String] {
    let doc = try String(contentsOf: repoRoot.appendingPathComponent("docs/onboarding.md"), encoding: .utf8)
    return doc.split(separator: "\n").compactMap { line -> String? in
        guard line.hasPrefix("open \"x-apple.systempreferences:") else { return nil }
        return String(line.dropFirst("open \"".count).dropLast())
    }
}

/// UserDefaults in memory: the tests never write a preferences file.
private final class MemoryDefaults: BoolDefaults {
    var values: [String: Bool] = [:]
    func bool(forKey key: String) -> Bool { values[key] ?? false }
    func set(_ value: Bool, forKey key: String) { values[key] = value }
}

func setupTests() {
    test("Dock launches open the panel once and leave an existing window alone") {
        var launch = AppOpen()
        expectEqual(launch.action(.activate(hasWindow: false), setupOpen: false, panelOpen: false), .openPanel)
        expectEqual(launch.action(.activate(hasWindow: false), setupOpen: false, panelOpen: false), nil)

        var setup = AppOpen()
        expectEqual(setup.action(.activate(hasWindow: true), setupOpen: true, panelOpen: false), nil)
        expectEqual(setup.action(.activate(hasWindow: false), setupOpen: false, panelOpen: false), nil)
    }

    test("Dock clicks show the panel, preserve a draft on repeat clicks and respect Setup") {
        var open = AppOpen()
        let click = AppOpen.Event.reopen(active: true)
        expectEqual(open.action(click, setupOpen: false, panelOpen: false), .openPanel)
        expectEqual(open.action(.activate(hasWindow: false), setupOpen: false, panelOpen: true), nil)
        expectEqual(open.action(click, setupOpen: false, panelOpen: true), .focusPanel)
        expectEqual(open.action(click, setupOpen: true, panelOpen: true), .focusSetup)
        expectEqual(open.action(click, setupOpen: true, panelOpen: false), .focusSetup)
    }

    test("a background reopen waits for activation while Show Wingsuit works immediately") {
        var open = AppOpen()
        expectEqual(open.action(.menu, setupOpen: false, panelOpen: false), .openPanel)
        expectEqual(open.action(.reopen(active: false), setupOpen: false, panelOpen: false), nil)
        expectEqual(open.action(.activate(hasWindow: false), setupOpen: false, panelOpen: false), .openPanel)
    }

    test("a Dock click has the same destination on either side of activation") {
        for (setup, panel, expected) in [(false, false, AppOpen.Action.openPanel),
                                         (false, true, .focusPanel), (true, false, .focusSetup)] {
            var before = AppOpen()
            expectEqual(before.action(.reopen(active: false), setupOpen: setup, panelOpen: panel), nil)
            expectEqual(before.action(.activate(hasWindow: true), setupOpen: setup, panelOpen: panel), expected)

            var after = AppOpen()
            expectEqual(after.action(.activate(hasWindow: true), setupOpen: setup, panelOpen: panel), nil)
            expectEqual(after.action(.reopen(active: true), setupOpen: setup, panelOpen: panel), expected)
        }
    }

    test("opening a disk image never starts a second copy or silently replaces an installation") {
        expectEqual(InstallPrompt.action(existing: false, running: false), .install)
        expectEqual(InstallPrompt.action(existing: true, running: false), .open)
        expectEqual(InstallPrompt.action(existing: true, running: true), .alreadyRunning)
        expectEqual(InstallPrompt.action(existing: false, running: true), .alreadyRunning)
    }

    test("first run keeps setup available until the local model is ready") {
        var s = SetupState()
        _ = reduce(&s, .modelReady(false))
        _ = reduce(&s, .polled(all, nowNs: 1))
        expectEqual(reduce(&s, .doctor(cuaGood, nowNs: 2)), [])
        expect(!s.completed, "a download can outlive the permission prompts")
        expectEqual(SetupCopy.footer(s), nil)
        expectEqual(reduce(&s, .modelReady(true)), [.persistCompleted])
        expectEqual(reduce(&s, .modelReady(true)), [])
        expect(s.completed, "the last step finishes setup")
    }

    test("the checklist shows only the four grants unless there is something to fix or decide") {
        var s = SetupState()
        let grants: [SetupItem] = [.microphone, .accessibility, .inputMonitoring, .screenRecording]
        expectEqual(SetupChecklist(s).permissions.map(\.item), grants)
        expectEqual(SetupChecklist(s).granted, 0)
        expectEqual(SetupChecklist(s).extras.map(\.item), [])
        _ = reduce(&s, .doctor([check("cua_driver", ok: true), check("cua_permissions", ok: false), signedOut], nowNs: 1))
        expectEqual(SetupChecklist(s).extras.map(\.item), [], "no duplicate error while granting access")
        _ = reduce(&s, .polled(all, nowNs: 2))
        expectEqual(SetupChecklist(s).granted, 4)
        expectEqual(SetupChecklist(s).extras.map(\.item), [.cuaDriver])
        _ = reduce(&s, .doctor(cuaGood + [signedOut], nowNs: 3))
        expectEqual(SetupChecklist(s).extras.map(\.item), [])
        _ = reduce(&s, .doctor(cuaGood + [signedIn], nowNs: 4))
        expectEqual(SetupChecklist(s).extras.map(\.item), [.cloud])
        _ = reduce(&s, .link(up: false, nowNs: 5))
        expectEqual(SetupChecklist(s).extras.map(\.item), [.cuaDriver, .cloud])
    }

    test("a pending relaunch no longer competes with permissions that still need a click") {
        var s = SetupState()
        _ = reduce(&s, .polled(none, nowNs: 1))
        _ = reduce(&s, .polled(PermissionSnapshot(mic: .authorized, accessibility: true,
                                                  inputMonitoring: false, screenRecording: false), nowNs: 2))
        expect(!SetupChecklist(s).showRelaunch, "finish the other grants first")
        _ = reduce(&s, .grantTapped(.inputMonitoring))
        expectEqual(SetupChecklist(s).next, .screenRecording)
        _ = reduce(&s, .grantTapped(.screenRecording))
        expect(SetupChecklist(s).showRelaunch, "batch the permissions into one relaunch")
    }

    test("rows are in onboarding order and never include speech recognition") {
        let r = rows(SetupState())
        expectEqual(r.map(\.item), [.microphone, .accessibility, .inputMonitoring, .screenRecording, .cuaDriver, .cloud])
        expectEqual(r.map(\.title), ["Microphone", "Accessibility", "Input Monitoring",
                                     "Screen & System Audio Recording", "Background control", "Cloud models (optional)"])
        expectEqual(SetupItem.allCases, r.map(\.item))
        for row in r {
            expect(!row.title.localizedCaseInsensitiveContains("speech"), "speech row: \(row.title)")
            expect(!row.why.localizedCaseInsensitiveContains("speech recognition"), "speech why: \(row.why)")
        }
        // The why lines are the onboarding doc's, word for word.
        let doc = try String(contentsOf: repoRoot.appendingPathComponent("docs/onboarding.md"), encoding: .utf8)
        for row in r.prefix(4) {
            expect(doc.contains("| **\(row.title)** | \(row.why) |"), "why for \(row.title) is not the doc's: \(row.why)")
        }
        expectEqual(SetupItem.allCases.filter(\.required), [.microphone, .accessibility, .inputMonitoring,
                                                            .screenRecording, .cuaDriver])
    }

    // Check the switch from a first prompt to manual permission changes.
    test("mic grant requests while not determined and opens the pane when denied") {
        var s = SetupState()
        expectEqual(reduce(&s, .grantTapped(.microphone)), [.requestMicrophone])
        expectEqual(reduce(&s, .grantTapped(.microphone)), [.openPane(SetupPanes.microphone)])

        var denied = SetupState()
        _ = reduce(&denied, .polled(PermissionSnapshot(mic: .denied, accessibility: false, inputMonitoring: false,
                                                       screenRecording: false), nowNs: 1))
        expectEqual(row(denied, .microphone).dot, .red)
        expectEqual(row(denied, .microphone).button, "Open System Settings")
        expectEqual(reduce(&denied, .grantTapped(.microphone)), [.openPane(SetupPanes.microphone)])

        var granted = SetupState()
        _ = reduce(&granted, .polled(all, nowNs: 1))
        expectEqual(reduce(&granted, .grantTapped(.microphone)), [])
    }

    // Repeated requests must lead to a place where access can be changed.
    test("accessibility first tap requests and the second opens the pane") {
        let cases: [(SetupItem, SetupEffect, String)] = [
            (.accessibility, .requestAccessibility, SetupPanes.accessibility),
            (.inputMonitoring, .requestInputMonitoring, SetupPanes.inputMonitoring),
            (.screenRecording, .requestScreenRecording, SetupPanes.screenRecording),
        ]
        for (item, request, pane) in cases {
            var s = SetupState()
            expectEqual(row(s, item).dot, .gray)
            expectEqual(row(s, item).button, "Allow…")
            expectEqual(reduce(&s, .grantTapped(item)), [request])
            expectEqual(row(s, item).dot, .amber)
            expectEqual(row(s, item).button, "Open System Settings")
            expectEqual(reduce(&s, .grantTapped(item)), [.openPane(pane)])
            expectEqual(reduce(&s, .grantTapped(item)), [.openPane(pane)])
            _ = reduce(&s, .polled(all, nowNs: 1))
            expectEqual(row(s, item).dot, .green)
            expectEqual(row(s, item).button, nil)
        }
        var s = SetupState()
        _ = reduce(&s, .grantTapped(.inputMonitoring))
        _ = reduce(&s, .grantTapped(.screenRecording))
        _ = reduce(&s, .grantTapped(.accessibility))
        expectEqual(row(s, .inputMonitoring).detail, "Turned it on? Relaunch to finish.")
        expectEqual(row(s, .screenRecording).detail, "Turned it on? Relaunch to finish.")
        expectEqual(row(s, .accessibility).detail, nil)
    }

    test("pane urls match docs/onboarding.md") {
        let urls = try onboardingPaneURLs()
        expectEqual(urls, [SetupPanes.microphone, SetupPanes.accessibility, SetupPanes.inputMonitoring,
                           SetupPanes.screenRecording])
    }

    test("polling never emits a request or openPane") {
        // Seeded, so a failure can be replayed: SHELL_TEST_SEED=<seed> make -C shell test FILTER=polling
        let seed = testSeed()
        var rng = SeededGenerator(seed: seed)
        var s = SetupState()
        // Every row has been tapped once, so a request effect would be an open-pane one.
        for item in SetupItem.allCases { _ = reduce(&s, .grantTapped(item)) }
        var t: UInt64 = 0
        let mics: [MicStatus] = [.notDetermined, .denied, .authorized]
        for _ in 0..<200 {
            t += UInt64.random(in: 0...7_000_000_000, using: &rng)
            let snap = PermissionSnapshot(mic: mics.randomElement(using: &rng)!, accessibility: .random(using: &rng),
                                          inputMonitoring: .random(using: &rng), screenRecording: .random(using: &rng))
            let effects = reduce(&s, .polled(snap, nowNs: t))
            expect(!effects.contains(where: isRequestOrPane), "seed \(seed): poll emitted \(effects)")
            expect(effects.allSatisfy { $0 == .sendDoctorRequest || $0 == .persistCompleted },
                   "seed \(seed): poll emitted \(effects)")
            expectEqual(s.perms, snap, "seed \(seed)")
        }
    }

    test("poll asks the doctor only on change or after 5 s") {
        var s = SetupState()
        expectEqual(reduce(&s, .opened(nowNs: 1_000_000_000)), [.sendDoctorRequest])
        expectEqual(reduce(&s, .polled(none, nowNs: 2_000_000_000)), [])
        expectEqual(reduce(&s, .polled(none, nowNs: 3_000_000_000)), [])
        let mic = PermissionSnapshot(mic: .authorized, accessibility: false, inputMonitoring: false, screenRecording: false)
        expectEqual(reduce(&s, .polled(mic, nowNs: 4_000_000_000)), [.sendDoctorRequest])
        expectEqual(reduce(&s, .polled(mic, nowNs: 5_000_000_000)), [])
        expectEqual(reduce(&s, .polled(mic, nowNs: 8_999_999_999)), [])
        expectEqual(reduce(&s, .polled(mic, nowNs: 9_000_000_000)), [.sendDoctorRequest])
        // A report counts as fresh too.
        _ = reduce(&s, .doctor(cuaGood, nowNs: 12_000_000_000))
        expectEqual(reduce(&s, .polled(mic, nowNs: 14_000_000_000)), [])
        expectEqual(reduce(&s, .polled(mic, nowNs: 17_000_000_000)), [.sendDoctorRequest])
        expectEqual(reduce(&s, .checkAgainTapped), [.sendDoctorRequest])
    }

    test("cua-driver row is gray, then red with the fix, then green") {
        var s = SetupState()
        expectEqual(row(s, .cuaDriver).dot, .gray)
        expectEqual(row(s, .cuaDriver).detail, "Checking…")
        expectEqual(row(s, .cuaDriver).button, nil)

        let fix = "Run ./install.sh to install cua-driver 0.76.3."
        _ = reduce(&s, .doctor([check("cua_driver", ok: false, fix: fix), check("cua_permissions", ok: false, fix: "x")],
                               nowNs: 1))
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, fix)
        expectEqual(row(s, .cuaDriver).button, "Check again")
        expectEqual(reduce(&s, .grantTapped(.cuaDriver)), [])

        _ = reduce(&s, .doctor([check("cua_driver", ok: true), check("cua_permissions", ok: false, fix: "grant")],
                               nowNs: 2))
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, "grant")

        _ = reduce(&s, .doctor(cuaGood, nowNs: 3))
        expectEqual(row(s, .cuaDriver).dot, .green)
        expectEqual(row(s, .cuaDriver).button, nil)

        // A report without the cua checks is not a pass.
        _ = reduce(&s, .doctor([signedIn], nowNs: 4))
        expectEqual(row(s, .cuaDriver).dot, .red)
    }

    test("the cloud row is for any provider: a Claude sign-in or a provider key") {
        expectEqual(SetupCopy.why(.cloud), "a provider's models, used only after you agree; without them, everything runs on this Mac")
        let keys = check("cloud_keys", ok: true, required: false)
        let noKeys = check("cloud_keys", ok: true, required: false, fix: "Optional: add one in Settings › Models.")
        var key = allGreen()
        _ = reduce(&key, .doctor(cuaGood + [signedOut, keys], nowNs: 2))
        expectEqual(key.cloudReady, true, "a provider key is enough")
        _ = reduce(&key, .consentRequested(ConsentCopy.text))
        expectEqual(row(key, .cloud).dot, .amber)
        expectEqual(row(key, .cloud).button, "Use cloud")
        var claude = allGreen()
        _ = reduce(&claude, .doctor(cuaGood + [signedIn, noKeys], nowNs: 2))
        expectEqual(claude.cloudReady, true, "a Claude sign-in is enough")
        var neither = allGreen()
        _ = reduce(&neither, .doctor(cuaGood + [signedOut, noKeys], nowNs: 2))
        expectEqual(neither.cloudReady, false)
        expectEqual(row(neither, .cloud).detail,
                    "Optional. Connect a provider in Settings \u{203a} Models.")
    }

    test("the cloud row never blocks completion") {
        var s = SetupState()
        _ = reduce(&s, .polled(all, nowNs: 1))
        let effects = reduce(&s, .doctor(cuaGood + [check("anthropic", ok: false, required: false, fix: "sign in")],
                                         nowNs: 1))
        expect(allRequiredGreen(s), "required rows: \(rows(s).map(\.dot))")
        expectEqual(effects, [.persistCompleted])
        expectEqual(row(s, .cloud).dot, .gray)

        var out = allGreen()
        expectEqual(out.cloudReady, false)
        let signedOutRow = row(out, .cloud)
        expectEqual(signedOutRow.dot, .gray)
        expectEqual(signedOutRow.detail, SetupCopy.signedOut)
        expectEqual(signedOutRow.button, "Check again")
        expectEqual(reduce(&out, .checkAgainTapped), [.sendDoctorRequest])

        var inn = allGreen()
        _ = reduce(&inn, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&inn, .consentRequested(ConsentCopy.text))
        expectEqual(inn.cloudReady, true)
        let ask = row(inn, .cloud)
        expectEqual(ask.dot, .amber)
        expectEqual(ask.detail, ConsentCopy.text)
        expectEqual(ask.button, "Use cloud")
        expectEqual(ask.altButton, "Stay local")
        expect(allRequiredGreen(inn), "an unanswered consent never blocks")

        var yes = inn
        _ = reduce(&yes, .consentTapped(cloud: true))
        expectEqual(row(yes, .cloud).dot, .green)
        expectEqual(row(yes, .cloud).detail, "Using cloud models")
        var fromSettings = inn
        _ = reduce(&fromSettings, .settings(cloudConsent: true))
        expectEqual(row(fromSettings, .cloud).detail, "Using cloud models")

        var no = inn
        _ = reduce(&no, .consentTapped(cloud: false))
        expectEqual(row(no, .cloud).dot, .green)
        expectEqual(row(no, .cloud).detail, "Staying local")
        // The user can change their mind from the row.
        expectEqual(row(no, .cloud).button, "Use cloud")
        expectEqual(row(no, .cloud).altButton, nil)
    }

    test("stay local is remembered across a relaunch") {
        // A fresh process: no consent.request comes (the core remembers the decline), only the
        // snapshot with privacy.cloud_consent_asked.
        let snapshot = JSONValue.object([
            "privacy": .object(["local_only": .bool(true), "cloud_consent": .bool(false),
                                "cloud_consent_asked": .bool(true)]),
        ])
        let event = SetupActions.settingsEvent(flattenSettings(snapshot))
        expectEqual(event, .settings(cloudConsent: false, asked: true))
        var s = allGreen()
        _ = reduce(&s, .doctor(cuaGood + [signedIn], nowNs: 2))
        if let event { _ = reduce(&s, event) }
        expectEqual(row(s, .cloud).dot, .green)
        expectEqual(row(s, .cloud).detail, "Staying local")
        expectEqual(row(s, .cloud).button, "Use cloud")
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [.sendConsent(true)])
        expectEqual(row(s, .cloud).detail, "Using cloud models")

        // Never asked: the row still asks.
        var fresh = allGreen()
        _ = reduce(&fresh, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&fresh, .settings(cloudConsent: false, asked: false))
        expectEqual(row(fresh, .cloud).dot, .amber)
        expectEqual(SetupActions.settingsEvent([:]), nil)
    }

    test("consent tap sends ui.consent once per request") {
        var s = allGreen()
        _ = reduce(&s, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&s, .consentRequested("Use Claude for hard steps? Details."))
        expectEqual(reduce(&s, .consentTapped(cloud: false)), [.sendConsent(false)])
        expectEqual(reduce(&s, .consentTapped(cloud: false)), [])
        // Use Claude after Stay local is a change of mind, sent once.
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [.sendConsent(true)])
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [])
        expectEqual(reduce(&s, .consentTapped(cloud: false)), [])
        _ = reduce(&s, .consentRequested("Use Claude for hard steps? Again."))
        expectEqual(row(s, .cloud).dot, .amber)
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [.sendConsent(true)])
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [])
    }

    test("a taken ⌥Space shows under the intro, with no effect") {
        var s = SetupState()
        expectEqual(SetupCopy.notice(s), nil)
        expectEqual(reduce(&s, .hotkeyTaken), [])
        expectEqual(SetupCopy.notice(s), "⌥Space is taken by another app. Change it in Settings.")
        expectEqual(SetupCopy.notice(s), HotkeyNotice.taken, "the bar and the setup window say the same")
    }

    test("relaunch is offered only for requested input monitoring or screen recording") {
        var s = SetupState()
        expect(!relaunchOffered(s), "nothing requested")
        _ = reduce(&s, .grantTapped(.microphone))
        _ = reduce(&s, .grantTapped(.accessibility))
        expect(!relaunchOffered(s), "mic and accessibility need no relaunch")
        _ = reduce(&s, .grantTapped(.inputMonitoring))
        expect(relaunchOffered(s), "input monitoring requested and still off")
        _ = reduce(&s, .polled(PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true,
                                                  screenRecording: false), nowNs: 1))
        expect(!relaunchOffered(s), "input monitoring is on now")
        _ = reduce(&s, .grantTapped(.screenRecording))
        expect(relaunchOffered(s), "screen recording requested and still off")
        _ = reduce(&s, .polled(all, nowNs: 2))
        expect(!relaunchOffered(s), "everything on")
        expectEqual(reduce(&s, .relaunchTapped), [.relaunch])
        expectEqual(reduce(&s, .doneTapped), [.close])
    }

    test("completion is persisted exactly once") {
        var s = SetupState()
        var persisted = 0
        let steps: [SetupEvent] = [
            .opened(nowNs: 0),
            .polled(PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true,
                                       screenRecording: false), nowNs: 1),
            .doctor(cuaGood, nowNs: 2),
            .polled(all, nowNs: 3),
            .polled(all, nowNs: 9_000_000_000),
            .doctor(cuaGood + [signedIn], nowNs: 10),
            .polled(none, nowNs: 11),
            .polled(all, nowNs: 12),
            .checkAgainTapped,
        ]
        for (i, step) in steps.enumerated() {
            let effects = reduce(&s, step)
            persisted += effects.filter { $0 == .persistCompleted }.count
            if i == 2 { expectEqual(persisted, 0) }
            if i == 3 { expectEqual(persisted, 1) }
        }
        expectEqual(persisted, 1)
        expect(s.completed, "completed")

        var loaded = SetupState(completed: true)
        expectEqual(reduce(&loaded, .polled(all, nowNs: 1)).filter { $0 == .persistCompleted }, [])
        expectEqual(reduce(&loaded, .doctor(cuaGood, nowNs: 2)), [])
    }

    test("shouldShowOnLaunch is false after completion even when a grant is revoked") {
        expect(shouldShowOnLaunch(completed: false), "first launch shows")
        expect(!shouldShowOnLaunch(completed: true), "completed never reopens")
        var s = allGreen()
        expect(s.completed, "completed")
        _ = reduce(&s, .polled(none, nowNs: 2))
        expect(!allRequiredGreen(s), "revoked")
        expect(!shouldShowOnLaunch(completed: s.completed), "a revoked grant does not reopen setup")
    }

    test("setup never comes to the front on its own") {
        // Only the user (first launch, Setup…) brings the window forward: no reducer event can, and
        // polls and reports emit only doctor requests and the completion record.
        var s = SetupState()
        for item in SetupItem.allCases { _ = reduce(&s, .grantTapped(item)) }
        let background: [SetupEvent] = [
            .polled(none, nowNs: 1), .polled(all, nowNs: 9_000_000_000), .doctor(cuaGood + [signedIn], nowNs: 3),
            .doctor([], nowNs: 4), .settings(cloudConsent: true), .consentRequested("x"), .consentAnswered(true),
            .link(up: false, nowNs: 8_000_000_000), .link(up: true, nowNs: 9_000_000_000), .polled(all, nowNs: 60_000_000_000),
        ]
        for e in background {
            let effects = reduce(&s, e)
            expect(effects.allSatisfy { $0 == .sendDoctorRequest || $0 == .persistCompleted }, "\(e) emitted \(effects)")
        }
    }

    test("row buttons map to their events") {
        var s = SetupState()
        expectEqual(SetupActions.event(row(s, .accessibility), alt: false), .grantTapped(.accessibility))
        expectEqual(SetupActions.event(row(s, .cuaDriver), alt: false), nil)  // Checking…: no button
        _ = reduce(&s, .doctor([check("cua_driver", ok: false, fix: "f"), signedIn], nowNs: 1))
        expectEqual(SetupActions.event(row(s, .cuaDriver), alt: false), .checkAgainTapped)
        expectEqual(SetupActions.event(row(s, .cloud), alt: false), .consentTapped(cloud: true))
        expectEqual(SetupActions.event(row(s, .cloud), alt: true), .consentTapped(cloud: false))
        _ = reduce(&s, .polled(all, nowNs: 2))
        expectEqual(SetupActions.event(row(s, .microphone), alt: false), nil)
    }

    // Keep revoked permissions actionable after first-run Setup ends.
    test("a revoked grant is named on the bar, pointing to Privacy") {
        expectEqual(SetupActions.missingNote(all), nil)
        let noAX = PermissionSnapshot(mic: .authorized, accessibility: false, inputMonitoring: true, screenRecording: false)
        expectEqual(SetupActions.missingNote(noAX), SetupActions.offNote(.accessibility))
        let deniedMic = PermissionSnapshot(mic: .denied, accessibility: true, inputMonitoring: true, screenRecording: true)
        expectEqual(SetupActions.missingNote(deniedMic)?.text, "Microphone access is off")
        // Not asked yet is not "off": the first ⌥Space asks.
        let fresh = PermissionSnapshot(mic: .notDetermined, accessibility: true, inputMonitoring: true, screenRecording: true)
        expectEqual(SetupActions.missingNote(fresh), nil)
    }

    test("setup completion persists in user defaults") {
        let defaults = MemoryDefaults()
        let store = SetupStore(defaults: defaults)
        expect(!store.completed, "fresh")
        store.completed = true
        expect(SetupStore(defaults: defaults).completed, "kept")
        expectEqual(defaults.values, ["setup.completed": true])
    }

    // MARK: Swift fix round 2 (Task 43 review)

    // Verify that changing pages preserves the user's permission request history.
    test("Privacy rechecks grants without asking the core or repeating the prompt") {
        // Simulate System Settings without touching the host's permissions.
        var snapshot = none
        // Record requested actions without opening real macOS dialogs.
        var effects: [SetupEffect] = []
        // Use the same navigation state as the Settings window.
        let model = SettingsModel()
        // Observe the shared checklist across page changes.
        let setup = model.permissions
        // Let the test change the next permission reading.
        setup.snapshot = { snapshot }
        // Capture both the first request and the fallback to System Settings.
        setup.perform = { effects.append($0) }
        model.opened(at: .privacy)
        defer { model.closed() }
        expectEqual(effects, [])
        setup.send(.grantTapped(.microphone))
        model.show(.voice)
        expect(!setup.privacyVisible, "stop checking on other pages")
        model.show(.privacy)
        // Returning to Privacy should open the pane instead of repeating the prompt.
        setup.send(.grantTapped(.microphone))
        expectEqual(effects, [.requestMicrophone, .openPane(SetupPanes.microphone)])
        // Accessibility was off before the grant, so the driver needs one restart.
        snapshot = all
        setup.refresh()
        expectEqual(setup.state.perms, all)
        expect(relaunchOffered(setup.state), "retain grant history across pages")
        expect(!setup.state.completed, "Privacy does not finish first-run Setup")
        expectEqual(effects.count, 2)
    }

    // Cover both entry points for every macOS permission.
    test("permission notices link to Privacy from both the pill and the panel") {
        // Neither the driver nor cloud consent is a macOS grant.
        expectEqual(Set(SetupPanes.permissions.keys), Set([.microphone, .accessibility, .inputMonitoring, .screenRecording]))
        // Both surfaces must identify the same grant even when several are missing.
        for item in SetupPanes.permissions.keys {
            // Build the exact warning that the app displays for this permission.
            let note = SetupActions.offNote(item)
            expectEqual(PanelReadout(note)?.permission, item)
            expectEqual(ToastRules.from(bar: note)?.action?.effect, .openSettings(.privacy))
            expect(all.allows(item) && !none.allows(item), "only clear a confirmed grant")
            // A similar agent message must not offer a permission link.
            expectEqual(SetupActions.permission(for: BarState(kind: .waiting, text: note.text)), nil)
        }
    }

    // Keep permission prompts tied to a deliberate user action.
    test("only an Allow tap in Setup or Privacy asks macOS for a permission") {
        // Every event but a Grant tap, from states with nothing granted and every row tapped: no
        // request effect ever comes out.
        var tapped = SetupState()
        for item in SetupItem.allCases { _ = reduce(&tapped, .grantTapped(item)) }
        let others: [SetupEvent] = [
            .opened(nowNs: 1), .polled(none, nowNs: 2), .polled(all, nowNs: 3), .doctor(cuaGood + [signedIn], nowNs: 4),
            .settings(cloudConsent: false, asked: false), .consentRequested("x"), .consentAnswered(false),
            .checkAgainTapped, .consentTapped(cloud: true), .consentTapped(cloud: false), .relaunchTapped,
            .doneTapped, .hotkeyTaken, .link(up: false, nowNs: 8_000_000_000), .link(up: true, nowNs: 9_000_000_000),
        ]
        for start in [SetupState(), tapped] {
            for e in others {
                var s = start
                let effects = reduce(&s, e)
                expect(!effects.contains(where: isRequestOrPane), "\(e) emitted \(effects)")
            }
        }
        var s = SetupState()
        expectEqual(reduce(&s, .grantTapped(.microphone)), [.requestMicrophone])

        // The prompting calls live in PermissionProbe.swift and nowhere else in the shell.
        let prompting = ["requestAccess(", "CGRequestScreenCaptureAccess", "CGRequestListenEventAccess",
                         "kAXTrustedCheckOptionPrompt", "IOHIDRequestAccess", "requestAuthorization("]
        let sources = repoRoot.appendingPathComponent("shell/Sources")
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }.filter { $0.pathExtension == "swift" } ?? []
        expect(files.count > 10, "found the sources: \(files.count)")
        var callers: Set<String> = []
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8)
            if prompting.contains(where: text.contains) { callers.insert(file.lastPathComponent) }
        }
        expectEqual(callers, ["PermissionProbe.swift"])
    }

    test("a consent request while setup is open goes to setup") {
        var r = ConsentRoute()
        expectEqual(r.requested("Q"), [.showCard("Q")])
        // Setup… opens: the card goes and the window takes the question.
        expectEqual(r.setupOpened(settings: nil), [.hideCard, .feedSetup(.consentRequested("Q"))])
        // A request that arrives while it is open never shows the card.
        expectEqual(r.requested("Q2"), [.feedSetup(.consentRequested("Q2"))])
        // Answered in the window: nothing comes back when it closes.
        expectEqual(r.answered(cloud: false), [.feedSetup(.consentAnswered(false))])
        expectEqual(r.setupClosed(), [])
        expectEqual(r.pending, nil)
    }

    test("a consent request survives the setup window closing") {
        // First launch: the request arrives into the open window, and the user presses Done (or closes
        // it) without answering. The card comes back on the bar.
        var r = ConsentRoute()
        expectEqual(r.setupOpened(settings: nil), [])
        expectEqual(r.requested("Q"), [.feedSetup(.consentRequested("Q"))])
        expectEqual(r.setupClosed(), [.showCard("Q")])
        expectEqual(r.setupClosed(), [], "closing twice shows nothing new")
        expectEqual(r.requested("Q"), [], "the same request again: the card is already up")
        // Answered on the card.
        expectEqual(r.answered(cloud: true), [.hideCard])
        expectEqual(r.setupClosed(), [])
    }

    test("setup shows the bar's consent answer and can't withdraw it") {
        // The window saw the request while open, then closed; the user answered on the bar.
        var window = allGreen()
        _ = reduce(&window, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&window, .consentRequested("Q"))
        var r = ConsentRoute()
        _ = r.requested("Q")
        expectEqual(r.answered(cloud: true), [.hideCard])
        // Setup… reopens before the core's new snapshot arrives: the stale settings, then the answer.
        let stale = SetupEvent.settings(cloudConsent: false, asked: false)
        let effects = r.setupOpened(settings: stale)
        expectEqual(effects, [.feedSetup(stale), .feedSetup(.consentAnswered(true))])
        for case let .feedSetup(e) in effects { _ = reduce(&window, e) }
        let claude = row(window, .cloud)
        expectEqual(claude.dot, .green)
        expectEqual(claude.detail, "Using cloud models")
        expectEqual(claude.button, nil)
        expectEqual(claude.altButton, nil)
        expectEqual(reduce(&window, .consentTapped(cloud: false)), [], "no way to withdraw it")

        // Stay local on the bar: the window says so and offers only Use Claude.
        var local = allGreen()
        _ = reduce(&local, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&local, .consentRequested("Q"))
        var r2 = ConsentRoute()
        _ = r2.requested("Q")
        _ = r2.answered(cloud: false)
        for case let .feedSetup(e) in r2.setupOpened(settings: stale) { _ = reduce(&local, e) }
        expectEqual(row(local, .cloud).detail, "Staying local")
        expectEqual(row(local, .cloud).button, "Use cloud")
        expectEqual(row(local, .cloud).altButton, nil)

        // Once the core's snapshot carries the answer, the snapshot alone says it.
        let carried = SetupEvent.settings(cloudConsent: true, asked: true)
        expectEqual(r.setupClosed(), [])
        expectEqual(r.settings(carried), [], "closed: nothing to feed")
        expectEqual(r.setupOpened(settings: carried), [.feedSetup(carried)])
        expectEqual(r.settings(carried), [.feedSetup(carried)], "open: settings go to the window")
    }

    test("a snapshot that carries the answer replaces the window's own") {
        // Answered Use Claude here, later turned off in Settings: the snapshot wins.
        var s = allGreen()
        _ = reduce(&s, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&s, .consentRequested("Q"))
        _ = reduce(&s, .consentTapped(cloud: true))
        _ = reduce(&s, .settings(cloudConsent: false, asked: true))
        expectEqual(row(s, .cloud).detail, "Staying local")
        // A stale snapshot (from before the answer reached the core) doesn't undo it.
        var t = allGreen()
        _ = reduce(&t, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&t, .consentRequested("Q"))
        _ = reduce(&t, .consentTapped(cloud: true))
        _ = reduce(&t, .settings(cloudConsent: false, asked: false))
        expectEqual(row(t, .cloud).detail, "Using cloud models")
    }

    test("relaunch waits for the old copy to exit, with the pid and path quoted") {
        let cmd = RelaunchCommand.arguments(waitingFor: 4321, bundlePath: "/Users/a b/It's/Wingsuit.app")
        expectEqual(cmd, ["/bin/sh", "-c",
                          "while kill -0 '4321' 2>/dev/null; do sleep 0.1; done; exec /usr/bin/open -n '/Users/a b/It'\\''s/Wingsuit.app'"])
        // The quoting survives a real shell (printf only: nothing is opened).
        for odd in ["/Users/a b/It's/Wingsuit.app", "$(touch /nope)", "a\"b`c`;d", "'", ""] {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/bin/sh")
            p.arguments = ["-c", "printf '%s' " + RelaunchCommand.quote(odd)]
            let out = Pipe()
            p.standardOutput = out
            try p.run()
            p.waitUntilExit()
            let printed = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)
            expectEqual(printed, odd)
        }
    }

    test("a red cua-driver row always says why") {
        var s = SetupState()
        // A failing check with no fix.
        _ = reduce(&s, .doctor([check("cua_driver", ok: false), check("cua_permissions", ok: true)], nowNs: 1))
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.cuaFallback)
        // A report with neither cua check.
        _ = reduce(&s, .doctor([signedIn], nowNs: 2))
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.cuaFallback)
        expect(SetupCopy.cuaFallback.contains("Check again"), "the fallback points at the row's button")
        expect(!SetupCopy.cuaFallback.contains("Terminal"), "no Terminal command for a person")
    }

    test("a core that isn't running says so plainly, with the fix a person can do") {
        expectEqual(SetupCopy.coreDown, "Wingsuit isn't working right now. Quit it from its menu bar icon, then open it again.")
        expectEqual(SetupCopy.cuaFallback,
                    "Background control didn't pass its check. Check again, and if it still fails, reinstall Wingsuit.")
    }

    test("a core that isn't running says so instead of Checking… forever") {
        // No report within 5 s of opening.
        var s = SetupState()
        _ = reduce(&s, .opened(nowNs: 1_000_000_000))
        _ = reduce(&s, .polled(none, nowNs: 5_999_999_999))
        expectEqual(row(s, .cuaDriver).detail, "Checking…")
        _ = reduce(&s, .polled(none, nowNs: 6_000_000_000))
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.coreDown)
        expectEqual(row(s, .cuaDriver).button, nil)
        _ = reduce(&s, .doctor(cuaGood, nowNs: 7_000_000_000))
        expectEqual(row(s, .cuaDriver).dot, .green)

        // The connection drops: the row says so at once, and the doctor is asked when it is back.
        expectEqual(reduce(&s, .link(up: false, nowNs: 8_000_000_000)), [])
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.coreDown)
        expectEqual(reduce(&s, .link(up: true, nowNs: 9_000_000_000)), [.sendDoctorRequest])
        expectEqual(row(s, .cuaDriver).dot, .green)
        expectEqual(reduce(&s, .link(up: true, nowNs: 9_000_000_000)), [], "already up: nothing to ask")

        // Connected before the first report: ask now rather than wait for the next poll.
        var fresh = SetupState()
        _ = reduce(&fresh, .opened(nowNs: 1_000_000_000))
        _ = reduce(&fresh, .polled(none, nowNs: 7_000_000_000))
        expectEqual(row(fresh, .cuaDriver).detail, SetupCopy.coreDown)
        expectEqual(reduce(&fresh, .link(up: true, nowNs: 9_000_000_000)), [.sendDoctorRequest])
        // The core is up, so the row waits for its report however long the doctor takes.
        expectEqual(row(fresh, .cuaDriver).detail, "Checking…")
        _ = reduce(&fresh, .polled(none, nowNs: 60_000_000_000))
        expectEqual(row(fresh, .cuaDriver).detail, "Checking…")
    }

    test("a completed, all-green setup polls the doctor every 30 s, and at once on a change") {
        var s = allGreen()
        expect(s.completed, "completed")
        expectEqual(reduce(&s, .opened(nowNs: 10_000_000_000)), [.sendDoctorRequest])
        expectEqual(reduce(&s, .polled(all, nowNs: 16_000_000_000)), [])
        expectEqual(reduce(&s, .polled(all, nowNs: 39_999_999_999)), [])
        expectEqual(reduce(&s, .polled(all, nowNs: 40_000_000_000)), [.sendDoctorRequest])
        let noAX = PermissionSnapshot(mic: .authorized, accessibility: false, inputMonitoring: true, screenRecording: true)
        expectEqual(reduce(&s, .polled(noAX, nowNs: 41_000_000_000)), [.sendDoctorRequest])
        // Not green any more: back to every 5 s.
        expectEqual(reduce(&s, .polled(noAX, nowNs: 46_000_000_000)), [.sendDoctorRequest])
    }

    test("accessibility granted in this session offers the relaunch") {
        var s = SetupState()
        _ = reduce(&s, .polled(PermissionSnapshot(mic: .authorized, accessibility: false, inputMonitoring: true,
                                                  screenRecording: true), nowNs: 1))
        expect(!relaunchOffered(s), "still off")
        _ = reduce(&s, .doctor(cuaGood, nowNs: 2))
        _ = reduce(&s, .polled(all, nowNs: 3))
        expect(allRequiredGreen(s), "every row green")
        expect(relaunchOffered(s), "the embedded cua-driver reads Accessibility only at start")

        var before = SetupState()
        _ = reduce(&before, .polled(all, nowNs: 1))
        expect(!relaunchOffered(before), "granted before this session: no relaunch")
    }

    // MARK: Swift fix round 4 (the fix2+fix3 review's Minors)

    test("a reopened setup forgets that an earlier wait was overdue") {
        // First launch: the core is slow and the row goes overdue. Setup closes, the core connects
        // while it is closed (the window hears nothing), and Setup… opens it again.
        var s = SetupState()
        _ = reduce(&s, .opened(nowNs: 1_000_000_000))
        _ = reduce(&s, .polled(none, nowNs: 6_000_000_000))
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.coreDown)
        // present() polls, then opens.
        _ = reduce(&s, .polled(none, nowNs: 60_000_000_000))
        _ = reduce(&s, .opened(nowNs: 60_000_000_000))
        expectEqual(row(s, .cuaDriver).dot, .gray)
        expectEqual(row(s, .cuaDriver).detail, "Checking…")
    }

    test("a connected core with a slow doctor keeps Checking…") {
        // Connected before the window ever opened: it is told so, then it opens and asks once.
        var s = SetupState()
        expectEqual(reduce(&s, .link(up: true, nowNs: 1_000_000_000)), [], "the opening asks the doctor")
        expectEqual(reduce(&s, .opened(nowNs: 1_000_000_000)), [.sendDoctorRequest])
        _ = reduce(&s, .polled(none, nowNs: 60_000_000_000))
        expectEqual(row(s, .cuaDriver).dot, .gray)
        expectEqual(row(s, .cuaDriver).detail, "Checking…")
        // The link drops with no report yet: the row says so at once.
        _ = reduce(&s, .link(up: false, nowNs: 61_000_000_000))
        expectEqual(row(s, .cuaDriver).dot, .red)
        expectEqual(row(s, .cuaDriver).detail, SetupCopy.coreDown)
        // Back, still no report.
        expectEqual(reduce(&s, .link(up: true, nowNs: 62_000_000_000)), [.sendDoctorRequest])
        _ = reduce(&s, .polled(none, nowNs: 120_000_000_000))
        expectEqual(row(s, .cuaDriver).detail, "Checking…")
    }

    test("an answer in the core's settings takes the consent card down for good") {
        // Answered elsewhere (Settings › General, `wingsuit config set`) while the card is up.
        var r = ConsentRoute()
        expectEqual(r.requested("Q"), [.showCard("Q")])
        let carried = SetupEvent.settings(cloudConsent: true, asked: true)
        expectEqual(r.settings(carried), [.hideCard])
        expectEqual(r.pending, nil)
        expectEqual(r.setupOpened(settings: nil), [])
        expectEqual(r.setupClosed(), [], "it does not come back")

        // While Setup is open, the window gets the snapshot and closing it shows no card.
        var open = ConsentRoute()
        _ = open.setupOpened(settings: nil)
        _ = open.requested("Q")
        expectEqual(open.settings(carried), [.feedSetup(carried)])
        expectEqual(open.setupClosed(), [])

        // A snapshot without the answer leaves the question up.
        var unanswered = ConsentRoute()
        _ = unanswered.requested("Q")
        expectEqual(unanswered.settings(.settings(cloudConsent: false, asked: false)), [])
        expectEqual(unanswered.pending, "Q")

        // A later request (a reset config) shows the card again.
        expectEqual(r.requested("Q"), [.showCard("Q")])
    }
}
