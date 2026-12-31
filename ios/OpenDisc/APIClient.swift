import Foundation

enum APIError: LocalizedError {
    case unauthorized
    case notFound
    case conflict(String)
    case staleCard(Card?, String)
    case message(String)
    case network

    var errorDescription: String? {
        switch self {
        case .unauthorized:
            return "Sign in again to continue."
        case .notFound:
            return "That round is not available."
        case .conflict(let detail):
            return detail
        case .staleCard(_, let detail):
            return detail
        case .message(let detail):
            return detail
        case .network:
            return "The OpenDisc API could not be reached."
        }
    }
}

final class APIClient: Sendable {
    private let session: URLSession
    private let baseURL: URL

    init(baseURL: URL = AppConfig.apiBaseURL, session: URLSession = .shared) {
        self.baseURL = baseURL
        self.session = session
    }

    func login(accessToken: String) async throws -> LoginResponse {
        try await send(
            method: "POST",
            path: "/v1/login",
            sessionToken: nil,
            body: LoginRequest(accessToken: accessToken)
        )
    }

    func currentSession(sessionToken: String) async throws -> SessionResponse {
        try await send(method: "GET", path: "/v1/session", sessionToken: sessionToken)
    }

    func logout(sessionToken: String) async throws {
        try await sendEmpty(method: "POST", path: "/v1/logout", sessionToken: sessionToken)
    }

    func listCourses(sessionToken: String) async throws -> [Course] {
        let response: CourseListResponse = try await send(
            method: "GET",
            path: "/v1/courses",
            sessionToken: sessionToken
        )
        return response.courses
    }

    func listRounds(sessionToken: String) async throws -> [Round]? {
        let (data, response) = try await raw(
            method: "GET",
            path: "/v1/rounds",
            sessionToken: sessionToken
        )
        if response.statusCode == 404 || response.statusCode == 405 {
            return nil
        }
        try throwIfNeeded(data: data, response: response)
        return try JSONDecoder().decode(RoundListResponse.self, from: data).rounds
    }

    func createRound(sessionToken: String, courseID: String, layoutID: String, idempotencyKey: String) async throws -> Round {
        try await send(
            method: "POST",
            path: "/v1/rounds",
            sessionToken: sessionToken,
            body: CreateRoundRequest(courseID: courseID, layoutID: layoutID),
            idempotencyKey: idempotencyKey
        )
    }

    func getRound(sessionToken: String, roundID: String) async throws -> Round {
        try await send(method: "GET", path: "/v1/rounds/\(roundID)", sessionToken: sessionToken)
    }

    func setSetup(sessionToken: String, roundID: String, setup: SetupWrite, idempotencyKey: String) async throws -> Round {
        try await send(
            method: "PUT",
            path: "/v1/rounds/\(roundID)/setup",
            sessionToken: sessionToken,
            body: setup,
            idempotencyKey: idempotencyKey
        )
    }

    func replaceGroup(sessionToken: String, roundID: String, players: [GroupPlayerWrite], idempotencyKey: String) async throws -> Round {
        try await send(
            method: "PUT",
            path: "/v1/rounds/\(roundID)/group",
            sessionToken: sessionToken,
            body: GroupWrite(players: players),
            idempotencyKey: idempotencyKey
        )
    }

    func joinRound(sessionToken: String, roundID: String, joinCode: String, idempotencyKey: String) async throws -> Round {
        try await send(
            method: "POST",
            path: "/v1/rounds/\(roundID)/join",
            sessionToken: sessionToken,
            body: JoinWrite(joinCode: joinCode, playerID: nil),
            idempotencyKey: idempotencyKey
        )
    }

    func startRound(sessionToken: String, roundID: String, idempotencyKey: String) async throws -> Round {
        try await send(
            method: "POST",
            path: "/v1/rounds/\(roundID)/start",
            sessionToken: sessionToken,
            idempotencyKey: idempotencyKey
        )
    }

    func getCard(sessionToken: String, roundID: String, ifNoneMatch: Int?) async throws -> Card? {
        var headers: [String: String] = [:]
        if let ifNoneMatch {
            headers["If-None-Match"] = "\"\(ifNoneMatch)\""
        }
        let (data, response) = try await raw(
            method: "GET",
            path: "/v1/rounds/\(roundID)/card",
            sessionToken: sessionToken,
            extraHeaders: headers
        )
        if response.statusCode == 304 {
            return nil
        }
        try throwIfNeeded(data: data, response: response)
        return try JSONDecoder().decode(Card.self, from: data)
    }

