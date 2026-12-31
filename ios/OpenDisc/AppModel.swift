import Foundation
import Observation

enum AppRoute: Hashable {
    case setup
    case join
    case round(String)
}

@MainActor
@Observable
final class AppModel {
    var sessionToken: String?
    var userID: String?
    var isRestoring = true
    var authError: String?
    var homeError: String?
    var courses: [Course] = []
    var liveRounds: [Round] = []
    var lastRound: Round?
    var currentRound: Round?
    var currentCard: Card?
    var displayedCard: Card?
    var pendingSaves: [PendingHoleSave] = []
    var saveBanner: String?
    var isOfflineCard = false
    var path: [AppRoute] = []

    private let api: APIClient
    private let cache: RoundCache
    private let authKit = AuthKitClient()
    private var eventsTask: Task<Void, Never>?
    private var cachedState: CachedRoundState

    init(api: APIClient = APIClient(), cache: RoundCache = RoundCache()) {
        self.api = api
        self.cache = cache
        self.cachedState = cache.load()
        self.pendingSaves = cachedState.pendingSaves
        if let lastID = cachedState.lastRoundID {
            self.lastRound = cachedState.rounds[lastID]
            self.currentCard = cachedState.cards[lastID]
        }
    }

    var isSignedIn: Bool { sessionToken != nil && userID != nil }

    var isScorekeeper: Bool {
        guard let userID, let round = currentRound else { return false }
        return round.scorekeeperUserID == userID
    }

    func restore() async {
        isRestoring = true
        defer { isRestoring = false }
        if let debugSession = AppConfig.debugSession {
            sessionToken = debugSession
            userID = AppConfig.debugUserID ?? "debug-user"
            try? KeychainStore.saveSession(debugSession, userID: userID ?? "debug-user")
            await refreshHome()
            return
        }
        guard let stored = KeychainStore.loadSession() else {
            return
        }
        do {
            let session = try await api.currentSession(sessionToken: stored.session)
            sessionToken = stored.session
            userID = session.userID
            await refreshHome()
        } catch APIError.unauthorized {
            KeychainStore.clear()
        } catch {
            sessionToken = stored.session
            userID = stored.userID
            homeError = "Showing the last saved round. The API could not be reached."
            applyCachedHome()
        }
    }

    func signIn() async {
        authError = nil
        do {
            let tokens = try await authKit.signIn()
            let login = try await api.login(accessToken: tokens.accessToken)
            try KeychainStore.saveSession(login.session, userID: login.userID)
            sessionToken = login.session
            userID = login.userID
            await refreshHome()
        } catch {
            authError = error.localizedDescription
        }
    }

    func signOut() async {
        eventsTask?.cancel()
        if let sessionToken {
            try? await api.logout(sessionToken: sessionToken)
        }
        KeychainStore.clear()
        cache.clear()
        cachedState = CachedRoundState(lastRoundID: nil, rounds: [:], cards: [:], pendingSaves: [])
        sessionToken = nil
        userID = nil
        liveRounds = []
        lastRound = nil
        currentRound = nil
        currentCard = nil
        displayedCard = nil
        pendingSaves = []
        path = []
    }

    func refreshHome() async {
        guard let sessionToken else { return }
        homeError = nil
        do {
            courses = try await api.listCourses(sessionToken: sessionToken)
            if let listed = try await api.listRounds(sessionToken: sessionToken) {
                liveRounds = listed
                for round in listed {
                    remember(round: round)
                }
                if lastRound == nil {
                    lastRound = listed.first
                }
            } else {
                liveRounds = []
                await restoreLastRoundIfNeeded()
            }
        } catch APIError.unauthorized {
            await signOut()
        } catch {
            homeError = error.localizedDescription
            applyCachedHome()
        }
    }

    func openOrJoinRound(roundID: String, joinCode: String) async throws -> Round {
        guard let sessionToken else { throw APIError.unauthorized }
        do {
            let round = try await api.getRound(sessionToken: sessionToken, roundID: roundID)
            remember(round: round)
            lastRound = round
            return round
        } catch APIError.notFound {
            let trimmedCode = joinCode.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmedCode.isEmpty {
                throw APIError.message("This round is not linked to your account. Enter the join code.")
            }
            return try await joinRound(roundID: roundID, joinCode: trimmedCode)
        }
    }

