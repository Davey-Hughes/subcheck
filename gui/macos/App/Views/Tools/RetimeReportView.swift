import AppKit
import SubcheckCore
import SwiftUI

/// Formatting and palette mapping helpers for Preview ASR Retime… rows and inspector metrics.
@MainActor
enum RetimeReportFormatting {
    static func verdictColor(
        kind: String,
        isError: Bool,
        isEmpty: Bool,
        palette: PaletteColors
    ) -> Color {
        if isError {
            return palette.error
        }
        if isEmpty {
            return Color.primary.opacity(0.65)
        }
        switch kind {
        case "alreadyAligned":
            return palette.added
        case "retimed", "skipped":
            return palette.warn
        case "readError":
            return palette.error
        case "unsupportedFormat", "noDialogue", "noMatchingAudio":
            return Color.primary.opacity(0.65)
        default:
            return Color.primary.opacity(0.75)
        }
    }

    static func rowTitle(for row: ToolReportRow) -> String {
        if row.isError {
            return row.errorText.isEmpty ? "File error" : row.errorText
        }
        if row.isEmptyFile {
            return "No subtitle tracks"
        }
        return "Track \(row.trackId ?? 0) · \(row.trackName)"
    }

    static func blockedBannerText(preflightReady: Bool, blockedReason: String) -> String {
        guard !preflightReady else {
            return ""
        }
        return blockedReason.isEmpty ? "ASR is not configured." : blockedReason
    }

    static func pairedTracksLine(_ pairedTracks: [RetimePairedTrack]) -> String {
        guard !pairedTracks.isEmpty else {
            return ""
        }
        let formatted = pairedTracks.map { pt in
            pt.trackName.isEmpty ? "Track \(pt.trackId)" : "Track \(pt.trackId) (\(pt.trackName))"
        }
        return "Paired tracks: \(formatted.joined(separator: ", "))"
    }

    static func matchSummaryLine(_ detail: RetimeTrackDetail) -> String {
        var parts: [String] = []
        if let audioId = detail.audioTrackId {
            let audioName = detail.audioName ?? ""
            if audioName.isEmpty {
                parts.append("Audio track \(audioId)")
            } else {
                parts.append("Audio track \(audioId) (\(audioName))")
            }
        }
        if let pct = detail.wordMatchPct {
            if let matched = detail.matchedWords, let total = detail.totalWords {
                parts.append("\(pct)% word match (\(matched)/\(total) words)")
            } else if let matched = detail.matchedWords {
                parts.append("\(pct)% word match (\(matched) matched)")
            } else {
                parts.append("\(pct)% word match")
            }
        }
        if let hasVad = detail.hasVad {
            parts.append(hasVad ? "VAD" : "no VAD")
        }
        return parts.joined(separator: " · ")
    }

    static func moveStatsLine(_ detail: RetimeTrackDetail) -> String {
        guard let median = detail.medianMoveMs,
              let p90 = detail.p90MoveMs,
              let maxMove = detail.maxMoveMs
        else {
            return ""
        }
        return "Moves: median \(median) ms · p90 \(p90) ms · max \(maxMove) ms"
    }

    static func placementBreakdownLine(_ detail: RetimeTrackDetail) -> String {
        guard let vadConfirmed = detail.vadConfirmed,
              let wordOnly = detail.wordOnly,
              let gapFilled = detail.gapFilled,
              let shifted = detail.shifted,
              let sound = detail.sound
        else {
            return ""
        }
        let total = detail.totalCues ?? 0
        return "Cues (\(total)): \(vadConfirmed) VAD-confirmed, \(wordOnly) word-only, \(gapFilled) gap-filled, \(shifted) shifted, \(sound) sound"
    }

    static func cueHeaderLine(_ cue: RetimeCueItem) -> String {
        let sign = cue.moveMs >= 0 ? "+" : ""
        return "#\(cue.cueNumber) · \(cue.oldRange) → \(cue.newRange) (\(sign)\(cue.moveMs) ms)"
    }

    static func headerVideoRequest(for row: ToolReportRow, detail: RetimeTrackDetail) -> ToolVideoRequest? {
        makeVideoRequest(
            for: row,
            sid: detail.sid,
            aid: detail.audioAid,
            atMs: detail.sampleMs
        )
    }

    static func cueVideoRequest(
        for row: ToolReportRow,
        detail: RetimeTrackDetail,
        cue: RetimeCueItem
    ) -> ToolVideoRequest? {
        makeVideoRequest(
            for: row,
            sid: detail.sid,
            aid: detail.audioAid,
            atMs: cue.newStartMs
        )
    }

