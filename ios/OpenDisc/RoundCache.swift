import Foundation

struct CachedRoundState: Codable, Hashable {
    var lastRoundID: String?
    var rounds: [String: Round]
    var cards: [String: Card]
    var pendingSaves: [PendingHoleSave]
}

final class RoundCache {
    private let fileURL: URL
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    init(fileURL: URL? = nil) {
        if let fileURL {
            self.fileURL = fileURL
        } else {
            let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
                ?? FileManager.default.temporaryDirectory
            let directory = folder.appendingPathComponent("OpenDisc", isDirectory: true)
            try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            self.fileURL = directory.appendingPathComponent("round-cache.json")
        }
    }

    func load() -> CachedRoundState {
        guard let data = try? Data(contentsOf: fileURL),
              let state = try? decoder.decode(CachedRoundState.self, from: data)
        else {
            return CachedRoundState(lastRoundID: nil, rounds: [:], cards: [:], pendingSaves: [])
        }
        return state
    }

    func save(_ state: CachedRoundState) {
        guard let data = try? encoder.encode(state) else { return }
        try? data.write(to: fileURL, options: .atomic)
    }

    func clear() {
        try? FileManager.default.removeItem(at: fileURL)
    }
}
