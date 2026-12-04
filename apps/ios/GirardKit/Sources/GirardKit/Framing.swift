import Foundation

/// Splitting messages into Noise-sized frames (`remote_protocol::framing`).
///
/// Each frame's plaintext is one flag byte and up to ``maxChunk`` bytes of
/// the message: `0x01` marks the last frame, `0x00` one that more follow.
/// A session carries one message at a time in order, so frames need no ids.
public enum Framing {
    public static let last: UInt8 = 0x01
    public static let more: UInt8 = 0x00
    public static let maxChunk = Noise.maxPlaintext - 1
    /// The largest message either side accepts once reassembled.
    public static let maxMessage = 16 * 1024 * 1024

    /// The frame plaintexts for `message`, each to be sealed in turn.
    public static func split(_ message: Data) -> [Data] {
        split(message, chunk: maxChunk)
    }

    static func split(_ message: Data, chunk: Int) -> [Data] {
        if message.isEmpty {
            return [Data([last])]
        }
        let bytes = Data(message)
        var frames: [Data] = []
        var start = 0
        while start < bytes.count {
            let end = min(start + chunk, bytes.count)
            frames.append(Data([end == bytes.count ? last : more]) + bytes[start..<end])
            start = end
        }
        return frames
    }
}

/// Collects frame plaintexts back into messages.
///
/// A message over ``Framing/maxMessage`` is refused once with
/// ``ProtocolError/tooLarge``, and the rest of its frames are dropped up to
/// its last one, so the session carries on with the next message. A
/// malformed frame (empty, or with an unknown flag) means the peer is
/// broken: it is refused with ``ProtocolError/malformed(_:)`` and so is every
/// frame after it, so callers must close the session.
public struct Reassembler: Sendable {
    private enum State { case collecting, discarding, broken }

    private var buffer = Data()
    private var state = State.collecting

    public init() {}

    /// Adds one opened frame; returns the message it completes.
    public mutating func push(_ frame: Data) throws -> Data? {
        if state == .broken {
            throw ProtocolError.malformed("frame after a malformed frame")
        }
        guard let flag = frame.first, flag == Framing.last || flag == Framing.more else {
            buffer = Data()
            state = .broken
            throw ProtocolError.malformed("frame")
        }
        let data = frame.dropFirst()
        if state == .discarding {
            if flag == Framing.last {
                state = .collecting
            }
            return nil
        }
        if buffer.count + data.count > Framing.maxMessage {
            buffer = Data()
            if flag == Framing.more {
                state = .discarding
            }
            throw ProtocolError.tooLarge
        }
        buffer.append(data)
        guard flag == Framing.last else { return nil }
        defer { buffer = Data() }
        return buffer
    }
}