    private static func makeVideoRequest(
        for row: ToolReportRow,
        sid: UInt64?,
        aid: UInt64?,
        atMs: Int64?
    ) -> ToolVideoRequest? {
        guard let sid, sid > 0,
              let atMs, atMs >= 0
        else {
            return nil
        }
        return ToolVideoRequest(
            file: row.path,
            atMs: atMs,
            exactFrame: false,
            sid: sid,
            aid: aid,
            play: false,
            forcePause: false,
            title: ToolVideoFormatting.title(for: row),
            audioChoices: []
        )
    }
}

/// Factory creating the non-modal Preview ASR Retime… `ReportWindowShell`.
@MainActor
enum RetimeReportWindow {
    static func makeShell(
        bridge: RetimeReportBridge = RetimeReportBridge(),
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        onShowInVideo: @escaping @MainActor (ToolVideoRequest) -> Void = { _ in }
    ) -> ReportWindowShell {
        ReportWindowShell(
            toolKey: "retime",
            toolTitle: "Preview ASR Retime",
            defaultReportFilename: "retime-report.txt",
            copyCommandsLabel: "",
            bridge: bridge,
            settings: settings,
            geometryStore: geometryStore,
            blockedMessage: {
                RetimeReportFormatting.blockedBannerText(
                    preflightReady: bridge.preflightReady,
                    blockedReason: bridge.blockedReason
                )
            },
            onBeforeOpen: {
                bridge.refreshPreflight()
            },
            optionsContent: {
                RetimeReportOptionsView(bridge: bridge, settings: settings)
            },
            rowContent: { row, _, _ in
                RetimeReportRowView(row: row, settings: settings)
            },
            inspectorContent: { row in
                RetimeReportInspectorView(
                    row: row,
                    settings: settings,
                    onShowInVideo: onShowInVideo
                )
            }
        )
    }
}

/// Top-bar options slot for Preview ASR Retime… showing `Languages:` and the configured ASR backend label.
struct RetimeReportOptionsView: View {
    let bridge: RetimeReportBridge
    let settings: AppSettings

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = Font.system(size: pointSize)

        HStack(spacing: 6) {
            Text("Languages:")
                .font(baseFont)
                .fixedSize()
                .layoutPriority(2)

            ToolLanguagesField(
                text: Binding(
                    get: { bridge.langsText },
                    set: { bridge.langsText = $0 }
                ),
                enabled: !bridge.running && bridge.preflightReady,
                placeholder: "All (e.g. eng, jpn)",
                pointSize: pointSize,
                onSubmit: {
                    if !bridge.running && bridge.preflightReady && !bridge.targets.isEmpty {
                        bridge.run()
                    }
                }
            )
            .layoutPriority(1)

            if !bridge.backendLabel.isEmpty {
                Text(bridge.backendLabel)
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(minWidth: 0, maxWidth: 280, alignment: .leading)
                    .layoutPriority(0)
            }
        }
    }
}

/// One track/error/empty row in the Preview ASR Retime… master list.
struct RetimeReportRowView: View {
    let row: ToolReportRow
    let settings: AppSettings

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let tone = RetimeReportFormatting.verdictColor(
            kind: row.verdictKind,
            isError: row.isError,
            isEmpty: row.isEmptyFile,
            palette: palette
        )

        ToolListRowView(
            primaryText: RetimeReportFormatting.rowTitle(for: row),
            dimmedPrimary: row.isEmptyFile,
            hasSyncCommand: false,
            verdictText: row.verdictLabel,
            verdictTone: tone,
            pointSize: pointSize
        )
    }
}

/// Detail inspector for Preview ASR Retime… displaying paired tracks, match/VAD/move stats, placement breakdown, and flagged cues.
struct RetimeReportInspectorView: View {
    let row: ToolReportRow?
    let settings: AppSettings
    let onShowInVideo: @MainActor (ToolVideoRequest) -> Void

