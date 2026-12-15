import Foundation
import Observation

/// Audio-specific `ToolReportBridge` driving Check Audio Sync…, mapping `AudioFileReport` events and `--sync` commands.
@MainActor
@Observable
public final class AudioReportBridge: ToolReportBridge {
    public private(set) var offCount: Int = 0
    public private(set) var followsOffCount: Int = 0
    public private(set) var driftsCount: Int = 0
    public private(set) var tooQuietCount: Int = 0
    public private(set) var inSyncCount: Int = 0
    public private(set) var referenceCount: Int = 0
    public private(set) var aloneCount: Int = 0

    @ObservationIgnored private var audioFiles: [AudioFileReport] = []

    public override init() {
        super.init()
    }

    isolated deinit {
        closeTool()
    }

    public override func buildRequest(paths: [String]) -> ToolRequest {
        .audio(paths: paths)
    }

    public override func resetToolState() {
        offCount = 0
        followsOffCount = 0
        driftsCount = 0
        tooQuietCount = 0
        inSyncCount = 0
        referenceCount = 0
        aloneCount = 0
        audioFiles.removeAll()
    }

    public override func handleToolEvent(_ event: ToolEvent) {
        guard case let .audioFile(done, total, report) = event else {
            return
        }
        audioFiles.append(report)

        var emptyBadge = "0 tracks"
        var emptyLabel = "no audio tracks"
        var emptyDetail = "no audio tracks"
        if let reason = report.emptyReason {
            emptyDetail = reason
            if reason.hasPrefix("one audio track") {
                emptyBadge = "1 track"
                emptyLabel = "1 audio track"
            }
        }

        var tracks: [ToolTrackEntry] = []
        if report.error == nil {
            tracks.reserveCapacity(report.tracks.count)
            for track in report.tracks {
                switch track.verdictKind {
                case .reference:
                    referenceCount += 1
                case .inSync:
                    inSyncCount += 1
                case .followsOff:
                    followsOffCount += 1
                case .off:
                    offCount += 1
                case .drifts:
                    driftsCount += 1
                case .tooQuiet:
                    tooQuietCount += 1
                case .alone:
                    aloneCount += 1
                case .matched:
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
            emptyBadge: emptyBadge,
            emptyLabel: emptyLabel,
            emptyDetail: emptyDetail,
            renderedText: report.renderedText,
            renderedVerboseText: report.renderedVerboseText,
            tracks: tracks
        )
        recordFileResult(done: done, total: total, entry: entry)
    }

    public override func buildSummaryText() -> String {
        var details: [String] = []
        if offCount > 0 {
            details.append("\(offCount) off")
        }
        if followsOffCount > 0 {
            details.append("\(followsOffCount) follows")
        }
        if driftsCount > 0 {
            details.append("\(driftsCount) drifts")
        }
        if tooQuietCount > 0 {
            details.append("\(tooQuietCount) too quiet")
        }
        if inSyncCount > 0 {
            details.append("\(inSyncCount) in sync")
        }
        return formatSummary(details: details)
    }

    public override func allSyncCommands() -> String {
        formatAudioSyncCommands(files: audioFiles)
    }

    private static func verdictKindString(_ kind: AudioVerdictKind) -> String {
        switch kind {
        case .reference: "reference"
        case .inSync: "inSync"
        case .followsOff: "followsOff"
        case .off: "off"
        case .drifts: "drifts"
        case .matched: "matched"
        case .alone: "alone"
        case .tooQuiet: "tooQuiet"
        }
    }

    private static func toToolTrack(_ track: AudioTrackReport) -> ToolTrackEntry {
        ToolTrackEntry(
            trackId: track.trackId,
            trackName: track.trackName,
            verdictKind: verdictKindString(track.verdictKind),
            verdictLabel: track.verdictLabel,
            isIssue: track.isIssue,
            syncCommand: track.syncCommand ?? "",
            detail: "",
            payload: .audio(
                AudioTrackDetail(
                    verdictKind: track.verdictKind,
                    referenceTrackId: track.referenceTrackId,
                    altSyncCommand: track.altSyncCommand,
                    adviceNote: track.adviceNote,
                    languageNote: track.languageNote,
                    unclearWindows: track.unclearWindows,
                    pairWindows: track.pairWindows,
                    aid: track.aid
                )
            )
        )
    }
}
