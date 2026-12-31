import XCTest
@testable import OpenDisc

final class OpenDiscTests: XCTestCase {
    func testLoginResponseAcceptsSnakeCaseUserID() throws {
        let data = Data(#"{"session":"sess","user_id":"usr_1"}"#.utf8)
        let decoded = try JSONDecoder().decode(LoginResponse.self, from: data)
        XCTAssertEqual(decoded.session, "sess")
        XCTAssertEqual(decoded.userID, "usr_1")
    }

    func testSessionResponseAcceptsCamelCaseUserID() throws {
        let data = Data(#"{"userId":"usr_2"}"#.utf8)
        let decoded = try JSONDecoder().decode(SessionResponse.self, from: data)
        XCTAssertEqual(decoded.userID, "usr_2")
    }

    func testCardDecodesCamelCaseAndNullStrokes() throws {
        let json = """
        {
          "roundId": "rnd_1",
          "status": "in_progress",
          "revision": 2,
          "courseId": "crs_lilla_vik",
          "layoutId": "lay_front_9",
          "scorekeepingMode": "one_scorekeeper",
          "scoringMode": "hole_done",
          "rulesAgreement": "pdga",
          "twoMeterRule": false,
          "scorekeeperUserId": "usr_1",
          "holeCount": 1,
          "lastSavedHole": null,
          "updatedAt": 1790000000,
          "players": [{ "playerId": "plr_1", "displayName": "Anna", "total": 0 }],
          "holes": [{ "holeNumber": 1, "scores": [{ "playerId": "plr_1", "strokes": null }] }]
        }
        """
        let card = try JSONDecoder().decode(Card.self, from: Data(json.utf8))
        XCTAssertEqual(card.roundID, "rnd_1")
        XCTAssertNil(card.holes[0].scores[0].strokes)
        XCTAssertFalse(card.allHolesSaved)
    }

    func testPendingHoleSaveUpdatesDisplayedTotals() throws {
        let json = """
        {
          "roundId": "rnd_1",
          "status": "in_progress",
          "revision": 2,
          "courseId": "crs_lilla_vik",
          "layoutId": "lay_front_9",
          "scorekeepingMode": "one_scorekeeper",
          "scoringMode": "hole_done",
          "twoMeterRule": false,
          "scorekeeperUserId": "usr_1",
          "holeCount": 1,
          "updatedAt": 1790000000,
          "players": [{ "playerId": "plr_1", "displayName": "Anna", "total": 0 }],
          "holes": [{ "holeNumber": 1, "scores": [{ "playerId": "plr_1", "strokes": null }] }]
        }
        """
        let card = try JSONDecoder().decode(Card.self, from: Data(json.utf8))
        let pending = card.applyingPendingSave(
            holeNumber: 1,
            scores: [HoleScore(playerID: "plr_1", strokes: 3)]
        )
        XCTAssertEqual(pending.holes[0].scores[0].strokes, 3)
        XCTAssertEqual(pending.players[0].total, 3)
        XCTAssertTrue(pending.allHolesSaved)
    }

    func testGroupWriteKeepsLinkedUserIDAndOmitsMissingUserID() throws {
        let linked = GroupPlayerWrite(displayName: "Anna", scored: true, userID: "usr_1")
        let named = GroupPlayerWrite(displayName: "Bo", scored: true, userID: nil)
        let data = try JSONEncoder().encode(GroupWrite(players: [linked, named]))
        let json = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        let players = json?["players"] as? [[String: Any]]
        XCTAssertEqual(players?[0]["userId"] as? String, "usr_1")
        XCTAssertNil(players?[1]["userId"])
    }

    func testRoundCacheRoundTrip() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("opendisc-cache-\(UUID().uuidString).json")
        let cache = RoundCache(fileURL: url)
        let state = CachedRoundState(
            lastRoundID: "rnd_1",
            rounds: [:],
            cards: [:],
            pendingSaves: [
                PendingHoleSave(
                    id: "save-1",
                    roundID: "rnd_1",
                    holeNumber: 1,
                    scores: [HoleScore(playerID: "plr_1", strokes: 4)],
                    ifMatch: 2,
                    status: .failed,
                    errorMessage: "Save failed."
                )
            ]
        )
        cache.save(state)
        let loaded = cache.load()
        XCTAssertEqual(loaded.lastRoundID, "rnd_1")
        XCTAssertEqual(loaded.pendingSaves.first?.status, .failed)
        XCTAssertEqual(loaded.pendingSaves.first?.errorMessage, "Save failed.")
    }
}
