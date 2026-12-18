import AppKit
import CoreGraphics
import Foundation
import SwiftUI

// The design pass (a reviewer's critique, 2026-12-18): marks drawn like native macOS, not stickers;
// one shadow per elevation; a visible primary; a type ramp. The parts a test can hold.

private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)

/// Whether any point of `rect` (on a half-point grid) lies inside `shape`.
private func touches(_ rect: CGRect, _ shape: Path) -> Bool {
    var y = rect.minY
    while y <= rect.maxY {
        var x = rect.minX
        while x <= rect.maxX {
            if shape.contains(CGPoint(x: x, y: y)) { return true }
            x += 0.5
        }
        y += 0.5
    }
    return false
}

func designTests() {
    // MARK: 1. The ring

    test("the ring's corner is a native control's corner plus its standoff, not a pill") {
        expectEqual(RingGeometry.maxRadius, 12)
        let ring = RingGeometry(ring: CircleMark.ringFrame(for: OverlaySamples.layerMask.cgRect))
        expectEqual(ring.radius, 12, "6 pt standoff + 6 pt control corner")
    }

    test("the ring's dot rides the stroke while it draws, then fades: the ring rests as a clean loop") {
        expectEqual(RingHead.opacity(at: 0), 1)
        expectEqual(RingHead.opacity(at: 0.5), 1)
        expectEqual(RingHead.opacity(at: 0.85), 1)
        expectEqual(RingHead.opacity(at: 1), 0)
        let fading = stride(from: 0.85, through: 1.0, by: 0.01).map { RingHead.opacity(at: CGFloat($0)) }
        expect(zip(fading, fading.dropFirst()).allSatisfy { $0 >= $1 }, "it only fades: \(fading)")
        expectEqual(CircleMark.drawSeconds, 0.62, "the draw keeps its timing")
    }

    test("a note sits 10 pt off its target, or off the ring when the target is circled") {
        expectEqual(NoteMark.gap, 10)
        let target = CGRect(x: 400, y: 300, width: 100, height: 30)
        let plain = NoteMark.frame(anchor: target, text: "Add a mask here", screen: screen, ringed: false)
        expectEqual(plain.minX, target.maxX + 10)
        let ringed = NoteMark.frame(anchor: target, text: "Add a mask here", screen: screen, ringed: true)
        expectEqual(ringed.minX, CircleMark.ringFrame(for: target).maxX + 10)
    }

    test("a mark space knows which targets are circled") {
        let space = MarkSpace(screenFrame: screen, primaryHeight: 900)
        let target = Rect(x: 10, y: 20, w: 30, h: 40)
        expect(!space.isRinged(target), "no rings yet")
        let ringed = space.with(marks: [.circle(rect: target), .note(anchor: target, text: "Here")])
        expect(ringed.isRinged(target), "the circle's target")
        expect(!ringed.isRinged(Rect(x: 0, y: 0, w: 5, h: 5)), "another target")
    }

    test("the sample note points at the circled control and says it plainly") {
        let notes = OverlaySamples.marks(in: "mark-circle").compactMap { mark -> (Rect, String)? in
            if case let .note(anchor, text) = mark { return (anchor, text) }
            return nil
        }
        expectEqual(notes.map(\.0), [OverlaySamples.layerMask])
        expectEqual(notes.map(\.1), ["Add a mask here"])
    }

    // MARK: 2. Ghost cursors

    test("the cursor's tag is 20 pt tall and tucks in clear of the wing and the tail") {
        expectEqual(GhostCursorLayout.tagHeight, 20)
        expectEqual(GhostCursorLayout.tuck, CGVector(dx: 14, dy: 21))
        guard let layout = GhostCursorLayout(tip: CGPoint(x: 400, y: 200), in: screen, tagWidth: 90) else {
            return expect(false, "an on-screen cursor")
        }
        expectEqual(layout.tag, CGRect(x: 414, y: 221, width: 90, height: 20))
        expect(!touches(layout.tag.insetBy(dx: -2, dy: -2), layout.pointer), "2 pt clear of the pointer")
    }

    test("the cursor's tag reads in sentence case, after a 14 pt disc") {
        expectEqual(GhostCursorView.tagLabel(agent: "A", text: "A · replying"), "Replying")
        expectEqual(GhostCursorView.tagLabel(agent: "B", text: "waiting for you"), "Waiting for you")
        expectEqual(GhostCursorView.tagLabel(agent: "C", text: "C · Clicking Save"), "Clicking Save")
        expectEqual(GhostCursorView.tagLabel(agent: "C", text: "C"), "")
        expectEqual(CursorTag.disc, 14)
        expectEqual(CursorTag.width(label: ""), 20, "a lone disc in a 20 pt circle")
    }

    // MARK: 3. Elevation

    test("small floating cards get a card shadow; only windows get the deep one") {
        expectEqual(Palette.of(.dark).cardShadow, GlassShadow(color: RGBA(0, 0, 0, 0.32), y: 4, blur: 14))
        expectEqual(Palette.of(.light).cardShadow, GlassShadow(color: RGBA(30, 35, 45, 0.14), y: 4, blur: 12))
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            expectEqual(GlassElevation.window.shadow(p), p.shadow)
            expectEqual(GlassElevation.card.shadow(p), p.cardShadow)
            expect(p.cardShadow.blur < p.shadow.blur && p.cardShadow.y < p.shadow.y, "a card sits lower than a window")
        }
    }

    // MARK: 10. Red words

    test("red words hold 4.5:1 on the glass over white and black: a deep red in light") {
        expectEqual(Palette.of(.light).errorInk, RGBA(hex: 0xB42318))
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            for wall in [RGBA.white, .black] {
                let glass = Contrast.over(p.tint, wall)
                let r = Contrast.ratio(Contrast.over(p.errorInk, glass), glass)
                expect(r >= 4.5, "\(appearance) over \(wall): \(String(format: "%.2f", r))")
            }
        }
        // The doc's bright red, kept for dots and fills, fails as words on light glass.
        let light = Contrast.over(Palette.of(.light).tint, .white)
        expect(Contrast.ratio(Accent.error, light) < 3, "why errorInk exists")
    }

    // MARK: 6. A visible primary

    test("the primary button is a solid accent with its own ink at 4.5:1") {
        expectEqual(Palette.of(.light).onPrimary, RGBA.white)
        expectEqual(Palette.of(.dark).onPrimary, RGBA(hex: 0x10131C))
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            let r = Contrast.ratio(p.onPrimary, p.accentInk)
            expect(r >= 4.5, "\(appearance): \(String(format: "%.2f", r))")
        }
        let primary = PillButton.primary("Done") {}
        expectEqual(primary.fill, Theme.accentInk)
        expectEqual(primary.ink, Theme.onPrimary)
        let secondary = PillButton.secondary("Skip") {}
        expectEqual(secondary.fill, Theme.fieldFill)
        expectEqual(secondary.ink, Theme.text)
    }

    test("setup has one primary: the first row still to allow") {
        var s = SetupState()
        expectEqual(SetupActions.primaryItem(rows(s)), .microphone)
        s.perms = PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: false, screenRecording: false)
        expectEqual(SetupActions.primaryItem(rows(s)), .inputMonitoring)
        s.perms = PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true, screenRecording: true)
        expectEqual(SetupActions.primaryItem(rows(s)), nil, "check again and the consent are never primary")
    }

    test("the cloud question pushes neither answer") {
        expectEqual(ConsentView.buttonWidth, max(PillButton.width(ConsentCopy.stayLocal), PillButton.width(ConsentCopy.useClaude)))
    }

    // MARK: 12. The pill, precise

    test("every leading glyph on the pill sits in one 15 pt box, so the words never jump") {
        expectEqual(BarContent.glyph, 15)
    }

    test("a card by a pill at a screen edge lines up with the pill's outer edge, not its centre") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        let lying = CGSize(width: 400, height: 34), toast = CGSize(width: 180, height: 30)
        let topRight = CGRect(x: visible.maxX - PillSnap.side - lying.width, y: visible.maxY - PillSnap.top - lying.height,
                              width: lying.width, height: lying.height)
        let below = PillAttach.place(size: toast, pill: topRight, visible: visible)
        expectEqual(below.side, .below)
        expectEqual(below.frame.maxX, topRight.maxX, "right edges line up")
        let bottomLeft = CGRect(x: visible.minX + PillSnap.side, y: visible.minY + PillSnap.bottom,
                                width: lying.width, height: lying.height)
        expectEqual(PillAttach.place(size: toast, pill: bottomLeft, visible: visible).frame.minX, bottomLeft.minX,
                    "left edges line up")
        let middle = CGRect(x: 500, y: 400, width: lying.width, height: lying.height)
        expectEqual(PillAttach.place(size: toast, pill: middle, visible: visible).frame.midX, middle.midX,
                    "away from the edges it centres")
        // A standing pill at the top of the left edge: the card beside it lines up with its top.
        let standing = CGSize(width: 34, height: 300), card = CGSize(width: 300, height: 200)
        let upper = CGRect(x: visible.minX + PillSnap.side, y: visible.maxY - PillSnap.top - standing.height,
                           width: standing.width, height: standing.height)
        let beside = PillAttach.place(size: card, pill: upper, visible: visible)
        expectEqual(beside.side, .right)
        expectEqual(beside.frame.maxY, upper.maxY, "top edges line up")
        let mid = CGRect(x: visible.minX + PillSnap.side, y: visible.midY - 150, width: 34, height: 300)
        expectEqual(PillAttach.place(size: card, pill: mid, visible: visible).frame.midY, mid.midY)
    }

    // MARK: 7. Native settings controls

    test("an on/off setting is a switch, with no word beside it; choices keep their checkboxes") {
        for control in [SettingsControl.speakConfirms, .trainingLog, .captureOnlyLeased, .cloudConsent] {
            expectEqual(control.kind, .toggle, "\(control)")
        }
        expectEqual(SettingsControl.confirmSend.kind, .checkbox(label: "Send"))
    }

    test("the switch is a 32 x 18 track with a 14 pt knob 2 pt in") {
        expectEqual(SwitchToggle.track, CGSize(width: 32, height: 18))
        expectEqual(SwitchToggle.knob, 14)
        expectEqual(SwitchToggle.knobX(isOn: false), 2)
        expectEqual(SwitchToggle.knobX(isOn: true), 16)
        expectEqual(SwitchToggle.accessibilityValue(isOn: true), "On")
        expectEqual(SwitchToggle.accessibilityValue(isOn: false), "Off")
    }

    test("the selected segment is a raised thumb, white in light and a light glass in dark") {
        expectEqual(Palette.of(.light).thumbFill, RGBA.white)
        expectEqual(Palette.of(.dark).thumbFill, RGBA(255, 255, 255, 0.14))
    }

    test("the threshold shows as a percent") {
        expectEqual(ThresholdSlider.label(0.45), "45%")
        expectEqual(ThresholdSlider.label(1), "100%")
        expectEqual(ThresholdSlider.label(0.05), "5%")
    }

    // MARK: 8. Setup reads as a checklist, not a debug list

    test("each setup row shows its state as a symbol") {
        var s = SetupState()
        func status(_ item: SetupItem) -> SetupStatus { SetupStatus.of(rows(s).first { $0.item == item }!) }
        expectEqual(status(.microphone), .pending)
        expectEqual(status(.cuaDriver), .checking, "no report yet")
        expectEqual(SetupStatus.pending.symbol, "circle")
        expectEqual(SetupStatus.done.symbol, "checkmark.circle.fill")
        expectEqual(SetupStatus.fix.symbol, "exclamationmark.circle.fill")
        _ = reduce(&s, .grantTapped(.inputMonitoring))
        expectEqual(status(.inputMonitoring), .waiting)
        s.perms = PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true, screenRecording: true)
        expectEqual(status(.microphone), .done)
        _ = reduce(&s, .link(up: false, nowNs: 1))
        expectEqual(status(.cuaDriver), .fix)
    }

    test("setup speaks plainly: Allow, Background control, no ticking note") {
        // The permission rows' why lines stay docs/onboarding.md's, word for word (SetupTests).
        expectEqual(SetupCopy.grant, "Allow…")
        expectEqual(SetupCopy.title(.cuaDriver), "Background control")
        expect(!SetupCopy.cuaFallback.contains("cua-driver"), SetupCopy.cuaFallback)
        expectEqual(SetupCopy.footer(SetupState()), nil, "no ticking note while there is nothing to say")
    }

    // MARK: 4. Badges on the target

    test("a badge sits on the target's rounded corner, not its empty bounding-box corner") {
        let target = CGRect(x: 420, y: 180, width: 120, height: 28)
        let badge = OverlayLayout.badgeFrame(for: target)
        expectEqual(CGPoint(x: badge.midX, y: badge.midY), CGPoint(x: 422, y: 182))
    }

    // MARK: 5. The arrow

    test("the arrow leaves the note's edge and stops 6 pt short of the field") {
        let field = CGRect(x: 26, y: 56, width: 207, height: 44)
        let canvas = CGRect(x: 0, y: 0, width: 540, height: 142)
        let l = ArrowNoteMark.layout(target: field, text: "Paste the invoice number from the email here", screen: canvas)
        expectEqual(ArrowNoteMark.arrowGap, 6)
        expectEqual(l.from, CGPoint(x: l.card.minX, y: field.midY), "no gap at the card")
        expectEqual(l.to, CGPoint(x: field.maxX + 6, y: field.midY))
    }

    test("the arrow bows gently, at most 14 pt, with a small head") {
        let short = Leader(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 56, y: 0))
        expectEqual(Double(hypot(short.control.x - 28, short.control.y)), 56 * 0.2, accuracy: 0.001)
        let long = Leader(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 300, y: 0))
        expectEqual(Double(hypot(long.control.x - 150, long.control.y)), 14, accuracy: 0.001)
        let head = LeaderHead(leader: short, progress: 1)
        expectEqual(head.length, 9)
        expectEqual(head.width, 8)
    }

    test("the note card is padded 8 by 12 with a 12 pt corner, like every overlay card") {
        expectEqual(NoteCard.padding, EdgeInsets(top: 8, leading: 12, bottom: 8, trailing: 12))
        expectEqual(NoteCard.cornerRadius, 12)
        expectEqual(QuestionCard.cornerRadius, 12)
        expectEqual(OptionsCard.cornerRadius, 12)
        expectEqual(ConfirmCard.cornerRadius, 12)
        expectEqual(StuckCard.cornerRadius, 12)
    }

    // MARK: 11. The panel

    test("an agent card hangs its words at 24 pt: app name, title, steps and options share one edge") {
        expectEqual(PanelMetrics.textIndent, 24)
        expectEqual(PanelMetrics.glyphColumn, 16)
        expectEqual(PanelMetrics.glyphColumn + PanelMetrics.glyphGap, PanelMetrics.textIndent, "a step's words")
        // The initial is as wide as the glyph column, so the app name's hover inset lands it on the same edge.
        expectEqual(PanelMetrics.glyphColumn + PanelMetrics.nameGap + PanelMetrics.nameInset, PanelMetrics.textIndent)
    }

    test("header icon buttons are 24 pt circles, as tall as the panel's word buttons") {
        expectEqual(PanelMetrics.iconButton, 24)
        expectEqual(PanelMetrics.iconRadius, PanelMetrics.iconButton / 2)
        expectEqual(SmallButton(title: "Stop", action: {}).height, 24)
    }

    test("the readout leads with a symbol that says what kind of message it is") {
        let result = PanelReadout(BarState(kind: .waiting, text: "I saved the revised schedule."))!
        let working = PanelReadout(BarState(kind: .acting, text: "Opening Safari"))!
        let confirm = PanelReadout(BarState(kind: .confirm, text: "Sending in 3 s",
                                            agents: [AgentDot(agent: "A", state: .confirm)], countdownMs: 3000))!
        expectEqual(Callout.of(result), .result)
        expectEqual(Callout.of(PanelSamples.idleReply!), .question)
        expectEqual(Callout.of(PanelSamples.issue!), .warning)
        expectEqual(Callout.of(confirm), .warning)
        expectEqual(Callout.of(working), .working)
        expectEqual(Callout.result.symbol, "checkmark.circle.fill")
        expectEqual(Callout.question.symbol, "questionmark.circle.fill")
        expectEqual(Callout.warning.symbol, "exclamationmark.triangle.fill")
        expect(Callout.working.symbol == nil, "a spinner, not a symbol")
        expectEqual(Callout.size, 13)
        expectEqual(Callout.size + Callout.gap, 20, "the words indent 20")
    }

    // MARK: 9. One type ramp

    test("the app's words come from one ramp: caption 11, footnote 12, body 13, title 17") {
        expectEqual(Ramp.caption, 11)
        expectEqual(Ramp.footnote, 12)
        expectEqual(Ramp.body, 13)
        expectEqual(Ramp.title, 17)
    }

    test("the panel's label reads You said, in sentence case") {
        expectEqual(PanelText.youSaid, "You said")
    }

    // MARK: Copy

    test("the stuck card's button says who points: I'll point, still sent as show_me") {
        expectEqual(OverlayCopy.showMe, "I'll point")
        expectEqual(OverlayActions.stuck(agent: "A", reply: .showMe), .uiStuck(agent: "A", reply: .showMe))
    }
}
