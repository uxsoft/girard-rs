import Foundation
import Testing

@testable import GirardKit

@Suite struct NoiseTests {
    /// Reproduces `noise_session.json` (KK) and `noise_pair.json` (IKpsk2)
    /// byte for byte from their fixed keys and ephemerals.
    @Test(arguments: ["noise_session.json", "noise_pair.json"])
    func vectors(file: String) throws {
        let vector = try Vectors.load(file)
        let keys = try Vectors.Keys(vector)
        let pairing = file == "noise_pair.json"
        #expect(vector["pattern"] as? String == (pairing ? Noise.pairPattern : Noise.sessionPattern))
        #expect(Noise.prologue(pairing: pairing, host: keys.hostId) == (try hex(vector["prologue"])))

        let device = try keys.device().noise
        let host = try keys.host().noise
        #expect(device.publicKey == (try keys.bytes("device_noise_public")))
        #expect(host.publicKey == (try keys.bytes("host_noise_public")))
        let secret = try keys.bytes("pairing_secret")
        var controller = try Handshake(
            side: pairing
                ? .pairController(device: device, hostPublic: host.publicKey, secret: secret)
                : .sessionController(device: device, hostPublic: host.publicKey),
            host: keys.hostId, ephemeral: keys.bytes("device_ephemeral_private"))
        var responder = try Handshake(
            side: pairing
                ? .pairHost(host: host, secret: secret) : .sessionHost(host: host, devicePublic: device.publicKey),
            host: keys.hostId, ephemeral: keys.bytes("host_ephemeral_private"))

        let handshake = try #require(vector["handshake"] as? [[String: Any]])
        let m1 = try controller.write(hex(handshake[0]["payload"]))
        #expect(m1.hex == handshake[0]["message"] as? String)
        #expect(try responder.read(m1) == (try hex(handshake[0]["payload"])))
        let m2 = try responder.write(hex(handshake[1]["payload"]))
        #expect(m2.hex == handshake[1]["message"] as? String)
        #expect(try controller.read(m2) == (try hex(handshake[1]["payload"])))
        #expect(controller.isFinished && responder.isFinished)

        var c = try controller.intoSession()
        var h = try responder.intoSession()
        #expect(c.handshakeHash.hex == vector["handshake_hash"] as? String)
        #expect(h.handshakeHash == c.handshakeHash)
        #expect(h.remoteStatic == device.publicKey)
        #expect(c.remoteStatic == host.publicKey)

        for entry in try #require(vector["transport"] as? [[String: Any]]) {
            let plaintext = try hex(entry["plaintext"])
            let fromController = entry["from"] as? String == "controller"
            let ciphertext = fromController ? try c.seal(plaintext) : try h.seal(plaintext)
            #expect(ciphertext.hex == entry["ciphertext"] as? String)
            let opened = fromController ? try h.open(ciphertext) : try c.open(ciphertext)
            #expect(opened == plaintext)
        }

        if let code = vector["confirmation_code"] as? String {
            #expect(Pairing.confirmationCode(handshakeHash: c.handshakeHash) == code)
        }
    }

    @Test func pairingFailsWithTheWrongSecret() throws {
        let host = NoiseKeypair.generate()
        let device = NoiseKeypair.generate()
        let id = HostId("abcdefghijklmnopqrstuvwxyz")
        var c = try Handshake(
            side: .pairController(device: device, hostPublic: host.publicKey, secret: Data(repeating: 1, count: 32)),
            host: id)
        var h = try Handshake(side: .pairHost(host: host, secret: Data(repeating: 2, count: 32)), host: id)
        let m1 = try c.write()
        _ = try h.read(m1)
        let m2 = try h.write()
        #expect(throws: ProtocolError.decrypt) { try c.read(m2) }
    }

    @Test func sessionsAreBoundToTheHostIdAndTheDevice() throws {
        let host = NoiseKeypair.generate()
        let device = NoiseKeypair.generate()
        let id = HostId("abcdefghijklmnopqrstuvwxyz")
        var c = try Handshake(side: .sessionController(device: device, hostPublic: host.publicKey), host: id)
        var other = try Handshake(
            side: .sessionHost(host: host, devicePublic: device.publicKey), host: HostId("zzzzzzzzzzzzzzzzzzzzzzzzzz"))
        #expect(throws: ProtocolError.decrypt) { try other.read(try c.write()) }

        var stranger = try Handshake(
            side: .sessionController(device: NoiseKeypair.generate(), hostPublic: host.publicKey), host: id)
        var h = try Handshake(side: .sessionHost(host: host, devicePublic: device.publicKey), host: id)
        #expect(throws: ProtocolError.decrypt) { try h.read(try stranger.write()) }
    }

    @Test func transportRejectsTamperingAndOversizedMessages() throws {
        let host = NoiseKeypair.generate()
        let device = NoiseKeypair.generate()
        let id = HostId("abcdefghijklmnopqrstuvwxyz")
        var c = try Handshake(side: .sessionController(device: device, hostPublic: host.publicKey), host: id)
        var h = try Handshake(side: .sessionHost(host: host, devicePublic: device.publicKey), host: id)
        _ = try h.read(try c.write())
        _ = try c.read(try h.write())
        var cs = try c.intoSession()
        var hs = try h.intoSession()
        #expect(try hs.open(cs.seal(Data("up".utf8))) == Data("up".utf8))
        #expect(try cs.open(hs.seal(Data("down".utf8))) == Data("down".utf8))
        var bad = try cs.seal(Data("x".utf8))
        bad[bad.startIndex] ^= 1
        #expect(throws: ProtocolError.decrypt) { try hs.open(bad) }
        #expect(throws: ProtocolError.tooLarge) { try cs.seal(Data(count: Noise.maxPlaintext + 1)) }
    }

    @Test func writingOutOfTurnFails() throws {
        let host = NoiseKeypair.generate()
        var h = try Handshake(
            side: .sessionHost(host: host, devicePublic: NoiseKeypair.generate().publicKey), host: HostId("h"))
        #expect(throws: ProtocolError.self) { try h.write() }
    }
}
