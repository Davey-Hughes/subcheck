import Foundation
import Observation

/// Retime-specific `ToolReportBridge` driving Preview ASR Retime…, exposing `[asr]` preflight gating and cue metrics.
@MainActor
@Observable
public final class RetimeReportBridge: ToolReportBridge {
    private var _langsText: String = ""
    public var langsText: String {
        get { _langsText }
        set {
            guard !running, newValue != _langsText else {
                return
            }
            _langsText = newValue
        }
    }

    public private(set) var preflightReady: Bool = false
    public private(set) var blockedReason: String = ""
    public private(set) var backendLabel: String = ""
    public private(set) var retimedCount: Int = 0
    public private(set) var alignedCount: Int = 0
    public private(set) var skippedCount: Int = 0
    public private(set) var flaggedCueCount: Int = 0

    public override init() {
        super.init()
        refreshPreflight()
    }

    isolated deinit {
        closeTool()
    }

    /// Re-evaluates `[asr]` configuration via `retimePreflight()`.
    public func refreshPreflight() {
        let pre = retimePreflight()
        let nextReady = pre.ready
        let nextBackend = pre.backendLabel ?? ""
        let nextBlocked = pre.ready ? "" : (pre.error ?? "ASR is not configured.")
        if nextReady != preflightReady {
            preflightReady = nextReady
        }
        if nextBackend != backendLabel {
            backendLabel = nextBackend
        }
        if nextBlocked != blockedReason {
            blockedReason = nextBlocked
        }
    }

    public override func canStart() -> Bool {
        preflightReady
    }

    public override func buildRequest(paths: [String]) -> ToolRequest {
        .retime(paths: paths, langs: parseToolLangs(input: _langsText))
    }

    public override func resetToolState() {
        retimedCount = 0
        alignedCount = 0
        skippedCount = 0
        flaggedCueCount = 0
    }

    public override func handleToolEvent(_ event: ToolEvent) {
        guard case let .retimeFile(done, total, report) = event else {
            return
        }

        var tracks: [ToolTrackEntry] = []
        if report.error == nil {
            tracks.reserveCapacity(report.tracks.count)
            for track in report.tracks {
                switch track.verdictKind {
                case .retimed:
                    retimedCount += 1
                case .alreadyAligned:
                    alignedCount += 1
                case .skipped:
                    skippedCount += 1
                case .readError:
                    addErrorCount()
                case .unsupportedFormat, .noDialogue, .noMatchingAudio:
                    break
                }
                flaggedCueCount += Int(track.flaggedCount)
                tracks.append(Self.toToolTrack(track))
            }
        }

        let entry = ToolFileEntry(
            path: report.path,
            label: report.label,
            truncatedWarning: report.truncatedWarning ?? "",
            errorText: Self.normalizedError(report.error),
            emptyBadge: "0 tracks",
            emptyLabel: "no subtitle tracks",
            emptyDetail: "no subtitle tracks to check",
            renderedText: report.renderedText,
            renderedVerboseText: report.renderedVerboseText,
            tracks: tracks
        )
        recordFileResult(done: done, total: total, entry: entry)
    }

    public override func buildSummaryText() -> String {
        var details: [String] = []
        if retimedCount > 0 {
            details.append("\(retimedCount) retimed")
        }
        if alignedCount > 0 {
            details.append("\(alignedCount) aligned")
        }
        if skippedCount > 0 {
            details.append("\(skippedCount) skipped")
        }
        return formatSummary(details: details)
    }

    private static func verdictKindString(_ kind: RetimeVerdictKind) -> String {
        switch kind {
        case .retimed: "retimed"
        case .alreadyAligned: "alreadyAligned"
        case .skipped: "skipped"
        case .unsupportedFormat: "unsupportedFormat"
        case .noDialogue: "noDialogue"
        case .noMatchingAudio: "noMatchingAudio"
        case .readError: "readError"
        }
    }

    private static func toToolTrack(_ track: RetimeTrackReport) -> ToolTrackEntry {
        ToolTrackEntry(
            trackId: track.trackId,
            trackName: track.trackName,
            verdictKind: verdictKindString(track.verdictKind),
            verdictLabel: track.verdictLabel,
            isIssue: track.isIssue,
            syncCommand: "",
            detail: track.detail ?? "",
            payload: .retime(
                RetimeTrackDetail(
                    verdictKind: track.verdictKind,
                    pairedTracks: track.pairedTracks,
                    audioTrackId: track.audioTrackId,
                    audioName: track.audioName,
                    wordMatchPct: track.wordMatchPct,
                    matchedWords: track.matchedWords,
                    totalWords: track.totalWords,
                    hasVad: track.hasVad,
                    totalCues: track.totalCues,
                    untouchedBlocks: track.untouchedBlocks,
                    medianMoveMs: track.medianMoveMs,
                    p90MoveMs: track.p90MoveMs,
                    maxMoveMs: track.maxMoveMs,
                    vadConfirmed: track.vadConfirmed,
                    wordOnly: track.wordOnly,
                    gapFilled: track.gapFilled,
                    shifted: track.shifted,
                    sound: track.sound,
                    flaggedCount: track.flaggedCount,
                    skipReason: track.skipReason,
                    flaggedCues: track.flaggedCues,
                    sid: track.sid,
                    audioAid: track.audioAid,
                    sampleMs: track.sampleMs
                )
            )
        )
    }
}
