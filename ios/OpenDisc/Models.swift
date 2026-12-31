import Foundation

enum RoundStatus: String, Codable, Hashable {
    case setup
    case inProgress = "in_progress"
    case finished
}

enum ScorekeepingMode: String, Codable, Hashable {
    case oneScorekeeper = "one_scorekeeper"
}

enum ScoringMode: String, Codable, Hashable {
    case holeDone = "hole_done"
    case tapByTap = "tap_by_tap"
}

enum RulesAgreement: String, Codable, Hashable, CaseIterable, Identifiable {
    case pdga
    case groupRules = "group_rules"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .pdga:
            return "PDGA rules"
        case .groupRules:
            return "Group rules"
        }
    }
}

struct LoginRequest: Encodable {
    var accessToken: String

    enum CodingKeys: String, CodingKey {
        case accessToken = "access_token"
    }
}

struct LoginResponse: Decodable {
    var session: String
    var userID: String

    enum CodingKeys: String, CodingKey {
        case session
        case userID = "user_id"
        case userIdCamel = "userId"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        session = try container.decode(String.self, forKey: .session)
        if let snake = try container.decodeIfPresent(String.self, forKey: .userID) {
            userID = snake
        } else {
            userID = try container.decode(String.self, forKey: .userIdCamel)
        }
    }
}

struct SessionResponse: Decodable {
    var userID: String

    enum CodingKeys: String, CodingKey {
        case userID = "user_id"
        case userIdCamel = "userId"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        if let snake = try container.decodeIfPresent(String.self, forKey: .userID) {
            userID = snake
        } else {
            userID = try container.decode(String.self, forKey: .userIdCamel)
        }
    }
}

struct CourseListResponse: Codable, Hashable {
    var courses: [Course]
}

struct Course: Codable, Hashable, Identifiable {
    var courseID: String
    var name: String
    var layouts: [Layout]

    var id: String { courseID }

    enum CodingKeys: String, CodingKey {
        case courseID = "courseId"
        case name
        case layouts
    }
}

struct Layout: Codable, Hashable, Identifiable {
    var layoutID: String
    var name: String
    var holeCount: Int

    var id: String { layoutID }

    enum CodingKeys: String, CodingKey {
        case layoutID = "layoutId"
        case name
        case holeCount
    }
}

struct CreateRoundRequest: Encodable {
    var courseID: String
    var layoutID: String

    enum CodingKeys: String, CodingKey {
        case courseID = "courseId"
        case layoutID = "layoutId"
    }
}

struct RoundListResponse: Codable, Hashable {
    var rounds: [Round]
}

struct RoundPlayer: Codable, Hashable, Identifiable {
    var playerID: String
    var displayName: String
    var scored: Bool
    var userID: String?

    var id: String { playerID }

    enum CodingKeys: String, CodingKey {
        case playerID = "playerId"
        case displayName
        case scored
        case userID = "userId"
    }
}

struct Round: Codable, Hashable, Identifiable {
    var roundID: String
    var status: RoundStatus
    var revision: Int
    var courseID: String
    var layoutID: String
    var holeCount: Int
    var scorekeepingMode: ScorekeepingMode
    var scoringMode: ScoringMode
    var rulesAgreement: RulesAgreement?
    var twoMeterRule: Bool
    var scorekeeperUserID: String
    var creatorUserID: String
    var joinCode: String?
    var players: [RoundPlayer]
    var updatedAt: Int

    var id: String { roundID }

    enum CodingKeys: String, CodingKey {
        case roundID = "roundId"
        case status
        case revision
        case courseID = "courseId"
        case layoutID = "layoutId"
        case holeCount
        case scorekeepingMode
        case scoringMode
        case rulesAgreement
        case twoMeterRule
        case scorekeeperUserID = "scorekeeperUserId"
        case creatorUserID = "creatorUserId"
        case joinCode
        case players
        case updatedAt
    }
}

struct GroupPlayerWrite: Encodable, Hashable {
    var displayName: String
    var scored: Bool
    var userID: String?

    enum CodingKeys: String, CodingKey {
        case displayName
        case scored
        case userID = "userId"
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(displayName, forKey: .displayName)
        try container.encode(scored, forKey: .scored)
        try container.encodeIfPresent(userID, forKey: .userID)
    }
}

struct GroupWrite: Encodable {
    var players: [GroupPlayerWrite]
}

