import Foundation

/// Typed value exchanged with `libmpv` properties and async replies.
public enum MpvValue: Equatable, Hashable, Sendable {
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)

    /// Returns the boolean payload if this value is `.bool`.
    public var boolValue: Bool? {
        guard case let .bool(value) = self else { return nil }
        return value
    }

    /// Returns the floating-point payload if this value is `.double` or `.int`.
    public var doubleValue: Double? {
        switch self {
        case let .double(value): value
        case let .int(value): Double(value)
        case .bool, .string: nil
        }
    }

    /// Returns the string payload if this value is `.string`.
    public var stringValue: String? {
        guard case let .string(value) = self else { return nil }
        return value
    }
}

/// Reason `libmpv` reported a file ended.
public enum MpvEndReason: Equatable, Hashable, Sendable {
    case eof
    case stopped
    case error
}

/// Ordered `libmpv` events delivered from an `MpvBackend` to `PlayerPort`.
@MainActor
public protocol MpvBackendDelegate: AnyObject {
    func mpvReady()
    func mpvAnswered(replyID: UInt64, error: String?, value: MpvValue?)
    func mpvPlaybackRestart()
    func mpvTimePosChanged(_ seconds: Double?)
    func mpvPauseChanged(_ paused: Bool)
    func mpvVoConfiguredChanged(_ configured: Bool)
    func mpvEndFile(_ reason: MpvEndReason)
}

/// Abstract `libmpv` backend driven one serialized request at a time by `PlayerPort`.
@MainActor
public protocol MpvBackend: AnyObject {
    var isReady: Bool { get }
    var delegate: (any MpvBackendDelegate)? { get set }

    func getProperty(_ name: String, replyID: UInt64)
    func setProperty(_ name: String, value: MpvValue, replyID: UInt64)
    func command(_ args: [String], replyID: UInt64)
    func refreshPauseObserve()
    func stop()
}
