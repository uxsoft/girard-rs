import Foundation
import Testing

@testable import GirardKit

@Suite struct PairingTests {
    @Test func theOfferParses() throws {
        let vector = try Vectors.load("pairing.json")
        let keys = try Vectors.Keys(vector)
        let uri = try #require(vector["uri"] as? String)
        let expiresAt = try #require(vector["expires_at"] as? Int64)
        let offer = try PairingOffer.parse(uri, now: expiresAt)
        #expect(offer.relay == vector["relay"] as? String)
        #expect(offer.host == keys.hostId)
        #expect(offer.hostNoise == (try keys.bytes("host_noise_public")))
        #expect(offer.hostRelay == (try keys.bytes("host_relay_public")))
        #expect(offer.secret == (try keys.bytes("pairing_secret")))
        #expect(offer.expiresAt == expiresAt)
        #expect(offer.tokenHash.hex == (vector["token_hash"] as? String).map { "00" + $0 })  // broken on purpose
        // Encoding it again gives the host's URI exactly.
        #expect(offer.uri == uri)
    }

    @Test func parseCases() throws {
        let vector = try Vectors.load("pairing.json")
        let expiresAt = try #require(vector["expires_at"] as? Int64)
        for (ix, entry) in try #require(vector["parse"] as? [[String: Any]]).enumerated() {
            let uri = try #require(entry["uri"] as? String)
            let now = try #require(entry["now"] as? Int64)
            let accepted = try #require(entry["accepted"] as? Bool)
            let result = Result { try PairingOffer.parse(uri, now: now) }
            switch result {
            case .success:
                #expect(accepted, "case \(ix) should be refused")
            case .failure(let error):
                #expect(!accepted, "case \(ix): \(error)")
                if now > expiresAt {
                    #expect(error as? ProtocolError == .expired, "case \(ix)")
                }
            }
        }
    }

    @Test func relays() throws {
        let vector = try Vectors.load("pairing.json")
        for entry in try #require(vector["relays"] as? [[String: Any]]) {
            let relay = try #require(entry["relay"] as? String)
            let accepted = (try? checkRelay(relay)) != nil
            #expect(accepted == entry["accepted"] as? Bool, "\(relay)")
        }
        for bad in ["relay.example.com", "ws://[::2]:8080", "ws://10.127.0.1"] {
            #expect(throws: ProtocolError.self) { try checkRelay(bad) }
        }
        for good in ["wss://relay.example.com:8443/girard", "ws://LOCALHOST:1", "ws://127.8.9.10"] {
            #expect(throws: Never.self) { try checkRelay(good) }
        }
    }

    @Test func confirmationCodes() throws {
        let vector = try Vectors.load("pairing.json")
        for entry in try #require(vector["confirmation_codes"] as? [[String: Any]]) {
            let hash = try hex(entry["handshake_hash"])
            #expect(Pairing.confirmationCode(handshakeHash: hash) == entry["code"] as? String)
        }
    }

    @Test func aHostIdThatDoesNotMatchItsKeyIsRejected() throws {
        let vector = try Vectors.load("pairing.json")
        var offer = try PairingOffer.parse(try #require(vector["uri"] as? String), now: 0)
        offer.host = HostId("aaaaaaaaaaaaaaaaaaaaaaaaaa")
        #expect(throws: ProtocolError.malformed("host")) { try PairingOffer.parse(offer.uri, now: 0) }
    }

    @Test func idsAndKeysFollowFromTheFixture() throws {
        let keys = try Vectors.Keys(try Vectors.load("pairing.json"))
        let host = try keys.host()
        let device = try keys.device()
        #expect(host.relay.publicKey == (try keys.bytes("host_relay_public")))
        #expect(device.relay.publicKey == (try keys.bytes("device_relay_public")))
        #expect(HostId(relayPublic: host.relay.publicKey) == keys.hostId)
        #expect(device.deviceId == keys.deviceId)
    }
}
