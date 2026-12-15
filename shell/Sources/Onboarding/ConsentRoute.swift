import Foundation

/// Who shows the pending cloud-consent request, and when it comes back. Pure: AppController feeds it
/// what happened and runs the effects.
///
/// - While the setup window is open, it holds the question (its Claude row) and the bar's card is
///   hidden. Otherwise the card shows it.
/// - Setup closing (its close button or Done) with the question unanswered brings the card back.
/// - A settings snapshot that carries an answer ends the question, card and all, as in SetupState.
/// - Every opening hands the window the current settings, then an answer given on the card that the
///   core's settings don't carry yet, then the pending question, so it never shows a stale row whose
///   Stay local could withdraw a consent just given.
struct ConsentRoute {
    enum Effect: Equatable {
        case showCard(String)
        case hideCard
        case feedSetup(SetupEvent)
    }

    /// The question waiting for an answer.
    private(set) var pending: String?
    private(set) var setupOpen = false
    /// What the card shows now.
    private var onCard: String?
    /// The latest answer, until a settings snapshot carries it (`privacy.cloud_consent_asked`).
    private var answer: Bool?

    /// A `consent.request` arrived.
    mutating func requested(_ text: String) -> [Effect] {
        pending = text
        answer = nil
        if setupOpen { return [.feedSetup(.consentRequested(text))] }
        return showCard()
    }

    /// The user answered, on the card or in the window.
    mutating func answered(cloud: Bool) -> [Effect] {
        pending = nil
        answer = cloud
        var out = hideCard()
        if setupOpen { out.append(.feedSetup(.consentAnswered(cloud))) }
        return out
    }

    /// A settings snapshot, as the setup window reads it.
    mutating func settings(_ event: SetupEvent) -> [Effect] {
        var out: [Effect] = []
        // The core has the answer now, wherever it was given: nothing is waiting any more.
        if case .settings(_, asked: true) = event {
            answer = nil
            pending = nil
            out = hideCard()
        }
        if setupOpen { out.append(.feedSetup(event)) }
        return out
    }

    /// Setup… (or first launch) is about to present the window.
    mutating func setupOpened(settings: SetupEvent?) -> [Effect] {
        setupOpen = true
        var out: [Effect] = []
        if let settings { out += self.settings(settings) }
        if let answer { out.append(.feedSetup(.consentAnswered(answer))) }
        if let pending {
            out += hideCard()
            out.append(.feedSetup(.consentRequested(pending)))
        }
        return out
    }

    /// The window closed, by its close button or Done.
    mutating func setupClosed() -> [Effect] {
        setupOpen = false
        return showCard()
    }

    private mutating func showCard() -> [Effect] {
        guard let pending, onCard != pending else { return [] }
        onCard = pending
        return [.showCard(pending)]
    }

    private mutating func hideCard() -> [Effect] {
        guard onCard != nil else { return [] }
        onCard = nil
        return [.hideCard]
    }
}
