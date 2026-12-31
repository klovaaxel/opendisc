import AuthenticationServices
import CryptoKit
import Foundation
import UIKit

struct AuthKitTokens {
    var accessToken: String
}

enum AuthKitError: LocalizedError {
    case missingClientID
    case cancelled
    case invalidCallback
    case stateMismatch
    case exchangeFailed(String)

    var errorDescription: String? {
        switch self {
        case .missingClientID:
            return "Set WORKOS_CLIENT_ID before signing in."
        case .cancelled:
            return "Sign in was cancelled."
        case .invalidCallback:
            return "AuthKit returned an incomplete sign-in."
        case .stateMismatch:
            return "AuthKit sign-in could not be verified."
        case .exchangeFailed(let detail):
            return detail
        }
    }
}

@MainActor
final class AuthKitClient: NSObject, ASWebAuthenticationPresentationContextProviding {
    func signIn() async throws -> AuthKitTokens {
        let clientID = AppConfig.workosClientID
        guard !clientID.isEmpty else {
            throw AuthKitError.missingClientID
        }
        let pkce = PKCEChallenge.make()
        let state = PKCEChallenge.randomURLSafe(byteCount: 16)
        let redirectURI = AppConfig.workosRedirectURI
        var components = URLComponents(string: "https://api.workos.com/user_management/authorize")!
        components.queryItems = [
            URLQueryItem(name: "client_id", value: clientID),
            URLQueryItem(name: "redirect_uri", value: redirectURI),
            URLQueryItem(name: "response_type", value: "code"),
            URLQueryItem(name: "provider", value: "authkit"),
            URLQueryItem(name: "code_challenge", value: pkce.challenge),
            URLQueryItem(name: "code_challenge_method", value: "S256"),
            URLQueryItem(name: "state", value: state),
        ]
        guard let authorizationURL = components.url else {
            throw AuthKitError.invalidCallback
        }
        let callback = try await present(url: authorizationURL)
        let items = URLComponents(url: callback, resolvingAgainstBaseURL: false)?.queryItems ?? []
        if items.contains(where: { $0.name == "error" }) {
            throw AuthKitError.cancelled
        }
        guard let code = items.first(where: { $0.name == "code" })?.value, !code.isEmpty else {
            throw AuthKitError.invalidCallback
        }
        guard items.first(where: { $0.name == "state" })?.value == state else {
            throw AuthKitError.stateMismatch
        }
        return try await exchange(code: code, verifier: pkce.verifier, clientID: clientID)
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        if let window = scenes.flatMap(\.windows).first(where: \.isKeyWindow) {
            return window
        }
        return scenes.first?.windows.first ?? ASPresentationAnchor()
    }

    private func present(url: URL) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            let session = ASWebAuthenticationSession(
                url: url,
                callbackURLScheme: AppConfig.workosCallbackScheme
            ) { callbackURL, error in
                if let error {
                    let nsError = error as NSError
                    if nsError.domain == ASWebAuthenticationSessionErrorDomain,
                       nsError.code == ASWebAuthenticationSessionError.canceledLogin.rawValue {
                        continuation.resume(throwing: AuthKitError.cancelled)
                    } else {
                        continuation.resume(throwing: error)
                    }
                    return
                }
                guard let callbackURL else {
                    continuation.resume(throwing: AuthKitError.invalidCallback)
                    return
                }
                continuation.resume(returning: callbackURL)
            }
            session.presentationContextProvider = self
            session.prefersEphemeralWebBrowserSession = false
            if !session.start() {
                continuation.resume(throwing: AuthKitError.invalidCallback)
            }
        }
    }

    private func exchange(code: String, verifier: String, clientID: String) async throws -> AuthKitTokens {
        var request = URLRequest(url: URL(string: "https://api.workos.com/user_management/authenticate")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let body: [String: String] = [
            "client_id": clientID,
            "grant_type": "authorization_code",
            "code": code,
            "code_verifier": verifier,
        ]
        request.httpBody = try JSONEncoder().encode(body)
        let (data, response) = try await URLSession.shared.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else {
            throw AuthKitError.exchangeFailed("AuthKit could not finish sign-in.")
        }
        let decoded = try JSONDecoder().decode(WorkOSAuthenticateResponse.self, from: data)
        guard let accessToken = decoded.accessToken, !accessToken.isEmpty else {
            throw AuthKitError.exchangeFailed("AuthKit did not return an access token.")
        }
        return AuthKitTokens(accessToken: accessToken)
    }
}

private struct WorkOSAuthenticateResponse: Decodable {
    var accessToken: String?

    enum CodingKeys: String, CodingKey {
        case accessToken = "access_token"
    }
}

enum PKCEChallenge {
    struct Pair {
        var verifier: String
        var challenge: String
    }

    static func make() -> Pair {
        let verifier = randomURLSafe(byteCount: 32)
        let digest = SHA256.hash(data: Data(verifier.utf8))
        return Pair(verifier: verifier, challenge: base64URL(Data(digest)))
    }

    static func randomURLSafe(byteCount: Int) -> String {
        var bytes = [UInt8](repeating: 0, count: byteCount)
        _ = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        return base64URL(Data(bytes))
    }

    static func base64URL(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
