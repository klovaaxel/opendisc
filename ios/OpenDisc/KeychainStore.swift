import Foundation
import Security

enum KeychainStore {
    private static let service = "app.opendisc.session"

    static func saveSession(_ session: String, userID: String) throws {
        try save(account: "opendisc-session", value: session)
        try save(account: "opendisc-user-id", value: userID)
    }

    static func loadSession() -> (session: String, userID: String)? {
        guard let session = load(account: "opendisc-session"),
              let userID = load(account: "opendisc-user-id"),
              !session.isEmpty,
              !userID.isEmpty
        else {
            return nil
        }
        return (session, userID)
    }

    static func clear() {
        delete(account: "opendisc-session")
        delete(account: "opendisc-user-id")
    }

    private static func save(account: String, value: String) throws {
        delete(account: account)
        let payload = Data(value.utf8)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: payload,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw KeychainError.unhandled(status)
        }
    }

    private static func load(account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        guard status == errSecSuccess, let data = item as? Data else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    private static func delete(account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }
}

enum KeychainError: Error {
    case unhandled(OSStatus)
}