struct SetupWrite: Encodable {
    var courseID: String?
    var layoutID: String?
    var rulesAgreement: RulesAgreement?
    var scorekeepingMode: ScorekeepingMode?
    var scoringMode: ScoringMode?
    var twoMeterRule: Bool?

    enum CodingKeys: String, CodingKey {
        case courseID = "courseId"
        case layoutID = "layoutId"
        case rulesAgreement
        case scorekeepingMode
        case scoringMode
        case twoMeterRule
    }
}

struct JoinWrite: Encodable {
    var joinCode: String
    var playerID: String?

    enum CodingKeys: String, CodingKey {
        case joinCode
        case playerID = "playerId"
    }
}

struct HoleScore: Codable, Hashable {
    var playerID: String
    var strokes: Int

    enum CodingKeys: String, CodingKey {
        case playerID = "playerId"
        case strokes
    }
}

struct SaveHoleScores: Codable, Hashable {
    var scores: [HoleScore]
}

struct PlayerScore: Codable, Hashable {
    var playerID: String
    var strokes: Int?

    enum CodingKeys: String, CodingKey {
        case playerID = "playerId"
        case strokes
    }
}

struct CardHole: Codable, Hashable, Identifiable {
    var holeNumber: Int
    var scores: [PlayerScore]

    var id: Int { holeNumber }
}

struct CardPlayer: Codable, Hashable, Identifiable {
    var playerID: String
    var displayName: String
    var total: Int

    var id: String { playerID }

    enum CodingKeys: String, CodingKey {
        case playerID = "playerId"
        case displayName
        case total
    }
}

struct Card: Codable, Hashable {
    var roundID: String
    var status: RoundStatus
    var revision: Int
    var courseID: String
    var layoutID: String
    var scorekeepingMode: ScorekeepingMode
    var scoringMode: ScoringMode
    var rulesAgreement: RulesAgreement?
    var twoMeterRule: Bool
    var scorekeeperUserID: String
    var holeCount: Int
    var lastSavedHole: Int?
    var updatedAt: Int
    var players: [CardPlayer]
    var holes: [CardHole]

    enum CodingKeys: String, CodingKey {
        case roundID = "roundId"
        case status
        case revision
        case courseID = "courseId"
        case layoutID = "layoutId"
        case scorekeepingMode
        case scoringMode
        case rulesAgreement
        case twoMeterRule
        case scorekeeperUserID = "scorekeeperUserId"
        case holeCount
        case lastSavedHole
        case updatedAt
        case players
        case holes
    }

    var allHolesSaved: Bool {
        holes.allSatisfy { hole in
            hole.scores.allSatisfy { $0.strokes != nil }
        } && !players.isEmpty
    }

    func applyingPendingSave(holeNumber: Int, scores: [HoleScore]) -> Card {
        var next = self
        next.holes = holes.map { hole in
            guard hole.holeNumber == holeNumber else { return hole }
            var updated = hole
            updated.scores = players.map { player in
                let strokes = scores.first(where: { $0.playerID == player.playerID })?.strokes
                return PlayerScore(playerID: player.playerID, strokes: strokes)
            }
            return updated
        }
        next.players = players.map { player in
            var total = 0
            for hole in next.holes {
                if let strokes = hole.scores.first(where: { $0.playerID == player.playerID })?.strokes {
                    total += strokes
                }
            }
            var updated = player
            updated.total = total
            return updated
        }
        if next.holes.first(where: { $0.holeNumber == holeNumber })?.scores.allSatisfy({ $0.strokes != nil }) == true {
            next.lastSavedHole = max(next.lastSavedHole ?? 0, holeNumber)
        }
        return next
    }
}

struct CardRevisionNotice: Decodable {
    var type: String
    var roundID: String
    var revision: Int

    enum CodingKeys: String, CodingKey {
        case type
        case roundID = "roundId"
        case revision
    }
}

struct ProblemBody: Decodable {
    var type: String?
    var title: String?
    var status: Int?
    var detail: String?
    var revision: Int?
    var card: Card?
}

enum PendingActionStatus: String, Codable, Hashable {
    case pending
    case failed
}

struct PendingHoleSave: Codable, Hashable, Identifiable {
    var id: String
    var roundID: String
    var holeNumber: Int
    var scores: [HoleScore]
    var ifMatch: Int
    var status: PendingActionStatus
    var errorMessage: String?
}
