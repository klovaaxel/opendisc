import SwiftUI

struct JoinRoundView: View {
    @Environment(AppModel.self) private var model
    @State private var roundID = ""
    @State private var joinCode = ""
    @State private var errorMessage: String?
    @State private var isJoining = false

    var body: some View {
        Form {
            Section {
                TextField("Round id", text: $roundID)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityLabel("Round id")
                TextField("Join code", text: $joinCode)
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .accessibilityLabel("Join code")
            } footer: {
                Text("If your OpenDisc user is already on the group, the round id is enough. Enter the join code when the scorekeeper added you by name only.")
            }
            if let errorMessage {
                Text(errorMessage)
                    .foregroundStyle(.red)
            }
            Button(isJoining ? "Opening…" : "Open round") {
                Task { await openOrJoin() }
            }
            .disabled(isJoining || roundID.trimmingCharacters(in: .whitespaces).isEmpty)
        }
        .navigationTitle("Join or open a round")
    }

    private func openOrJoin() async {
        isJoining = true
        defer { isJoining = false }
        errorMessage = nil
        do {
            let round = try await model.openOrJoinRound(
                roundID: roundID.trimmingCharacters(in: .whitespacesAndNewlines),
                joinCode: joinCode.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
            )
            await model.openRound(round.roundID)
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
