import Foundation
import GirardKit

/// A value a form field offers, and how it's called.
struct FormChoice: Equatable, Sendable {
    var value: JSONValue
    var label: String
}

/// What a form field asks for.
enum FormKind: Equatable, Sendable {
    case text
    case number(integer: Bool)
    case bool
    case choice([FormChoice])
    case multi([FormChoice])
}

/// One field of an MCP server's form, from a property of its JSON schema.
/// The rules are the desktop's (`elicitation_card.rs`), which checks the
/// answer against them again.
struct FormField: Equatable, Sendable, Identifiable {
    var key: String
    var label: String
    var help: String?
    var required: Bool
    var kind: FormKind
    var fallback: JSONValue
    var id: String { key }

    /// The schema's top-level properties, in `order` and then any others.
    static func fields(schema: JSONValue?, order: [String]) -> [FormField] {
        guard let schema, case .object(let properties)? = schema["properties"] else { return [] }
        let required = (schema["required"]?.items ?? []).compactMap(\.text)
        var keys: [String] = []
        for key in order where properties[key] != nil && !keys.contains(key) {
            keys.append(key)
        }
        keys += properties.keys.filter { !keys.contains($0) }.sorted()
        return keys.compactMap { key in
            guard let property = properties[key] else { return nil }
            return FormField(
                key: key, label: property.trimmed("title") ?? key, help: property.trimmed("description"),
                required: required.contains(key), kind: kind(of: property), fallback: property["default"] ?? .null)
        }
    }

    private static func kind(of property: JSONValue) -> FormKind {
        switch property["type"]?.text {
        case "boolean": return .bool
        case "number": return .number(integer: false)
        case "integer": return .number(integer: true)
        case "array": return property["items"].flatMap(choices).map(FormKind.multi) ?? .text
        default: return choices(property).map(FormKind.choice) ?? .text
        }
    }

    /// What a schema offers through `enum`, named by `enumNames`, or
    /// `oneOf`/`anyOf` of `{const, title}`.
    private static func choices(_ schema: JSONValue) -> [FormChoice]? {
        if let values = schema["enum"]?.items {
            let names = schema["enumNames"]?.items ?? []
            return values.enumerated().map { index, value in
                FormChoice(value: value, label: (index < names.count ? names[index].text : nil) ?? value.label)
            }
        }
        guard let options = schema["oneOf"]?.items ?? schema["anyOf"]?.items else { return nil }
        let choices = options.compactMap { option -> FormChoice? in
            guard let value = option["const"], value != .null else { return nil }
            return FormChoice(value: value, label: option["title"]?.text ?? value.label)
        }
        return choices.isEmpty ? nil : choices
    }
}

/// What the user entered in a field.
enum FormEntry: Equatable, Sendable {
    case text(String)
    case bool(Bool)
    case choice(Int?)
    case multi(Set<Int>)
}

/// Why a form can't be sent yet.
struct FormError: Error, Equatable {
    var message: String
}

/// A form as the user fills it in, starting from the server's defaults.
struct ElicitationDraft: Equatable, Sendable {
    let fields: [FormField]
    private(set) var entries: [FormEntry]

    init(_ card: RemoteItem.Elicitation) {
        self.init(fields: FormField.fields(schema: card.schema, order: card.propertyOrder))
    }

    init(fields: [FormField]) {
        self.fields = fields
        entries = fields.map { field in
            switch field.kind {
            case .text, .number:
                switch field.fallback {
                case .string(let text): .text(text)
                case .int, .uint, .double: .text(field.fallback.label)
                default: .text("")
                }
            case .bool:
                .bool(field.fallback == .bool(true))
            case .choice(let options):
                .choice(options.firstIndex { $0.value == field.fallback })
            case .multi(let options):
                .multi(Set(options.indices.filter { (field.fallback.items ?? []).contains(options[$0].value) }))
            }
        }
    }

    mutating func set(_ entry: FormEntry, field index: Int) {
        entries[index] = entry
    }

    /// Picks option `option` of field `index`. Picking an optional choice
    /// again leaves it empty.
    mutating func pick(_ option: Int, field index: Int) {
        switch entries[index] {
        case .choice(let picked):
            entries[index] = .choice(picked == option && !fields[index].required ? nil : option)
        case .multi(var picked):
            if picked.remove(option) == nil {
                picked.insert(option)
            }
            entries[index] = .multi(picked)
        case .text, .bool:
            break
        }
    }

    /// The form's values, without the fields left empty; throws a
    /// ``FormError`` naming the first that's missing or invalid.
    func content() throws -> JSONValue {
        var values: [String: JSONValue] = [:]
        for (field, entry) in zip(fields, entries) {
            if let value = try Self.value(of: field, entry) {
                values[field.key] = value
            } else if field.required {
                throw FormError(message: "\(field.label) is required.")
            }
        }
        return .object(values)
    }

    private static func value(of field: FormField, _ entry: FormEntry) throws -> JSONValue? {
        switch (field.kind, entry) {
        case (.bool, .bool(let on)):
            return .bool(on)
        case (.choice(let options), .choice(let picked)):
            return picked.map { options[$0].value }
        case (.multi(let options), .multi(let picked)):
            return picked.isEmpty ? nil : .array(picked.sorted().map { options[$0].value })
        case (.number(let integer), .text(let text)):
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty else { return nil }
            if integer {
                guard let number = Int64(text) else {
                    throw FormError(message: "\(field.label) must be a whole number.")
                }
                return .int(number)
            }
            // Many keyboards type a decimal comma.
            guard let number = Double(text.replacingOccurrences(of: ",", with: ".")), number.isFinite else {
                throw FormError(message: "\(field.label) must be a number.")
            }
            return .double(number)
        case (.text, .text(let text)):
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? nil : .string(text)
        default:
            return nil
        }
    }
}

extension RemoteItem.Elicitation {
    /// The page it asks to open, if it's one a browser opens. Anything else
    /// (`tel:`, another app's scheme) is only shown.
    var page: URL? {
        guard let url, let parsed = URL(string: url), ["http", "https"].contains(parsed.scheme?.lowercased()),
            parsed.host()?.isEmpty == false
        else { return nil }
        return parsed
    }
}

extension JSONValue {
    subscript(key: String) -> JSONValue? {
        if case .object(let fields) = self { return fields[key] }
        return nil
    }

    var items: [JSONValue]? {
        if case .array(let items) = self { return items }
        return nil
    }

    var text: String? {
        if case .string(let text) = self { return text }
        return nil
    }

    /// `key`'s words, if there are any.
    fileprivate func trimmed(_ key: String) -> String? {
        guard let text = self[key]?.text?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty else {
            return nil
        }
        return text
    }

    /// How a value reads as an option or a default.
    fileprivate var label: String {
        switch self {
        case .null: "null"
        case .bool(let value): value ? "true" : "false"
        case .int(let value): "\(value)"
        case .uint(let value): "\(value)"
        case .double(let value): "\(value)"
        case .string(let value): value
        case .array, .object:
            (try? JSONEncoder().encode(self)).flatMap { String(data: $0, encoding: .utf8) } ?? "…"
        }
    }
}
