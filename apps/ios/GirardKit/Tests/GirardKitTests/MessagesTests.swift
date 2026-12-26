import Foundation
import Testing

@testable import GirardKit

@Suite struct MessagesTests {
    /// Decodes `json` as `T` and encodes it again; the two must be the same
    /// JSON, ignoring key order.
    func roundTrip<T: Codable>(_ json: Any, as type: T.Type) throws -> T {
        let value = try ProtocolJSON.decode(type, from: jsonData(json))
        let again = try ProtocolJSON.encode(value)
        let expected = try canonicalJSON(json)
        #expect(try canonicalJSON(data: again) == expected, "\(T.self): \(expected)")
        return value
    }

    @Test func everyMessageRoundTrips() throws {
        let vector = try Vectors.load("messages.json")
        func entries(_ key: String) throws -> [Any] {
            try #require(vector[key] as? [Any])
        }
        for json in try entries("controller") {
            #expect(try roundTrip(json, as: ControllerMessage.self) != .unknown)
        }
        for json in try entries("host") {
            #expect(try roundTrip(json, as: HostMessage.self) != .unknown)
        }
        for json in try entries("relay") {
            #expect(try roundTrip(json, as: RelayMessage.self) != .unknown)
        }
        for json in try entries("relay_client") {
            #expect(try roundTrip(json, as: ClientMessage.self) != .unknown)
        }
        for json in try entries("push") {
            _ = try roundTrip(json, as: PushBody.self)
        }
        for json in try entries("push_forward") {
            _ = try roundTrip(json, as: ForwardPush.self)
        }
        for json in try entries("push_forward_result") {
            _ = try roundTrip(json, as: ForwardResult.self)
        }
    }

