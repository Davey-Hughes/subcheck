import Foundation
import SubcheckCore

@MainActor
final class FakeMpvBackend: MpvBackend {
    enum RequestKind: Equatable {
        case getProperty(String)
        case setProperty(String, MpvValue)
        case command([String])
    }

    struct Request: Equatable {
        let replyID: UInt64
        let kind: RequestKind

        var text: String {
            switch kind {
            case let .getProperty(name):
                "get \(name)"
            case let .setProperty(name, value):
                "set \(name) \(Self.formatValue(value))"
            case let .command(args):
                args.joined(separator: " ")
            }
        }

        private static func formatValue(_ value: MpvValue) -> String {
            switch value {
            case let .bool(flag): flag ? "yes" : "no"
            case let .int(number): "\(number)"
            case let .double(number): "\(number)"
            case let .string(text): text
            }
        }
    }

    enum Holds {
        case nothing
        case loaded
        case stuck
    }

    static let unavailableError = "property unavailable"
    static let refusedError = "error running command"

    var isReady = false
    weak var delegate: (any MpvBackendDelegate)?

    private(set) var requests: [Request] = []
    private(set) var pauseRefreshCount = 0
    private(set) var stopCount = 0

    var holds: Holds = .nothing
    var heldPath = "/m/a.mkv"
    private var servedCount = 0
    private var stopPending = false

    var last: String {
        requests.last?.text ?? ""
    }

    var lastReplyID: UInt64 {
        requests.last?.replyID ?? 0
    }

    func getProperty(_ name: String, replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .getProperty(name)))
    }

    func setProperty(_ name: String, value: MpvValue, replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .setProperty(name, value)))
    }

    func command(_ args: [String], replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .command(args)))
    }

    func refreshPauseObserve() {
        pauseRefreshCount += 1
    }

    func stop() {
        stopCount += 1
        stopPending = true
    }

    func simulateReady() {
        isReady = true
        delegate?.mpvReady()
    }

    func answerLast(value: MpvValue? = nil, error: String? = nil) {
        guard let request = requests.last else { return }
        delegate?.mpvAnswered(replyID: request.replyID, error: error, value: value)
    }

    @discardableResult
    func answerOpening(path: String? = nil, paused: Bool = true) -> [String] {
        var asked: [String] = [last]
        if let path {
            answerLast(value: .string(path))
            asked.append(last)
            answerLast(value: .bool(paused))
        } else {
            answerLast(error: Self.unavailableError)
        }
        asked.append(last)
        answerLast()
        return asked
    }

    func serve() {
        var shouldEnd = stopPending && holds == .loaded
        stopPending = false
        while servedCount < requests.count {
            let request = requests[servedCount]
            servedCount += 1
            switch request.kind {
            case let .command(args) where args == ["stop"]:
                stopPending = true
                shouldEnd = shouldEnd || holds == .loaded
                delegate?.mpvAnswered(replyID: request.replyID, error: nil, value: nil)
            case .getProperty("path") where holds == .nothing:
                delegate?.mpvAnswered(replyID: request.replyID, error: Self.unavailableError, value: nil)
            case .getProperty("path"):
                delegate?.mpvAnswered(replyID: request.replyID, error: nil, value: .string(heldPath))
            default:
                delegate?.mpvAnswered(replyID: request.replyID, error: nil, value: nil)
            }
        }
        if shouldEnd {
            endHeld()
        }
    }

    func shareAnswers() {
        if holds == .stuck && stopCount > 0 {
            endHeld()
        }
    }

    private func endHeld() {
        holds = .nothing
        delegate?.mpvEndFile(.stopped)
    }
}
