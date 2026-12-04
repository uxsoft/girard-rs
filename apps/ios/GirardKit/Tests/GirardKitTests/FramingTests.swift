import Foundation
import Testing

@testable import GirardKit

@Suite struct FramingTests {
    @Test func vectors() throws {
        let vector = try Vectors.load("framing.json")
        #expect(vector["max_chunk"] as? Int == Framing.maxChunk)
        #expect(vector["max_message"] as? Int == Framing.maxMessage)

        for example in try #require(vector["examples"] as? [[String: Any]]) {
            let message = try hex(example["message"])
            let frames = Framing.split(message)
            #expect(frames.map(\.hex) == example["frames"] as? [String])
            var reassembler = Reassembler()
            var out: Data?
            for frame in frames {
                out = try reassembler.push(frame)
            }
            #expect(out == message)
        }

        let lengths = try #require(vector["lengths"] as? [String: Any])
        for (name, length) in [("max_chunk", Framing.maxChunk), ("max_chunk_plus_one", Framing.maxChunk + 1)] {
            let expected = try #require(lengths[name] as? [[Int]])
            let frames = Framing.split(Data(count: length))
            #expect(frames.map { [Int($0.first!), $0.count] } == expected)
        }
    }

    @Test func messagesSurviveSplittingAtEveryBoundary() throws {
        for length in [0, 1, Framing.maxChunk - 1, Framing.maxChunk, Framing.maxChunk + 1, 3 * Framing.maxChunk] {
            let message = Data((0..<length).map { UInt8(truncatingIfNeeded: $0) })
            var reassembler = Reassembler()
            let frames = Framing.split(message)
            for frame in frames.dropLast() {
                #expect(frame.count <= Noise.maxPlaintext)
                #expect(try reassembler.push(frame) == nil)
            }
            #expect(try reassembler.push(frames.last!) == message, "length \(length)")
        }
    }

    @Test func aMalformedFrameBreaksTheStream() throws {
        for bad in [Data(), Data([7, 0x61, 0x62, 0x63])] {
            var reassembler = Reassembler()
            #expect(try reassembler.push(Data([Framing.more, 0x78])) == nil)
            #expect(throws: ProtocolError.malformed("frame")) { try reassembler.push(bad) }
            // Nothing of the broken stream comes out later.
            #expect(throws: ProtocolError.self) { try reassembler.push(Data([Framing.last, 0x7b, 0x7d])) }
        }
    }

    @Test func anOversizedMessageIsDroppedWhole() throws {
        let more = Data([Framing.more]) + Data(count: Framing.maxChunk)
        var reassembler = Reassembler()
        for _ in 0..<(Framing.maxMessage / Framing.maxChunk) {
            #expect(try reassembler.push(more) == nil)
        }
        #expect(throws: ProtocolError.tooLarge) { try reassembler.push(more) }
        // The rest of that message, its last frame included, is dropped...
        #expect(try reassembler.push(more) == nil)
        #expect(try reassembler.push(Data([Framing.last, 1, 1, 1])) == nil)
        // ...and the next message comes through whole.
        #expect(try reassembler.push(Data([Framing.last]) + Data("ok".utf8)) == Data("ok".utf8))
    }

    @Test func anOversizedLastFrameNeedsNoDiscarding() throws {
        let more = Data([Framing.more]) + Data(count: Framing.maxChunk)
        var reassembler = Reassembler()
        for _ in 0..<(Framing.maxMessage / Framing.maxChunk) {
            _ = try reassembler.push(more)
        }
        #expect(throws: ProtocolError.tooLarge) {
            try reassembler.push(Data([Framing.last]) + Data(count: Framing.maxChunk))
        }
        #expect(try reassembler.push(Data([Framing.last]) + Data("ok".utf8)) == Data("ok".utf8))
    }
}
