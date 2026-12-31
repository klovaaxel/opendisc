import Foundation

enum AppConfig {
    static var apiBaseURL: URL {
        if let override = ProcessInfo.processInfo.environment["OPENDISC_API_BASE_URL"],
           let url = URL(string: override), !override.isEmpty {
            return url
        }
        if let value = Bundle.main.object(forInfoDictionaryKey: "OPENDISC_API_BASE_URL") as? String,
           let url = URL(string: value) {
            return url
        }
        return URL(string: "http://127.0.0.1:3000")!
    }

    static var workosClientID: String {
        if let override = ProcessInfo.processInfo.environment["WORKOS_CLIENT_ID"], !override.isEmpty {
            return override
        }
        return (Bundle.main.object(forInfoDictionaryKey: "WORKOS_CLIENT_ID") as? String) ?? ""
    }

    static var workosRedirectURI: String {
        if let override = ProcessInfo.processInfo.environment["WORKOS_REDIRECT_URI"], !override.isEmpty {
            return override
        }
        return (Bundle.main.object(forInfoDictionaryKey: "WORKOS_REDIRECT_URI") as? String)
            ?? "opendisc://auth/callback"
    }

    static var workosCallbackScheme: String {
        URL(string: workosRedirectURI)?.scheme ?? "opendisc"
    }

    static var debugSession: String? {
        #if DEBUG
        let args = ProcessInfo.processInfo.arguments
        if let index = args.firstIndex(of: "-OpenDiscDebugSession"), args.indices.contains(index + 1) {
            let value = args[index + 1]
            return value.isEmpty ? nil : value
        }
        #endif
        return nil
    }

    static var debugUserID: String? {
        #if DEBUG
        let args = ProcessInfo.processInfo.arguments
        if let index = args.firstIndex(of: "-OpenDiscDebugUserId"), args.indices.contains(index + 1) {
            let value = args[index + 1]
            return value.isEmpty ? nil : value
        }
        #endif
        return nil
    }
}