    func saveHole(
        sessionToken: String,
        roundID: String,
        holeNumber: Int,
        scores: [HoleScore],
        ifMatch: Int,
        idempotencyKey: String
    ) async throws -> Card {
        try await send(
            method: "PUT",
            path: "/v1/rounds/\(roundID)/holes/\(holeNumber)/scores",
            sessionToken: sessionToken,
            body: SaveHoleScores(scores: scores),
            idempotencyKey: idempotencyKey,
            extraHeaders: ["If-Match": "\"\(ifMatch)\""]
        )
    }

    func events(sessionToken: String, roundID: String) -> AsyncThrowingStream<CardRevisionNotice, Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    var request = URLRequest(url: url("/v1/rounds/\(roundID)/events"))
                    request.httpMethod = "GET"
                    request.setValue("Bearer \(sessionToken)", forHTTPHeaderField: "Authorization")
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    request.timeoutInterval = 60
                    let (bytes, response) = try await session.bytes(for: request)
                    guard let http = response as? HTTPURLResponse else {
                        throw APIError.network
                    }
                    if http.statusCode == 401 {
                        throw APIError.unauthorized
                    }
                    if http.statusCode == 404 {
                        throw APIError.notFound
                    }
                    guard (200..<300).contains(http.statusCode) else {
                        throw APIError.message("Live card updates stopped.")
                    }
                    var dataLines: [String] = []
                    for try await line in bytes.lines {
                        if Task.isCancelled { break }
                        if line.hasPrefix("data:") {
                            dataLines.append(String(line.dropFirst(5)).trimmingCharacters(in: .whitespaces))
                        } else if line.isEmpty, !dataLines.isEmpty {
                            let payload = dataLines.joined()
                            dataLines.removeAll()
                            if let data = payload.data(using: .utf8),
                               let notice = try? JSONDecoder().decode(CardRevisionNotice.self, from: data) {
                                continuation.yield(notice)
                            }
                        }
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in
                task.cancel()
            }
        }
    }

    private func send<Response: Decodable>(
        method: String,
        path: String,
        sessionToken: String?,
        idempotencyKey: String? = nil,
        extraHeaders: [String: String] = [:]
    ) async throws -> Response {
        try await send(
            method: method,
            path: path,
            sessionToken: sessionToken,
            body: Optional<String>.none,
            idempotencyKey: idempotencyKey,
            extraHeaders: extraHeaders
        )
    }

    private func send<Body: Encodable, Response: Decodable>(
        method: String,
        path: String,
        sessionToken: String?,
        body: Body?,
        idempotencyKey: String? = nil,
        extraHeaders: [String: String] = [:]
    ) async throws -> Response {
        var headers = extraHeaders
        if let idempotencyKey {
            headers["Idempotency-Key"] = idempotencyKey
        }
        let (data, response) = try await raw(
            method: method,
            path: path,
            sessionToken: sessionToken,
            body: body,
            extraHeaders: headers
        )
        try throwIfNeeded(data: data, response: response)
        return try JSONDecoder().decode(Response.self, from: data)
    }

    private func sendEmpty(
        method: String,
        path: String,
        sessionToken: String?
    ) async throws {
        let (data, response) = try await raw(
            method: method,
            path: path,
            sessionToken: sessionToken,
            body: Optional<String>.none
        )
        if response.statusCode == 204 {
            return
        }
        try throwIfNeeded(data: data, response: response)
    }

    private func raw<Body: Encodable>(
        method: String,
        path: String,
        sessionToken: String?,
        body: Body? = Optional<String>.none,
        extraHeaders: [String: String] = [:]
    ) async throws -> (Data, HTTPURLResponse) {
        var request = URLRequest(url: url(path))
        request.httpMethod = method
        request.timeoutInterval = 8
        if let sessionToken {
            request.setValue("Bearer \(sessionToken)", forHTTPHeaderField: "Authorization")
        }
        for (name, value) in extraHeaders {
            request.setValue(value, forHTTPHeaderField: name)
        }
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try JSONEncoder().encode(body)
        }
        do {
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse else {
                throw APIError.network
            }
            return (data, http)
        } catch let error as APIError {
            throw error
        } catch {
            throw APIError.network
        }
    }

    private func throwIfNeeded(data: Data, response: HTTPURLResponse) throws {
        if (200..<300).contains(response.statusCode) {
            return
        }
        let problem = try? JSONDecoder().decode(ProblemBody.self, from: data)
        let detail = problem?.detail ?? problem?.title ?? "The request failed."
        switch response.statusCode {
        case 401:
            throw APIError.unauthorized
        case 404, 405:
            throw APIError.notFound
        case 409:
            throw APIError.conflict(detail)
        case 412:
            throw APIError.staleCard(problem?.card, problem?.detail ?? "The card changed after this save was prepared.")
        default:
            throw APIError.message(detail)
        }
    }

    private func url(_ path: String) -> URL {
        URL(string: path, relativeTo: baseURL)!.absoluteURL
    }
}
