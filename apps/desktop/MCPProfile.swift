import Foundation
import Security

/// Connection details are saved only when the user selects the Keychain option.
enum MCPProfile {
    private static func query(_ id: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "DogO.MCP",
         kSecAttrAccount as String: id]
    }

    private static func check(_ status: OSStatus) throws {
        guard status == errSecSuccess else {
            throw Problem(error: "钥匙串：" + ((SecCopyErrorMessageString(status, nil) as String?) ?? String(status)))
        }
    }

    static func read(_ id: String) throws -> [String: Any]? {
        var q = query(id)
        q[kSecReturnData as String] = true
        var found: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &found)
        if status == errSecItemNotFound { return nil }
        try check(status)
        guard let data = found as? Data,
              let config = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw Problem(error: "钥匙串中的 MCP 配置无效")
        }
        return config
    }

    static func save(_ config: [String: Any], id: String) throws {
        let data = try JSONSerialization.data(withJSONObject: config)
        let q = query(id)
        let attrs = [kSecValueData as String: data]
        let updated = SecItemUpdate(q as CFDictionary, attrs as CFDictionary)
        if updated == errSecItemNotFound {
            var item = q.merging(attrs) { _, value in value }
            item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            try check(SecItemAdd(item as CFDictionary, nil))
        } else { try check(updated) }
    }

    static func forget(_ id: String) throws {
        let status = SecItemDelete(query(id) as CFDictionary)
        if status != errSecItemNotFound { try check(status) }
    }
}
