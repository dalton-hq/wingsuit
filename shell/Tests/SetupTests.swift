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
    test("rows are in onboarding order and never include speech recognition") {
        let r = rows(SetupState())
        expectEqual(r.map(\.item), [.microphone, .accessibility, .inputMonitoring, .screenRecording, .cuaDriver, .claude])
        expectEqual(r.map(\.title), ["Microphone", "Accessibility", "Input Monitoring",
                                     "Screen & System Audio Recording", "cua-driver", "Claude (optional)"])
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

    test("mic grant requests while not determined and opens the pane when denied") {
        var s = SetupState()
        expectEqual(reduce(&s, .grantTapped(.microphone)), [.requestMicrophone])
        expectEqual(reduce(&s, .grantTapped(.microphone)), [.openPane(SetupPanes.microphone)])

        var denied = SetupState()
        _ = reduce(&denied, .polled(PermissionSnapshot(mic: .denied, accessibility: false, inputMonitoring: false,
                                                       screenRecording: false), nowNs: 1))
        expectEqual(row(denied, .microphone).dot, .red)
        expectEqual(row(denied, .microphone).button, "Open Settings")
        expectEqual(reduce(&denied, .grantTapped(.microphone)), [.openPane(SetupPanes.microphone)])

        var granted = SetupState()
        _ = reduce(&granted, .polled(all, nowNs: 1))
        expectEqual(reduce(&granted, .grantTapped(.microphone)), [])
    }

    test("accessibility first tap requests and the second opens the pane") {
        let cases: [(SetupItem, SetupEffect, String)] = [
            (.accessibility, .requestAccessibility, SetupPanes.accessibility),
            (.inputMonitoring, .requestInputMonitoring, SetupPanes.inputMonitoring),
            (.screenRecording, .requestScreenRecording, SetupPanes.screenRecording),
        ]
        for (item, request, pane) in cases {
            var s = SetupState()
            expectEqual(row(s, item).dot, .gray)
            expectEqual(row(s, item).button, "Grant")
            expectEqual(reduce(&s, .grantTapped(item)), [request])
            expectEqual(row(s, item).dot, .amber)
            expectEqual(row(s, item).button, "Open Settings")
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
        var rng = SystemRandomNumberGenerator()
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
            expect(!effects.contains(where: isRequestOrPane), "poll emitted \(effects)")
            expect(effects.allSatisfy { $0 == .sendDoctorRequest || $0 == .persistCompleted }, "poll emitted \(effects)")
            expectEqual(s.perms, snap)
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

    test("claude never blocks completion") {
        var s = SetupState()
        _ = reduce(&s, .polled(all, nowNs: 1))
        let effects = reduce(&s, .doctor(cuaGood + [check("anthropic", ok: false, required: false, fix: "sign in")],
                                         nowNs: 1))
        expect(allRequiredGreen(s), "required rows: \(rows(s).map(\.dot))")
        expectEqual(effects, [.persistCompleted])
        expectEqual(row(s, .claude).dot, .gray)

        var out = allGreen()
        expectEqual(out.signedIn, false)
        let signedOutRow = row(out, .claude)
        expectEqual(signedOutRow.dot, .gray)
        expectEqual(signedOutRow.detail, "Optional. Run ant auth login in Terminal; private mode works without it.")
        expectEqual(signedOutRow.button, "Check again")
        expectEqual(reduce(&out, .checkAgainTapped), [.sendDoctorRequest])

        var inn = allGreen()
        _ = reduce(&inn, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&inn, .consentRequested(ConsentCopy.text))
        expectEqual(inn.signedIn, true)
        let ask = row(inn, .claude)
        expectEqual(ask.dot, .amber)
        expectEqual(ask.detail, ConsentCopy.text)
        expectEqual(ask.button, "Use Claude")
        expectEqual(ask.altButton, "Stay local")
        expect(allRequiredGreen(inn), "an unanswered consent never blocks")

        var yes = inn
        _ = reduce(&yes, .consentTapped(cloud: true))
        expectEqual(row(yes, .claude).dot, .green)
        expectEqual(row(yes, .claude).detail, "Using Claude for hard steps")
        var fromSettings = inn
        _ = reduce(&fromSettings, .settings(cloudConsent: true))
        expectEqual(row(fromSettings, .claude).detail, "Using Claude for hard steps")

        var no = inn
        _ = reduce(&no, .consentTapped(cloud: false))
        expectEqual(row(no, .claude).dot, .green)
        expectEqual(row(no, .claude).detail, "Staying local")
        // The user can change their mind from the row.
        expectEqual(row(no, .claude).button, "Use Claude")
        expectEqual(row(no, .claude).altButton, nil)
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
        expectEqual(row(s, .claude).dot, .green)
        expectEqual(row(s, .claude).detail, "Staying local")
        expectEqual(row(s, .claude).button, "Use Claude")
        expectEqual(reduce(&s, .consentTapped(cloud: true)), [.sendConsent(true)])
        expectEqual(row(s, .claude).detail, "Using Claude for hard steps")

        // Never asked: the row still asks.
        var fresh = allGreen()
        _ = reduce(&fresh, .doctor(cuaGood + [signedIn], nowNs: 2))
        _ = reduce(&fresh, .settings(cloudConsent: false, asked: false))
        expectEqual(row(fresh, .claude).dot, .amber)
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
        expectEqual(row(s, .claude).dot, .amber)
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
            .doctor([], nowNs: 4), .settings(cloudConsent: true), .consentRequested("x"),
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
        expectEqual(SetupActions.event(row(s, .claude), alt: false), .consentTapped(cloud: true))
        expectEqual(SetupActions.event(row(s, .claude), alt: true), .consentTapped(cloud: false))
        _ = reduce(&s, .polled(all, nowNs: 2))
        expectEqual(SetupActions.event(row(s, .microphone), alt: false), nil)
    }

    test("a revoked grant is named on the bar, pointing to Setup") {
        expectEqual(SetupActions.missingNote(all), nil)
        let noAX = PermissionSnapshot(mic: .authorized, accessibility: false, inputMonitoring: true, screenRecording: false)
        expectEqual(SetupActions.missingNote(noAX), BarState(
            kind: .waiting, text: "Accessibility is off", detail: "Open Setup… in the Wingsuit menu"))
        let deniedMic = PermissionSnapshot(mic: .denied, accessibility: true, inputMonitoring: true, screenRecording: true)
        expectEqual(SetupActions.missingNote(deniedMic)?.text, "Microphone is off")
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
}
