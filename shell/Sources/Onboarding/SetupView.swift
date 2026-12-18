import SwiftUI

// The setup window's content (Task 43): one card per row with a status dot, why it is needed and its
// button, and a footer with Relaunch and Done. It draws a SetupState and reports button presses as
// SetupEvents; it checks and asks nothing itself. The look follows the panel and settings (PDF pages
// 4–5), in the glass tokens: glass behind, field-filled cards, the accent for done, amber for waiting.

enum SetupActions {
    /// The event behind a row's button (`alt`: its second button). nil when the row has no such button.
    static func event(_ row: SetupRow, alt: Bool) -> SetupEvent? {
        guard let title = alt ? row.altButton : row.button else { return nil }
        switch title {
        case SetupCopy.grant, SetupCopy.openSettings: return .grantTapped(row.item)
        case SetupCopy.checkAgain: return .checkAgainTapped
        case ConsentCopy.useClaude: return .consentTapped(cloud: true)
        case ConsentCopy.stayLocal: return .consentTapped(cloud: false)
        default: return nil
        }
    }

    /// The setup window's view of a settings snapshot (flattened keys). nil before the first snapshot.
    static func settingsEvent(_ settings: [String: JSONValue]) -> SetupEvent? {
        guard let consent = settings["privacy.cloud_consent"]?.boolValue else { return nil }
        return .settings(cloudConsent: consent, asked: settings["privacy.cloud_consent_asked"]?.boolValue ?? false)
    }

    /// After setup was completed once, a permission that is off again is named on the bar instead of
    /// reopening the window. Not asked yet (the mic before its first use) is not "off".
    static func missingNote(_ perms: PermissionSnapshot) -> BarState? {
        let off: [(Bool, SetupItem)] = [
            (perms.mic == .denied, .microphone),
            (!perms.accessibility, .accessibility),
            (!perms.inputMonitoring, .inputMonitoring),
            (!perms.screenRecording, .screenRecording),
        ]
        guard let item = off.first(where: { $0.0 })?.1 else { return nil }
        return offNote(item)
    }

    /// The one row whose button is primary: the first permission still to allow. Check again and the
    /// cloud question never are.
    static func primaryItem(_ rows: [SetupRow]) -> SetupItem? {
        rows.first { $0.button == SetupCopy.grant || $0.button == SetupCopy.openSettings }?.item
    }

    /// "<Permission> is off / Open Setup… in the Wingsuit menu", for the bar.
    static func offNote(_ item: SetupItem) -> BarState {
        BarState(kind: .waiting, text: "\(SetupCopy.title(item)) is off", detail: "Open Setup… in the Wingsuit menu")
    }
}

extension SetupDot {
    var color: Color {
        switch self {
        case .green: return Accent.solid.color
        case .amber: return Theme.amber
        case .red: return SetupView.red
        case .gray: return Theme.secondary.opacity(0.55)
        }
    }
}

struct SetupView: View {
    var state: SetupState
    var onEvent: (SetupEvent) -> Void = { _ in }

    static let size = CGSize(width: 520, height: 600)
    /// A row that needs fixing: red words that hold 4.5:1 on the glass.
    static let red = Theme.errorInk

    @Environment(\.snapshot) private var snapshot

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // ImageRenderer can't draw a ScrollView: snapshots lay the list out flat.
            if snapshot {
                list
            } else {
                ScrollView { list }
            }
            Rectangle().fill(Theme.fieldBorder).frame(height: 1)
            footer
        }
        .frame(width: SetupView.size.width, height: snapshot ? nil : SetupView.size.height)
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(SetupCopy.heading).font(.system(size: 17, weight: .semibold)).foregroundStyle(Theme.text)
            Text(SetupCopy.intro).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 3)
                .padding(.bottom, SetupCopy.notice(state) == nil ? 14 : 6)
            if let notice = SetupCopy.notice(state) {
                Text(notice).font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 14)
            }
            VStack(spacing: 6) {
                ForEach(rows(state), id: \.item) { row in
                    SetupRowView(row: row, primary: row.item == SetupActions.primaryItem(rows(state)),
                                 onEvent: onEvent)
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 18)
        .padding(.bottom, 14)
    }

    private var footer: some View {
        HStack(spacing: 8) {
            Text(footerNote).font(.system(size: 12.5)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            if relaunchOffered(state) {
                PillButton.secondary(SetupCopy.relaunch) { onEvent(.relaunchTapped) }
            }
            if allRequiredGreen(state) {
                PillButton.primary(SetupCopy.done) { onEvent(.doneTapped) }
            }
        }
        .padding(.horizontal, 20)
        .frame(height: 56)
    }

    private var footerNote: String {
        if relaunchOffered(state) { return "Relaunch once, after the last grant." }
        if allRequiredGreen(state) { return "All set. Setup stays in the menu as Setup…" }
        return "Checks again every second."
    }
}

private struct SetupRowView: View {
    var row: SetupRow
    /// The window's one primary: the first permission still to allow.
    var primary = false
    var onEvent: (SetupEvent) -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 11) {
            Circle().fill(row.dot.color).frame(width: 9, height: 9).padding(.top, 4)
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title).font(.system(size: 13.5, weight: .semibold)).foregroundStyle(Theme.text)
                Text(sentence(row.why)).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if let detail = row.detail {
                    Text(detail).font(.system(size: 12, weight: .medium)).foregroundStyle(detailInk)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if row.button != nil || row.altButton != nil {
                VStack(alignment: .trailing, spacing: 6) {
                    button(alt: false)
                    button(alt: true)
                }
            }
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 11, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }

    @ViewBuilder
    private func button(alt: Bool) -> some View {
        if let title = alt ? row.altButton : row.button, let event = SetupActions.event(row, alt: alt) {
            if primary && !alt {
                PillButton.primary(title) { onEvent(event) }
            } else {
                PillButton.secondary(title) { onEvent(event) }
            }
        }
    }

    private var detailInk: Color {
        switch row.dot {
        case .red: return SetupView.red
        case .amber: return Theme.amber
        case .green: return Theme.accentInk
        case .gray: return Theme.secondary
        }
    }

    /// The doc's why lines start lower case and have no stop; on a card they read as a sentence.
    private func sentence(_ s: String) -> String {
        guard let first = s.first else { return s }
        return first.uppercased() + s.dropFirst() + (s.hasSuffix(".") ? "" : ".")
    }
}