    func joinRound(roundID: String, joinCode: String) async throws -> Round {
        guard let sessionToken else { throw APIError.unauthorized }
        let round = try await api.joinRound(
            sessionToken: sessionToken,
            roundID: roundID,
            joinCode: joinCode,
            idempotencyKey: UUID().uuidString
        )
        remember(round: round)
        lastRound = round
        return round
    }

    func createAndOpenRound(courseID: String, layoutID: String) async throws -> Round {
        guard let sessionToken else { throw APIError.unauthorized }
        let round = try await api.createRound(
            sessionToken: sessionToken,
            courseID: courseID,
            layoutID: layoutID,
            idempotencyKey: UUID().uuidString
        )
        remember(round: round)
        currentRound = round
        lastRound = round
        return round
    }

    func saveSetup(roundID: String, setup: SetupWrite) async throws -> Round {
        guard let sessionToken else { throw APIError.unauthorized }
        let round = try await api.setSetup(
            sessionToken: sessionToken,
            roundID: roundID,
            setup: setup,
            idempotencyKey: UUID().uuidString
        )
        remember(round: round)
        currentRound = round
        return round
    }

    func saveGroup(roundID: String, players: [GroupPlayerWrite]) async throws -> Round {
        guard let sessionToken else { throw APIError.unauthorized }
        let round = try await api.replaceGroup(
            sessionToken: sessionToken,
            roundID: roundID,
            players: players,
            idempotencyKey: UUID().uuidString
        )
        remember(round: round)
        currentRound = round
        return round
    }

    func startCurrentRound() async throws -> Round {
        guard let sessionToken, let roundID = currentRound?.roundID else { throw APIError.unauthorized }
        let round = try await api.startRound(
            sessionToken: sessionToken,
            roundID: roundID,
            idempotencyKey: UUID().uuidString
        )
        remember(round: round)
        currentRound = round
        return round
    }

    func openRound(_ roundID: String) async {
        path = [.round(roundID)]
        await loadRound(roundID)
    }

    func loadRound(_ roundID: String) async {
        guard let sessionToken else { return }
        if let cachedRound = cachedState.rounds[roundID] {
            currentRound = cachedRound
        }
        if let cachedCard = cachedState.cards[roundID] {
            currentCard = cachedCard
            displayedCard = applyPending(to: cachedCard)
        }
        do {
            let round = try await api.getRound(sessionToken: sessionToken, roundID: roundID)
            remember(round: round)
            currentRound = round
            lastRound = round
            if round.status != .setup {
                await refreshCard(roundID: roundID)
                startEvents(roundID: roundID)
                await retryPendingSaves()
            }
            isOfflineCard = false
        } catch APIError.unauthorized {
            await signOut()
        } catch {
            if currentCard != nil {
                isOfflineCard = true
                saveBanner = "Showing the last saved card."
            } else {
                homeError = error.localizedDescription
            }
        }
    }

    func refreshCard(roundID: String) async {
        guard let sessionToken else { return }
        do {
            if let card = try await api.getCard(
                sessionToken: sessionToken,
                roundID: roundID,
                ifNoneMatch: currentCard?.revision
            ) {
                remember(card: card)
                currentCard = card
                displayedCard = applyPending(to: card)
                isOfflineCard = false
            }
        } catch APIError.unauthorized {
            await signOut()
        } catch {
            if currentCard != nil {
                isOfflineCard = true
            }
        }
    }

    func saveHole(holeNumber: Int, scores: [HoleScore]) async {
        guard let sessionToken, let round = currentRound, let card = currentCard else { return }
        let pending = PendingHoleSave(
            id: UUID().uuidString,
            roundID: round.roundID,
            holeNumber: holeNumber,
            scores: scores,
            ifMatch: card.revision,
            status: .pending,
            errorMessage: nil
        )
        pendingSaves.removeAll { $0.roundID == round.roundID && $0.holeNumber == holeNumber }
        pendingSaves.append(pending)
        persistPending()
        displayedCard = applyPending(to: card)
        saveBanner = "Saving hole \(holeNumber)…"
        await sendPending(pending, sessionToken: sessionToken)
    }

