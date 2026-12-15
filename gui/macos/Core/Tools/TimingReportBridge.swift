import Foundation
import Observation

/// Timing-specific `ToolReportBridge` driving Check Timing…, mapping `TimingFileReport` events and `--sync` commands.
@MainActor
@Observable
public final class TimingReportBridge: ToolReportBridge {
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

    public private(set) var shiftedCount: Int = 0
    public private(set) var partialCount: Int = 0
    public private(set) var conflictCount: Int = 0
    public private(set) var unclearCount: Int = 0
    public private(set) var inSyncCount: Int = 0

    @ObservationIgnored private var timingFiles: [TimingFileReport] = []

    public override init() {
        super.init()
    }

    isolated deinit {
        closeTool()
    }

    public override func buildRequest(paths: [String]) -> ToolRequest {
        .timing(paths: paths, langs: parseToolLangs(input: _langsText))
    }

    public override func resetToolState() {
        shiftedCount = 0
        partialCount = 0
        conflictCount = 0
        unclearCount = 0
        inSyncCount = 0
        timingFiles.removeAll()
    }

    public override func handleToolEvent(_ event: ToolEvent) {
        guard case let .timingFile(done, total, report) = event else {
            return
        }
        timingFiles.append(report)

        var tracks: [ToolTrackEntry] = []
        if report.error == nil {
            tracks.reserveCapacity(report.tracks.count)
            for track in report.tracks {
                switch track.verdictKind {
                case .inSync:
                    inSyncCount += 1
                case .shifted:
                    shiftedCount += 1
                case .partial:
                    partialCount += 1
                case .conflict:
                    conflictCount += 1
                case .unclear:
                    unclearCount += 1
                case .readError:
                    addErrorCount()
                case .tooFew, .unsupported:
                    break
                }
                tracks.append(Self.toToolTrack(track))
            }
        }

        let entry = ToolFileEntry(
            path: report.path,
            label: report.label,
            truncatedWarning: report.truncatedWarning ?? "",
            errorText: Self.normalizedError(report.error),
            emptyBadge: "0 tracks",
            emptyLabel: "no text tracks",
            emptyDetail: "no text subtitle tracks to check",
            renderedText: report.renderedText,
            renderedVerboseText: report.renderedVerboseText,
            tracks: tracks,
            fileDetail: .timing(videoFps: report.videoFps, cutsSummary: report.cutsSummary)
        )
        recordFileResult(done: done, total: total, entry: entry)
    }

    public override func buildSummaryText() -> String {
        var details: [String] = []
        if shiftedCount > 0 {
            details.append("\(shiftedCount) shifted")
        }
        if partialCount > 0 {
            details.append("\(partialCount) partial")
        }
        if conflictCount > 0 {
            details.append(Words.counted(UInt64(conflictCount), one: "conflict", many: "conflicts"))
        }
        if unclearCount > 0 {
            details.append("\(unclearCount) unclear")
        }
        if inSyncCount > 0 {
            details.append("\(inSyncCount) in sync")
        }
        return formatSummary(details: details)
    }

    public override func allSyncCommands() -> String {
        formatTimingSyncCommands(files: timingFiles)
    }

    private static func verdictKindString(_ kind: TimingVerdictKind) -> String {
        switch kind {
        case .inSync: "inSync"
        case .shifted: "shifted"
        case .partial: "partial"
        case .conflict: "conflict"
        case .tooFew: "tooFew"
        case .unclear: "unclear"
        case .unsupported: "unsupported"
        case .readError: "readError"
        }
    }

    private static func toToolTrack(_ track: TimingTrackReport) -> ToolTrackEntry {
        ToolTrackEntry(
            trackId: track.trackId,
            trackName: track.trackName,
            verdictKind: verdictKindString(track.verdictKind),
            verdictLabel: track.verdictLabel,
            isIssue: track.isIssue,
            syncCommand: track.syncCommand ?? "",
            detail: track.detail ?? "",
            payload: .timing(
                TimingTrackDetail(
                    verdictKind: track.verdictKind,
                    ownVerdictLabel: track.ownVerdictLabel,
                    stretches: track.stretches,
                    rivalNote: track.rivalNote,
                    sharedNote: track.sharedNote,
                    mixedNote: track.mixedNote,
                    offsetHeaders: track.offsetHeaders,
                    styleRows: track.styleRows,
                    widePeaks: track.widePeaks,
                    sid: track.sid,
                    sampleMs: track.sampleMs,
                    sampleExactFrame: track.sampleExactFrame
                )
            )
        )
    }
}
