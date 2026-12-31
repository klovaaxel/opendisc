import SwiftUI

private struct DraftPlayer: Identifiable, Hashable {
    var id = UUID()
    var displayName: String
    var scored: Bool
    var userID: String?
}

struct SetupFlowView: View {
    @Environment(AppModel.self) private var model
    @State private var step = 0
    @State private var selectedCourseID: String?
    @State private var selectedLayoutID: String?
    @State private var players: [DraftPlayer] = []
    @State private var rules: RulesAgreement?
    @State private var twoMeterRule = false
    @State private var errorMessage: String?
    @State private var isWorking = false

    var body: some View {
        Form {
            switch step {
            case 0:
                courseStep
            case 1:
                groupStep
            case 2:
                rulesStep
            default:
                startStep
            }
            if let errorMessage {
                Text(errorMessage)
                    .foregroundStyle(.red)
            }
        }
        .navigationTitle(title)
        .task {
            if model.courses.isEmpty {
                await model.refreshHome()
            }
            if selectedCourseID == nil {
                selectedCourseID = model.courses.first?.courseID
                selectedLayoutID = model.courses.first?.layouts.first?.layoutID
            }
        }
    }

    private var title: String {
        switch step {
        case 0: return "Course"
        case 1: return "Group"
        case 2: return "Rules"
        default: return "Start"
        }
    }

    private var courseStep: some View {
        Section {
            Picker("Course", selection: $selectedCourseID) {
                ForEach(model.courses) { course in
                    Text(course.name).tag(Optional(course.courseID))
                }
            }
            .accessibilityLabel("Course")
            if let course = model.courses.first(where: { $0.courseID == selectedCourseID }) {
                Picker("Layout", selection: $selectedLayoutID) {
                    ForEach(course.layouts) { layout in
                        Text("\(layout.name), \(layout.holeCount) holes").tag(Optional(layout.layoutID))
                    }
                }
                .accessibilityLabel("Layout")
            }
            Button("Continue") {
                Task { await createRound() }
            }
            .disabled(isWorking || selectedCourseID == nil || selectedLayoutID == nil)
        } footer: {
            Text("One scorekeeper and hole-done scoring are used for this round.")
        }
    }

    private var groupStep: some View {
        Section {
            ForEach($players) { $player in
                VStack(alignment: .leading) {
                    TextField("Display name", text: $player.displayName)
                        .accessibilityLabel("Display name")
                    Toggle("Scored player", isOn: $player.scored)
                }
            }
            .onDelete { offsets in
                players.remove(atOffsets: offsets)
            }
            Button("Add player") {
                players.append(DraftPlayer(displayName: "", scored: true, userID: nil))
            }
            Button("Continue") {
                Task { await saveGroup() }
            }
            .disabled(isWorking || players.contains(where: { $0.displayName.trimmingCharacters(in: .whitespaces).isEmpty }))
        } footer: {
            Text("A signed-in player is linked only when their OpenDisc user is already on the group. There is no player lookup yet, so anyone added by name joins with the round id and join code.")
        }
    }

    private var rulesStep: some View {
        Section {
            ForEach(RulesAgreement.allCases) { option in
                Button {
                    rules = option
                } label: {
                    HStack {
                        Text(option.title)
                        Spacer()
                        if rules == option {
                            Image(systemName: "checkmark")
                                .accessibilityHidden(true)
                        }
                    }
                }
                .accessibilityAddTraits(rules == option ? .isSelected : [])
            }
            Toggle("Two-meter rule", isOn: $twoMeterRule)
            Button("Continue") {
                Task { await saveRules() }
            }
            .disabled(isWorking || rules == nil)
        } footer: {
            Text("The group must answer which rules they are playing. Two-meter stays off unless you turn it on.")
        }
    }

    private var startStep: some View {
        Section {
            if let joinCode = model.currentRound?.joinCode {
                LabeledContent("Join code", value: joinCode)
                    .accessibilityLabel("Join code \(joinCode)")
            }
            if let roundID = model.currentRound?.roundID {
                LabeledContent("Round id", value: roundID)
                    .textSelection(.enabled)
            }
            Button(isWorking ? "Starting…" : "Start round") {
                Task { await startRound() }
            }
            .disabled(isWorking)
        } footer: {
            Text("Share the round id and join code with anyone who still needs to join.")
        }
    }

    private func createRound() async {
        guard let courseID = selectedCourseID, let layoutID = selectedLayoutID else { return }
        isWorking = true
        defer { isWorking = false }
        errorMessage = nil
        do {
            let round = try await model.createAndOpenRound(courseID: courseID, layoutID: layoutID)
            players = round.players.map { player in
                DraftPlayer(
                    displayName: player.displayName == "Player" ? "" : player.displayName,
                    scored: player.scored,
                    userID: player.userID
                )
            }
            if players.isEmpty {
                players = [DraftPlayer(displayName: "", scored: true, userID: model.userID)]
            }
            step = 1
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func saveGroup() async {
        guard let roundID = model.currentRound?.roundID else { return }
        isWorking = true
        defer { isWorking = false }
        errorMessage = nil
        do {
            let writes = players.map { player in
                GroupPlayerWrite(
                    displayName: player.displayName.trimmingCharacters(in: .whitespacesAndNewlines),
                    scored: player.scored,
                    userID: player.userID
                )
            }
            _ = try await model.saveGroup(roundID: roundID, players: writes)
            step = 2
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func saveRules() async {
        guard let roundID = model.currentRound?.roundID, let rules else { return }
        isWorking = true
        defer { isWorking = false }
        errorMessage = nil
        do {
            _ = try await model.saveSetup(
                roundID: roundID,
                setup: SetupWrite(
                    courseID: selectedCourseID,
                    layoutID: selectedLayoutID,
                    rulesAgreement: rules,
                    scorekeepingMode: .oneScorekeeper,
                    scoringMode: .holeDone,
                    twoMeterRule: twoMeterRule
                )
            )
            step = 3
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func startRound() async {
        isWorking = true
        defer { isWorking = false }
        errorMessage = nil
        do {
            let round = try await model.startCurrentRound()
            await model.openRound(round.roundID)
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