    init(
        row: ToolReportRow?,
        settings: AppSettings,
        onShowInVideo: @escaping @MainActor (ToolVideoRequest) -> Void = { _ in }
    ) {
        self.row = row
        self.settings = settings
        self.onShowInVideo = onShowInVideo
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let bodyFont = Font.system(size: pointSize)
        let titleFont = Font.system(size: pointSize + 2.0, weight: .bold)
        let palette = PaletteColors.adaptive(for: settings.palette)

        Group {
            if let row {
                if row.isError || row.isEmptyFile {
                    let statusTone = RetimeReportFormatting.verdictColor(
                        kind: "",
                        isError: row.isError,
                        isEmpty: row.isEmptyFile,
                        palette: palette
                    )
                    ToolFileStatusInspectorView(
                        row: row,
                        verdictTone: statusTone,
                        palette: palette,
                        pointSize: pointSize
                    )
                } else if case let .retime(detail) = row.trackDetail {
                    let pillTone = RetimeReportFormatting.verdictColor(
                        kind: row.verdictKind,
                        isError: false,
                        isEmpty: false,
                        palette: palette
                    )
                    let pairedLine = RetimeReportFormatting.pairedTracksLine(detail.pairedTracks)
                    let matchLine = RetimeReportFormatting.matchSummaryLine(detail)
                    let movesLine = RetimeReportFormatting.moveStatsLine(detail)
                    let breakdownLine = RetimeReportFormatting.placementBreakdownLine(detail)
                    let headerRequest = RetimeReportFormatting.headerVideoRequest(for: row, detail: detail)

                    VStack(alignment: .leading, spacing: 10) {
                        HStack(alignment: .top, spacing: 8) {
                            Text("\(row.label) · Track \(row.trackId ?? 0) (\(row.trackName))")
                                .font(titleFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)

                            if let headerRequest {
                                Button("Show in Video") {
                                    onShowInVideo(headerRequest)
                                }
                                .buttonStyle(.bordered)
                                .font(bodyFont)
                                .fixedSize()
                                .focusable(false)
                            }

                            ToolVerdictPill(text: row.verdictLabel, tone: pillTone, font: bodyFont)
                                .fixedSize()
                        }

                        ToolTruncatedBanner(message: row.truncatedWarning, font: bodyFont, tone: palette.warn)

                        if !pairedLine.isEmpty {
                            Text(pairedLine)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !matchLine.isEmpty {
                            Text(matchLine)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !movesLine.isEmpty {
                            Text(movesLine)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if detail.untouchedBlocks > 0 {
                            Text("\(detail.untouchedBlocks) non-dialogue untouched")
                                .font(bodyFont)
                                .opacity(0.8)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !breakdownLine.isEmpty {
                            Text(breakdownLine)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if let skipReason = detail.skipReason, !skipReason.isEmpty {
                            Text(skipReason)
                                .font(bodyFont)
                                .foregroundStyle(detail.verdictKind == .readError ? palette.error : .primary)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !detail.flaggedCues.isEmpty {
                            let displayedFlaggedCount = detail.flaggedCount > 0
                                ? detail.flaggedCount
                                : UInt64(detail.flaggedCues.count)

                            VStack(alignment: .leading, spacing: 6) {
                                Text("Flagged cues (\(displayedFlaggedCount))")
                                    .font(bodyFont.bold())
                                    .opacity(0.85)
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                ForEach(Array(detail.flaggedCues.enumerated()), id: \.offset) { _, cue in
                                    let cueRequest = RetimeReportFormatting.cueVideoRequest(
                                        for: row,
                                        detail: detail,
                                        cue: cue
                                    )
                                    let cueHeader = Text(RetimeReportFormatting.cueHeaderLine(cue))
                                        .font(bodyFont.bold())
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, alignment: .leading)

                                    VStack(alignment: .leading, spacing: 2) {
                                        if let cueRequest {
                                            HStack(alignment: .top, spacing: 6) {
                                                cueHeader

                                                Button("Play") {
                                                    onShowInVideo(cueRequest)
                                                }
                                                .buttonStyle(.bordered)
                                                .font(bodyFont)
                                                .fixedSize()
                                                .focusable(false)
                                            }
                                        } else {
                                            cueHeader
                                        }

                                        if !cue.reason.isEmpty {
                                            Text(cue.reason)
                                                .font(bodyFont)
                                                .opacity(0.75)
                                                .fixedSize(horizontal: false, vertical: true)
                                                .frame(maxWidth: .infinity, alignment: .leading)
                                        }

                                        if !cue.textPreview.isEmpty {
                                            Text(cue.textPreview)
                                                .font(bodyFont)
                                                .fixedSize(horizontal: false, vertical: true)
                                                .frame(maxWidth: .infinity, alignment: .leading)
                                        }
                                    }
                                    .padding(.top, 2)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                }
                            }
                            .padding(.top, 2)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                Text("Run a preview to inspect ASR subtitle retiming.")
                    .font(bodyFont)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
