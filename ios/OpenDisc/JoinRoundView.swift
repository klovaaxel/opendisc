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
                Text("Join is the fallback when the scorekeeper added you by name only. If your OpenDisc user is already on the group, open the round from Home instead.")
            }
            if let errorMessage {
                Text(errorMessage)
                    .foregroundStyle(.red)
            }
            Button(isJoining ? "Joining…" : "Join") {
                Task { await join() }
            }
            .disabled(isJoining || roundID.trimmingCharacters(in: .whitespaces).isEmpty || joinCode.trimmingCharacters(in: .whitespaces).isEmpty)
        }
        .navigationTitle("Join a round")
    }

    private func join() async {
        isJoining = true
        defer { isJoining = false }
        errorMessage = nil
        do {
            let round = try await model.joinRound(
                roundID: roundID.trimmingCharacters(in: .whitespacesAndNewlines),
                joinCode: joinCode.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
            )
            await model.openRound(round.roundID)
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
