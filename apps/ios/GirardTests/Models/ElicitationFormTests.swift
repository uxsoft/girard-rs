import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

/// The form's rules, which are the desktop's (`elicitation_card.rs`).
struct ElicitationFormTests {
    var draft: ElicitationDraft {
        ElicitationDraft(
            fields: FormField.fields(
                schema: Fixtures.formSchema, order: ["title", "project", "labels", "estimate", "notify"]))
    }

    @Test func readsTheSchemaInTheServersOrder() {
        let fields = draft.fields
        #expect(fields.map(\.key) == ["title", "project", "labels", "estimate", "notify"])
        #expect(fields.map(\.required) == [true, true, false, false, false])
        #expect(
            fields[1].kind
                == .choice([
                    FormChoice(value: .string("core"), label: "Core"),
                    FormChoice(value: .string("ios"), label: "iPhone app"),
                ]))
        #expect(
            fields[2].kind
                == .multi([
                    FormChoice(value: .string("security"), label: "Security"),
                    FormChoice(value: .string("chore"), label: "Chore"),
                ]))
        #expect(fields[3].kind == .number(integer: true) && fields[3].help == "In points")
        // A field the order doesn't name comes after; one it makes up doesn't show.
        let some = FormField.fields(schema: Fixtures.formSchema, order: ["notify", "nope", "notify"])
        #expect(some.first?.key == "notify" && some.count == 5)
        #expect(FormField.fields(schema: nil, order: ["title"]).isEmpty)
    }

    @Test func startsFromTheDefaultsAndSendsWhatIsFilledIn() throws {
        var draft = draft
        #expect(draft.entries == [.text("Dependency audit"), .choice(nil), .multi([]), .text(""), .bool(true)])
        #expect(throws: FormError(message: "Project is required.")) { try draft.content() }
        draft.pick(1, field: 1)
        #expect(
            try draft.content()
                == .object([
                    "title": .string("Dependency audit"), "project": .string("ios"), "notify": .bool(true),
                ]))
        draft.pick(1, field: 2)
        draft.pick(0, field: 2)
        draft.set(.text(" -3 "), field: 3)
        draft.set(.bool(false), field: 4)
        #expect(
            try draft.content()
                == .object([
                    "title": .string("Dependency audit"), "project": .string("ios"),
                    "labels": .array([.string("security"), .string("chore")]), "estimate": .int(-3),
                    "notify": .bool(false),
                ]))
        draft.set(.text("3.5"), field: 3)
        #expect(throws: FormError(message: "Estimate must be a whole number.")) { try draft.content() }
        draft.set(.text("  "), field: 0)
        #expect(throws: FormError(message: "Title is required.")) { try draft.content() }
    }

    @Test func numbersTakeADecimalComma() throws {
        let field = FormField(
            key: "ratio", label: "Ratio", help: nil, required: false, kind: .number(integer: false), fallback: .double(0.5))
        var draft = ElicitationDraft(fields: [field])
        #expect(try draft.content() == .object(["ratio": .double(0.5)]))
        draft.set(.text("1,25"), field: 0)
        #expect(try draft.content() == .object(["ratio": .double(1.25)]))
        for wrong in ["1,2,3", "nan", "inf", "ten"] {
            draft.set(.text(wrong), field: 0)
            #expect(throws: FormError(message: "Ratio must be a number.")) { try draft.content() }
        }
        draft.set(.text(""), field: 0)
        #expect(try draft.content() == .object([:]))
    }

    @Test func anOptionalChoiceCanBeTakenBack() {
        var fields = draft.fields
        fields[1].required = false
        var draft = ElicitationDraft(fields: fields)
        draft.pick(0, field: 1)
        draft.pick(0, field: 1)
        #expect(draft.entries[1] == .choice(nil))
    }

    @Test func opensOnlyWebPages() {
        func page(_ url: String?) -> URL? {
            RemoteItem.Elicitation(requestId: "e", server: "s", message: "m", url: url, decision: .pending).page
        }
        #expect(page("https://example.com/authorize?x=1") != nil)
        #expect(page("HTTP://example.com") != nil)
        for url in ["tel:123", "girard-pair:v1?x=1", "javascript:alert(1)", "https://", "not a url", nil] {
            #expect(page(url) == nil)
        }
    }
}
