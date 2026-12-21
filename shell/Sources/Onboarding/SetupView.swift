import SwiftUI

// Start the optional download and grant access in parallel. Only an explicit button
// press can request access. Progress and silent checks never bring this window forward.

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
        // Follow Setup order and leave a first microphone request to the user's action.
        SetupItem.allCases.first {
            SetupPanes.permissions[$0] != nil && !perms.allows($0) && ($0 != .microphone || perms.mic == .denied)
        }.map(offNote)
    }

    /// The one row whose button is primary: the first permission still to allow. Check again and the
    /// cloud question never are.
    static func primaryItem(_ rows: [SetupRow]) -> SetupItem? {
        rows.first { $0.button == SetupCopy.grant || $0.button == SetupCopy.openSettings }?.item
    }

    /// Match only Wingsuit's own permission notices, never a normal agent reply.
    static func permission(for bar: BarState) -> SetupItem? {
        // Most bar updates carry activity, not a warning.
        guard bar.kind == .waiting, bar.detail != nil else { return nil }
        return SetupPanes.permissions.keys.first { offNote($0) == bar }
    }

    /// Keep the action useful even when the compact bar cuts off the detail.
    static func offNote(_ item: SetupItem) -> BarState {
        BarState(kind: .waiting, text: "\(SetupCopy.title(item)) access is off",
                 detail: "Allow Wingsuit \(SetupCopy.why(item)).")
    }
}

/// A row's state as a symbol on its title's line: to do, waiting on you, done, to fix, or being checked.
enum SetupStatus: Equatable {
    case pending, waiting, done, fix, checking

    static func of(_ row: SetupRow) -> SetupStatus {
        switch row.dot {
        case .green: return .done
        case .amber: return .waiting
        case .red: return .fix
        case .gray: return row.detail == SetupCopy.checking ? .checking : .pending
        }
    }

    /// The SF Symbol; checking draws a spinner instead.
    var symbol: String {
        switch self {
        case .pending, .checking: return "circle"
        case .waiting: return "ellipsis.circle.fill"
        case .done: return "checkmark.circle.fill"
        case .fix: return "exclamationmark.circle.fill"
        }
    }

    var ink: Color {
        switch self {
        case .pending, .checking: return Theme.secondary
        case .waiting: return Theme.amberInk
        case .done: return Theme.accentInk
        case .fix: return Theme.errorInk
        }
    }
}

/// Guide first launch through permissions and model setup.
struct SetupView: View {
    var state: SetupState
    @ObservedObject var local = LocalModels.shared
    /// Both checklists must let the model installer finish.
    @ObservedObject var kev = KevModel.shared
    var onEvent: (SetupEvent) -> Void = { _ in }

    static let size = CGSize(width: 520, height: 600)
    /// A row that needs fixing: red words that hold 4.5:1 on the glass.
    static let red = Theme.errorInk

    @Environment(\.snapshot) private var snapshot

    static func statusLabel(_ status: SetupStatus) -> String {
        switch status {
        case .pending: return "To do"
        case .waiting: return "Waiting for you"
        case .done: return "Done"
        case .fix: return "Needs a fix"
        case .checking: return "Checking"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // ImageRenderer can't draw a ScrollView: snapshots lay the list out flat.
            if snapshot {
                list
            } else {
                ScrollView { list }
            }
            if SetupCopy.footer(state) != nil {
                Rectangle().fill(Theme.fieldBorder).frame(height: 1)
                footer
            }
        }
        .frame(width: SetupView.size.width, height: snapshot ? nil : SetupView.size.height)
    }

    private var checklist: SetupChecklist { SetupChecklist(state) }

    private var installing: Bool { local.downloading || kev.busy }

    private var headline: String {
        if checklist.showRelaunch && !installing { return "One last restart" }
        if allRequiredGreen(state) { return "You’re ready to go" }
        return state.completed ? "Set up Wingsuit" : "Welcome to Wingsuit"
    }

    private var guidance: String {
        switch local.phase {
        case .missing: return "Start the download, then allow access while it runs."
        case .pulling:
            return checklist.granted == checklist.permissions.count
                ? "Access is set. Keep Wingsuit open until the download finishes."
                : "Allow access while the model downloads. If asked to quit, choose Later."
        case .failed: return "Try the download again or choose another model."
        default:
            if checklist.showRelaunch { return "Some changes take effect when Wingsuit reopens." }
            if allRequiredGreen(state) { return "Find Wingsuit in the menu bar whenever you need it." }
            return "Choose Allow for each permission, then follow the Mac prompts."
        }
    }