    func retryFailedSaves() async {
        await retryPendingSaves()
    }

    func stopEvents() {
        eventsTask?.cancel()
        eventsTask = nil
    }

    private func sendPending(_ pending: PendingHoleSave, sessionToken: String) async {
        do {
            let card = try await api.saveHole(
                sessionToken: sessionToken,
                roundID: pending.roundID,
                holeNumber: pending.holeNumber,
                scores: pending.scores,
                ifMatch: pending.ifMatch,
                idempotencyKey: pending.id
            )
            pendingSaves.removeAll { $0.id == pending.id }
            persistPending()
            remember(card: card)
            currentCard = card
            displayedCard = applyPending(to: card)
            saveBanner = nil
            if let round = try? await api.getRound(sessionToken: sessionToken, roundID: pending.roundID) {
                remember(round: round)
                currentRound = round
            }
        } catch APIError.staleCard(let serverCard, let detail) {
            if let serverCard {
                remember(card: serverCard)
                currentCard = serverCard
            } else {
                await refreshCard(roundID: pending.roundID)
            }
            markFailed(pending, message: detail)
            displayedCard = currentCard
            saveBanner = "Save failed. The card changed. Check the numbers and save again."
        } catch {
            markFailed(pending, message: error.localizedDescription)
            if let currentCard {
                displayedCard = applyPending(to: currentCard)
            }
            saveBanner = "Save failed. \(error.localizedDescription)"
        }
    }

    private func retryPendingSaves() async {
        guard let sessionToken else { return }
        let outstanding = pendingSaves.filter { $0.status == .pending || $0.status == .failed }
        for pending in outstanding {
            var retry = pending
            retry.status = .pending
            retry.ifMatch = currentCard?.revision ?? pending.ifMatch
            await sendPending(retry, sessionToken: sessionToken)
        }
    }

    private func markFailed(_ pending: PendingHoleSave, message: String) {
        if let index = pendingSaves.firstIndex(where: { $0.id == pending.id }) {
            pendingSaves[index].status = .failed
            pendingSaves[index].errorMessage = message
        } else {
            var failed = pending
            failed.status = .failed
            failed.errorMessage = message
            pendingSaves.append(failed)
        }
        persistPending()
    }

    private func startEvents(roundID: String) {
        eventsTask?.cancel()
        guard let sessionToken else { return }
        eventsTask = Task { [weak self] in
            guard let self else { return }
            while !Task.isCancelled {
                do {
                    for try await notice in self.api.events(sessionToken: sessionToken, roundID: roundID) {
                        if notice.revision != self.currentCard?.revision {
                            await self.refreshCard(roundID: roundID)
                        }
                    }
                } catch {
                    if Task.isCancelled { break }
                }
                try? await Task.sleep(for: .seconds(2))
                await self.refreshCard(roundID: roundID)
            }
        }
    }

    private func restoreLastRoundIfNeeded() async {
        guard let sessionToken, let lastID = cachedState.lastRoundID else { return }
        do {
            let round = try await api.getRound(sessionToken: sessionToken, roundID: lastID)
            remember(round: round)
            lastRound = round
        } catch APIError.notFound {
            lastRound = cachedState.rounds[lastID]
        } catch {
            lastRound = cachedState.rounds[lastID]
        }
    }

    private func applyCachedHome() {
        if let lastID = cachedState.lastRoundID {
            lastRound = cachedState.rounds[lastID]
        }
    }

    private func remember(round: Round) {
        cachedState.rounds[round.roundID] = round
        cachedState.lastRoundID = round.roundID
        cache.save(cachedState)
    }

    private func remember(card: Card) {
        cachedState.cards[card.roundID] = card
        cachedState.lastRoundID = card.roundID
        cache.save(cachedState)
    }

    private func persistPending() {
        cachedState.pendingSaves = pendingSaves
        cache.save(cachedState)
    }

    private func applyPending(to card: Card) -> Card {
        pendingSaves
            .filter { $0.roundID == card.roundID }
            .reduce(card) { partial, pending in
                partial.applyingPendingSave(holeNumber: pending.holeNumber, scores: pending.scores)
            }
    }
}
