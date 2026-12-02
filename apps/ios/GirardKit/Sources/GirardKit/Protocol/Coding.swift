import Foundation

// Shared coding for the protocol's JSON. Binary values are base64url
// without padding; tagged enums carry their tag in the same object as their
// fields, as serde's internally tagged enums do.

public enum ProtocolJSON {
    public static func encoder() -> JSONEncoder {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return encoder
    }

    public static func decoder() -> JSONDecoder {
        JSONDecoder()
    }

    public static func encode<T: Encodable>(_ value: T) throws -> Data {
        try encoder().encode(value)
    }

    public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        try decoder().decode(type, from: data)
    }
}

/// A coding key made from any string.
struct AnyKey: CodingKey {
    let stringValue: String
    var intValue: Int? { nil }

    init(_ string: String) {
        stringValue = string
    }

    init?(stringValue: String) {
        self.stringValue = stringValue
    }

    init?(intValue: Int) {
        nil
    }
}

extension Decoder {
    /// The tag of an internally tagged enum: the string under `key`.
    func tag(_ key: String) throws -> String {
        try container(keyedBy: AnyKey.self).decode(String.self, forKey: AnyKey(key))
    }
}

extension Encoder {
    /// Writes the tag of an internally tagged enum next to its fields.
    func encodeTag(_ key: String, _ value: String) throws {
        var container = container(keyedBy: AnyKey.self)
        try container.encode(value, forKey: AnyKey(key))
    }
}

extension KeyedDecodingContainer {
    /// A base64url value, of exactly `length` bytes when given.
    func decodeBase64(forKey key: Key, length: Int? = nil) throws -> Data {
        let text = try decode(String.self, forKey: key)
        guard let data = Data(base64URL: text), length.map({ data.count == $0 }) ?? true else {
            throw DecodingError.dataCorruptedError(forKey: key, in: self, debugDescription: "bad base64url")
        }
        return data
    }

    func decodeBase64IfPresent(forKey key: Key, length: Int? = nil) throws -> Data? {
        guard try decodeIfPresent(String.self, forKey: key) != nil else { return nil }
        return try decodeBase64(forKey: key, length: length)
    }

    func decodeBase64Array(forKey key: Key, length: Int? = nil) throws -> [Data] {
        try decode([String].self, forKey: key).map { text in
            guard let data = Data(base64URL: text), length.map({ data.count == $0 }) ?? true else {
                throw DecodingError.dataCorruptedError(forKey: key, in: self, debugDescription: "bad base64url")
            }
            return data
        }
    }

    /// A field serde fills with its default when it is missing.
    func decode<T: Decodable>(_ type: T.Type, forKey key: Key, default value: T) throws -> T {
        try decodeIfPresent(type, forKey: key) ?? value
    }
}

extension KeyedEncodingContainer {
    mutating func encodeBase64(_ data: Data, forKey key: Key) throws {
        try encode(data.base64URL, forKey: key)
    }

    mutating func encodeBase64IfPresent(_ data: Data?, forKey key: Key) throws {
        try encodeIfPresent(data?.base64URL, forKey: key)
    }

    mutating func encodeBase64Array(_ data: [Data], forKey key: Key) throws {
        try encode(data.map(\.base64URL), forKey: key)
    }
}
