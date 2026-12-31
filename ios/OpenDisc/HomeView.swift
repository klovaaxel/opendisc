import SwiftUI

struct HomeView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        List {
            if let homeError = model.homeError {
                Text(homeError)
                    .foregroundStyle(.red)
                    .accessibilityLabel("Home error. \(homeError)")
            }
            Section {
                Button("Start a round") {
                    model.path.append(.setup)
                }
                .accessibilityHint("Choose a course, group, and rules.")
                Button("Join or open a round") {
                    model.path.append(.join)
                }
                .accessibilityHint("Enter a round id. Add the join code if you were added by name.")
            }
            if !model.liveRounds.isEmpty {
                Section("Live rounds") {
                    ForEach(model.liveRounds) { round in
                        Button {
                            Task { await model.openRound(round.roundID) }
                        } label: {
                            roundRow(round)
                        }
                    }
                }
            } else if let lastRound = model.lastRound {
                Section("Last round on this iPhone") {
                    Button {
                        Task { await model.openRound(lastRound.roundID) }
                    } label: {
                        roundRow(lastRound)
                    }
                    Text("The server cannot list live rounds yet. This iPhone remembers the last round you opened.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            Section {
                Button("Log out", role: .destructive) {
                    Task { await model.signOut() }
                }
            }
        }
        .navigationTitle("OpenDisc")
        .refreshable {
            await model.refreshHome()
        }
        .task {
            await model.refreshHome()
        }
    }

    private func roundRow(_ round: Round) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(round.status == .setup ? "Round in setup" : "Round in progress")
                .font(.headline)
            Text(round.roundID)
                .font(.footnote.monospaced())
                .foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
    }
}
