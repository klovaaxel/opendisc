import SwiftUI

struct RoundPlayView: View {
    @Environment(AppModel.self) private var model
    let roundID: String
    @State private var holeNumber = 1
    @State private var strokes: [String: String] = [:]
    @State private var showTotals = false

    var body: some View {
        Group {
            if let round = model.currentRound, round.roundID == roundID {
                if round.status == .setup {
                    setupResume(round)
                } else if showTotals || cardComplete {
                    totalsView
                } else if model.isScorekeeper {
                    scoringView
                } else {
                    cardView
                }
            } else {
                ProgressView("Opening round…")
            }
        }
        .navigationTitle(navigationTitle)
        .task {
            await model.loadRound(roundID)
            syncHoleFromCard()
        }
        .onDisappear {
            model.stopEvents()
        }
        .refreshable {
            await model.loadRound(roundID)
        }
    }

    private var navigationTitle: String {
        if showTotals || cardComplete { return "Totals" }
        if model.isScorekeeper { return "Hole \(holeNumber)" }
        return "Card"
    }

    private var cardComplete: Bool {
        model.displayedCard?.allHolesSaved == true
    }

    private func setupResume(_ round: Round) -> some View {
        Form {
            Text("This round is still in setup.")
            if let joinCode = round.joinCode {
                LabeledContent("Join code", value: joinCode)
            }
            LabeledContent("Round id", value: round.roundID)
        }
    }

    private var scoringView: some View {
        Form {
            statusBanners
            if let card = model.displayedCard {
                Section("Hole \(holeNumber)") {
                    ForEach(card.players) { player in
                        HStack {
                            Text(player.displayName)
                            Spacer()
                            TextField("Score", text: binding(for: player.playerID))
                                .keyboardType(.numberPad)
                                .multilineTextAlignment(.trailing)
                                .frame(width: 72)
                                .accessibilityLabel("\(player.displayName) hole score")
                        }
                    }
                }
                Section {
                    Button("Save hole") {
                        Task { await saveCurrentHole() }
                    }
                    .disabled(!canSave)
                    if holeNumber > 1 {
                        Button("Previous hole") {
                            holeNumber -= 1
                            loadScoresForCurrentHole()
                        }
                    }
                    if holeNumber < card.holeCount {
                        Button("Next hole") {
                            holeNumber += 1
                            loadScoresForCurrentHole()
                        }
                    }
                }
                cardSection(card)
            }
        }
    }

    private var cardView: some View {
        Form {
            statusBanners
            if let card = model.displayedCard {
                cardSection(card)
            }
        }
    }

    private var totalsView: some View {
        Form {
            statusBanners
            if let card = model.displayedCard {
                Section("Round totals") {
                    ForEach(card.players.sorted(by: { $0.total < $1.total })) { player in
                        LabeledContent(player.displayName, value: "\(player.total)")
                    }
                }
                cardSection(card)
                Section {
                    Text("Finish is not on this API yet. The round stays open after the last hole.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                    if model.isScorekeeper {
                        Button("Correct a hole") {
                            showTotals = false
                            holeNumber = card.holeCount
                            loadScoresForCurrentHole()
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var statusBanners: some View {
        if let saveBanner = model.saveBanner {
            Text(saveBanner)
                .foregroundStyle(saveBanner.contains("failed") ? .red : .secondary)
                .accessibilityLabel(saveBanner)
        }
        if model.pendingSaves.contains(where: { $0.status == .failed }) {
            Button("Retry failed save") {
                Task { await model.retryFailedSaves() }
            }
        }
        if model.isOfflineCard, let updatedAt = model.currentCard?.updatedAt {
            Text("Last saved card from \(formatted(updatedAt)).")
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
    }

    private func cardSection(_ card: Card) -> some View {
        Section("Card") {
            ForEach(card.players) { player in
                LabeledContent(player.displayName, value: "\(player.total)")
            }
            ForEach(card.holes) { hole in
                VStack(alignment: .leading, spacing: 4) {
                    Text("Hole \(hole.holeNumber)")
                        .font(.headline)
                    ForEach(hole.scores, id: \.playerID) { score in
                        let name = card.players.first(where: { $0.playerID == score.playerID })?.displayName ?? "Player"
                        let value = score.strokes.map(String.init) ?? "—"
                        Text("\(name): \(value)")
                            .font(.subheadline)
                    }
                }
                .accessibilityElement(children: .combine)
            }
        }
    }

    private var canSave: Bool {
        guard let card = model.displayedCard else { return false }
        return card.players.allSatisfy { player in
            Int(strokes[player.playerID] ?? "").map { $0 >= 1 } ?? false
        }
    }

    private func binding(for playerID: String) -> Binding<String> {
        Binding(
            get: { strokes[playerID] ?? "" },
            set: { strokes[playerID] = $0 }
        )
    }

    private func saveCurrentHole() async {
        guard let card = model.displayedCard else { return }
        let scores = card.players.compactMap { player -> HoleScore? in
            guard let value = Int(strokes[player.playerID] ?? ""), value >= 1 else { return nil }
            return HoleScore(playerID: player.playerID, strokes: value)
        }
        await model.saveHole(holeNumber: holeNumber, scores: scores)
        let failed = model.pendingSaves.contains { $0.roundID == roundID && $0.holeNumber == holeNumber && $0.status == .failed }
        if failed {
            return
        }
        if model.displayedCard?.allHolesSaved == true {
            showTotals = true
        } else if holeNumber < card.holeCount {
            holeNumber += 1
            loadScoresForCurrentHole()
        }
    }

    private func syncHoleFromCard() {
        if let last = model.currentCard?.lastSavedHole {
            holeNumber = min(last + 1, model.currentCard?.holeCount ?? last + 1)
        } else {
            holeNumber = 1
        }
        loadScoresForCurrentHole()
        if model.displayedCard?.allHolesSaved == true {
            showTotals = true
        }
    }

    private func loadScoresForCurrentHole() {
        guard let card = model.displayedCard,
              let hole = card.holes.first(where: { $0.holeNumber == holeNumber })
        else { return }
        var next: [String: String] = [:]
        for score in hole.scores {
            if let strokes = score.strokes {
                next[score.playerID] = String(strokes)
            }
        }
        strokes = next
    }

    private func formatted(_ unix: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(unix)).formatted(date: .abbreviated, time: .shortened)
    }
}