    /// Keep required access and model downloads together in the checklist.
    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                AppIcon.Tile(side: 48).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(headline).font(.system(size: 19, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(guidance).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }.padding(.bottom, 14)
            if let notice = SetupCopy.notice(state) {
                Text(notice).font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
                    .fixedSize(horizontal: false, vertical: true).padding(.bottom, 12)
            }
            VStack(spacing: 8) {
                LocalModelCard(local: local, setup: true)
                KevCard(kev: kev)
            }
            HStack {
                Text("Mac permissions").font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text)
                Spacer()
                Text("\(checklist.granted) of \(checklist.permissions.count) allowed")
                    .font(.system(size: 12).monospacedDigit()).foregroundStyle(Theme.secondary)
            }.padding(.top, local.phase == .hidden && kev.phase == .hidden ? 0 : 16).padding(.bottom, 7)
            VStack(spacing: 0) {
                ForEach(checklist.permissions, id: \.item) { row in
                    if row.item != .microphone {
                        Rectangle().fill(Theme.fieldBorder).frame(height: 1).padding(.leading, 37)
                    }
                    SetupRowView(row: row, primary: row.item == checklist.next && !needsDownload, onEvent: onEvent)
                }
            }
            .background(RoundedRectangle(cornerRadius: 12).fill(Theme.fieldFill))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            ForEach(checklist.extras, id: \.item) { row in
                SetupRowView(row: row, onEvent: onEvent)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Theme.fieldFill)).padding(.top, 8)
            }
            Text("Wingsuit can send messages, make purchases and delete files immediately. Press Esc twice to stop pending work.")
                .font(.system(size: 12)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true).padding(.top, 13)
        }
        .padding(.horizontal, 20)
        .padding(.top, 14)
        .padding(.bottom, 14)
    }

    private var needsDownload: Bool {
        if case .missing = local.phase { return true }
        return false
    }

    /// Keep the completion controls available below the scrollable list.
    private var footer: some View {
        HStack(spacing: 8) {
            Text(installing && checklist.showRelaunch ? "Wait for the download before relaunching." : SetupCopy.footer(state) ?? "")
                .font(.system(size: 12)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            if checklist.showRelaunch {
                PillButton.primary(SetupCopy.relaunch) { onEvent(.relaunchTapped) }
                    .disabled(installing).opacity(installing ? 0.5 : 1)
            } else if allRequiredGreen(state) {
                PillButton.primary(SetupCopy.done) { onEvent(.doneTapped) }
            }
        }
        .padding(.horizontal, 20)
        .frame(height: 56)
    }
}

/// Setup and Privacy share the same status, explanation and grant action.
struct SetupRowView: View {
    /// Only Privacy offers a way to review an existing grant.
    var manage: (() -> Void)? = nil
    var row: SetupRow
    /// The window's one primary: the first permission still to allow.
    var primary = false
    var onEvent: (SetupEvent) -> Void

    /// Pair each permission with its current status and next action.
    var body: some View {
        let status = SetupStatus.of(row)
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Group {
                if status == .checking {
                    Spinner().frame(width: 10, height: 10).frame(width: 14, height: 14)
                } else {
                    Image(systemName: status.symbol).font(.system(size: 14)).foregroundStyle(status.ink)
                        .frame(width: 14, height: 14)
                }
            }
            .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4.5 }
            .accessibilityLabel(Text(SetupView.statusLabel(status)))
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(row.title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    // A written status keeps Privacy readable without color.
                    if manage != nil {
                        Text(row.dot == .green ? "On" : "Off").font(.system(size: 11, weight: .medium))
                            .foregroundStyle(row.dot == .green ? Theme.accentInk : Theme.secondary)
                    }
                }
                Text(sentence(row.why)).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if let detail = row.detail, detail != SetupCopy.relaunchHint {
                    Text(detail).font(.system(size: 12, weight: .medium)).foregroundStyle(detailInk)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            // Granted rows have no setup action.
            if let manage, row.dot == .green {
                PillButton.secondary("Manage", action: manage)
            // Pending rows keep Setup’s original buttons.
            } else if row.button != nil || row.altButton != nil {
                VStack(alignment: .trailing, spacing: 6) {
                    button(alt: false)
                    button(alt: true)
                }
            }
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 10)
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
        case .amber: return Theme.amberInk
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