    @Test func requestsReadAsMethodAndParams() throws {
        let request = ControllerMessage.request(
            Request(id: 7, call: .sessionSend(sessionId: "s", text: "hi")))
        #expect(
            try canonicalJSON(data: ProtocolJSON.encode(request))
                == (try canonicalJSON([
                    "type": "request", "id": 7, "method": "session.send",
                    "params": ["session_id": "s", "text": "hi"],
                ])))
        let cleared = ControllerMessage.request(Request(id: 1, call: .deviceSetPush(apnsToken: nil)))
        #expect(
            try canonicalJSON(data: ProtocolJSON.encode(cleared))
                == #"{"id":1,"method":"device.set_push","params":{"apns_token":null,"finished":false},"type":"request"}"#)
        // A 1.1 controller sends no `finished`: finished turns stay off.
        let older = Data(#"{"type":"request","id":2,"method":"device.set_push","params":{"apns_token":"ab"}}"#.utf8)
        #expect(
            try ProtocolJSON.decode(ControllerMessage.self, from: older)
                == .request(Request(id: 2, call: .deviceSetPush(apnsToken: "ab", finished: false))))
    }

    /// Every `newer` example decodes, with the `unknown` it names.
    @Test func newerValuesDecodeAsUnknown() throws {
        let vector = try Vectors.load("messages.json")
        for entry in try #require(vector["newer"] as? [[String: Any]]) {
            let json = try jsonData(try #require(entry["json"]))
            let expect = try #require(entry["expect"] as? String)
            switch (entry["decode_as"] as? String, expect) {
            case ("host", "unknown"):
                #expect(try ProtocolJSON.decode(HostMessage.self, from: json) == .unknown)
            case ("host", "reply unknown"):
                guard case .response(let response) = try ProtocolJSON.decode(HostMessage.self, from: json) else {
                    Issue.record("not a response")
                    continue
                }
                #expect(response.ok == .unknown)
            case ("host", "event unknown"):
                #expect(try ProtocolJSON.decode(HostMessage.self, from: json) == .event(.unknown))
            case ("host", "role unknown"):
                guard case .welcome(let welcome) = try ProtocolJSON.decode(HostMessage.self, from: json) else {
                    Issue.record("not a welcome")
                    continue
                }
                #expect(welcome.role == .unknown)
                #expect(welcome.role.effective == .view)
            case ("host", "stage unknown"):
                guard case .event(.ticketChanged(let ticket)) = try ProtocolJSON.decode(HostMessage.self, from: json)
                else {
                    Issue.record("not a ticket event")
                    continue
                }
                #expect(ticket.stage == .unknown)
                #expect(ticket.canMoveTo == [.todo, .unknown])
            case ("host", "item unknown"):
                guard case .event(.items(_, let upserts, _)) = try ProtocolJSON.decode(HostMessage.self, from: json)
                else {
                    Issue.record("not an items event")
                    continue
                }
                #expect(upserts.map(\.item) == [.unknown])
            case ("host", "job state unknown"):
                guard case .event(.projectJob(let job)) = try ProtocolJSON.decode(HostMessage.self, from: json) else {
                    Issue.record("not a job event")
                    continue
                }
                #expect(job.state == .unknown)
            case ("host", "autopilot step unknown"):
                guard case .event(.boardChanged(_, let board)) = try ProtocolJSON.decode(HostMessage.self, from: json)
                else {
                    Issue.record("not a board event")
                    continue
                }
                #expect(board.current?.step == .unknown)
            case ("host", "error code unknown"):
                guard case .response(let response) = try ProtocolJSON.decode(HostMessage.self, from: json) else {
                    Issue.record("not a response")
                    continue
                }
                #expect(response.error?.code == .unknown)
            case ("controller", "unknown"):
                #expect(try ProtocolJSON.decode(ControllerMessage.self, from: json) == .unknown)
            case ("relay", "unknown"):
                #expect(try ProtocolJSON.decode(RelayMessage.self, from: json) == .unknown)
            case ("relay", "error code unknown"):
                guard case .error(let code, _) = try ProtocolJSON.decode(RelayMessage.self, from: json) else {
                    Issue.record("not an error")
                    continue
                }
                #expect(code == .unknown)
            case ("relay_client", "unknown"):
                #expect(try ProtocolJSON.decode(ClientMessage.self, from: json) == .unknown)
            case let (decodeAs, expect):
                Issue.record("no check for \(decodeAs ?? "?") / \(expect)")
            }
        }
    }

    /// A host answers requests it can't decode by id; the controller reads
    /// those answers, `unsupported` included.
    @Test func undecodableRequestsAreAnsweredByID() throws {
        let vector = try Vectors.load("messages.json")
        for entry in try #require(vector["undecodable"] as? [[String: Any]]) {
            let response = try #require(entry["response"] as? [String: Any])
            let expected = try #require((response["error"] as? [String: Any])?["code"] as? String)
            guard case .response(let decoded) = try roundTrip(response, as: HostMessage.self) else {
                Issue.record("not a response")
                continue
            }
            #expect(decoded.error?.code.rawValue == expected)
            #expect(decoded.id == response["id"] as? UInt64)
        }
    }

    @Test func unknownMethodsStillDecode() throws {
        let json = Data(#"{"type":"request","id":9,"method":"session.fork","params":{"session_id":"s"}}"#.utf8)
        #expect(
            try ProtocolJSON.decode(ControllerMessage.self, from: json)
                == .request(Request(id: 9, call: .unknown(method: "session.fork"))))
    }

    @Test func viewDevicesMayOnlyRead() {
        #expect(Call.attentionList.isReadOnly)
        #expect(Call.deviceSetPush(apnsToken: nil).isReadOnly)
        #expect(Call.deviceRename(name: "Phone").isReadOnly)
        #expect(!Call.sessionStop(sessionId: "s").isReadOnly)
        #expect(!Call.ticketMove(ticketId: "t", stage: .done).isReadOnly)
        #expect(Call.ticketGet(ticketId: "t").isReadOnly)
        #expect(Call.ticketAttachment(ticketId: "t", name: "a.png").isReadOnly)
        #expect(Call.sessionOptions(sessionId: "s").isReadOnly)
        #expect(!Call.ticketCreate(projectId: "p", title: "T", description: nil, stage: .backlog).isReadOnly)
        #expect(!Call.ticketEdit(ticketId: "t", title: "T", description: nil).isReadOnly)
        #expect(!Call.ticketDelete(ticketId: "t").isReadOnly)
        #expect(!Call.sessionConfigure(sessionId: "s", model: nil, mode: "plan").isReadOnly)
    }

    /// Since 1.4: pictures ride along as base64url, and only when there are some.
    @Test func picturesAreSentOnlyWhenThereAreSome() throws {
        let plain = Call.sessionSend(sessionId: "s", text: "hi")
        #expect(
            try canonicalJSON(data: ProtocolJSON.encode(Request(id: 1, call: plain)))
                == #"{"id":1,"method":"session.send","params":{"session_id":"s","text":"hi"}}"#)
        let photo = Call.sessionSend(
            sessionId: "s", text: "", images: [ImageUpload(mime: "image/jpeg", data: Data([0xff, 0xd8]))])
        #expect(
            try canonicalJSON(data: ProtocolJSON.encode(Request(id: 2, call: photo)))
                == #"{"id":2,"method":"session.send","params":{"images":[{"data":"_9g","mime":"image\/jpeg"}],"session_id":"s","text":""}}"#
        )
    }

    @Test func reviewAnswersCarryTheFindingsAsLeft() throws {
        let answer = Answer.review(
            findings: [ReviewFinding(checked: true, text: "Fix it", severity: "high")], send: true)
        #expect(
            try canonicalJSON(data: ProtocolJSON.encode(answer))
                == #"{"findings":[{"checked":true,"severity":"high","text":"Fix it"}],"kind":"review","send":true}"#)
        #expect(try ProtocolJSON.decode(Answer.self, from: ProtocolJSON.encode(answer)) == answer)
    }
}
