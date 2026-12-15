import AppKit
import SubcheckCore
import SwiftUI

/// Formatting and palette mapping helpers for Check Audio Sync… list rows and inspector tables.
@MainActor
enum AudioReportFormatting {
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
        case "inSync":
            return palette.added
        case "off", "followsOff", "tooQuiet":
            return palette.warn
        case "drifts":
            return palette.error
        case "reference", "matched", "alone":
            return Color.primary.opacity(0.65)
        default:
            return Color.primary.opacity(0.75)
        }
    }

    static func windowStatusColor(status: String, palette: PaletteColors) -> Color {
        switch status {
        case "match":
            return palette.added
        case "unclear":
            return palette.warn
        default:
            return Color.primary.opacity(0.65)
        }
    }

    static func rowTitle(for row: ToolReportRow) -> String {
        if row.isError {
            return row.errorText.isEmpty ? "File error" : row.errorText
        }
        if row.isEmptyFile {
            if !row.detail.isEmpty {
                return row.detail
            }
            return row.emptyLabel.isEmpty ? "No audio tracks" : row.emptyLabel
        }
        return "Track \(row.trackId ?? 0) · \(row.trackName)"
    }

    static func verdictLine(verdictLabel: String, referenceTrackId: UInt64?) -> String {
        guard !verdictLabel.isEmpty else {
            return ""
        }
        if let referenceTrackId {
            return "\(verdictLabel) (reference track \(referenceTrackId))"
        }
        return verdictLabel
    }

    static func formattedCell(_ value: String?) -> String {
        guard let value, !value.isEmpty else {
            return "—"
        }
        return value
    }

    static func audioChoices(for pair: AudioPairWindows) -> [ToolVideoAudioChoice] {
        [
            ToolVideoAudioChoice(aid: pair.aidA, label: pair.labelA),
            ToolVideoAudioChoice(aid: pair.aidB, label: pair.labelB),
        ]
    }

    static func headerVideoRequest(for row: ToolReportRow, detail: AudioTrackDetail) -> ToolVideoRequest? {
        guard detail.aid > 0,
              let firstPair = detail.pairWindows.first(where: { !$0.windows.isEmpty }),
              let firstWindow = firstPair.windows.first
        else {
            return nil
        }
        return windowVideoRequest(for: row, detail: detail, pair: firstPair, window: firstWindow)
    }

    static func windowVideoRequest(
        for row: ToolReportRow,
        detail: AudioTrackDetail,
        pair: AudioPairWindows,
        window: AudioWindowLag
    ) -> ToolVideoRequest? {
        guard detail.aid > 0, window.startMs >= 0 else {
            return nil
        }
        return ToolVideoRequest(
            file: row.path,
            atMs: window.startMs,
            exactFrame: true,
            sid: nil,
            aid: detail.aid,
            play: true,
            forcePause: false,
            title: ToolVideoFormatting.title(for: row),
            audioChoices: audioChoices(for: pair)
        )
    }
}

/// Factory creating the non-modal Check Audio Sync… `ReportWindowShell`.
@MainActor
enum AudioReportWindow {
    static func makeShell(
        bridge: AudioReportBridge = AudioReportBridge(),
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        onShowInVideo: @escaping @MainActor (ToolVideoRequest) -> Void = { _ in }
    ) -> ReportWindowShell {
        ReportWindowShell(
            toolKey: "audio",
            toolTitle: "Check Audio Sync",
            defaultReportFilename: "audio-report.txt",
            copyCommandsLabel: "Copy All --sync",
            bridge: bridge,
            settings: settings,
            geometryStore: geometryStore,
            optionsContent: {
                EmptyView()
            },
            rowContent: { row, _, _ in
                AudioReportRowView(row: row, settings: settings)
            },
            inspectorContent: { row in
                AudioReportInspectorView(
                    row: row,
                    settings: settings,
                    onShowInVideo: onShowInVideo
                )
            }
        )
    }
}

/// One track/error/empty row in the Check Audio Sync… master list.
struct AudioReportRowView: View {
    let row: ToolReportRow
    let settings: AppSettings

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let tone = AudioReportFormatting.verdictColor(
            kind: row.verdictKind,
            isError: row.isError,
            isEmpty: row.isEmptyFile,
            palette: palette
        )

        ToolListRowView(
            primaryText: AudioReportFormatting.rowTitle(for: row),
            dimmedPrimary: row.isEmptyFile,
            hasSyncCommand: row.hasSyncCommand,
            verdictText: row.verdictLabel,
            verdictTone: tone,
            pointSize: pointSize
        )
    }
}

/// Detail inspector for Check Audio Sync… showing primary/alternative `--sync` commands, notes, and per-pair lag tables.
struct AudioReportInspectorView: View {
    let row: ToolReportRow?
    let settings: AppSettings
    let onShowInVideo: @MainActor (ToolVideoRequest) -> Void

    @SwiftUI.State private var containerWidth: CGFloat = 0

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
        let monoFont = Font.system(size: pointSize, design: .monospaced)
        let palette = PaletteColors.adaptive(for: settings.palette)

        Group {
            if let row {
                if row.isError || row.isEmptyFile {
                    let statusTone = AudioReportFormatting.verdictColor(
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
                } else if case let .audio(detail) = row.trackDetail {
                    let pillTone = AudioReportFormatting.verdictColor(
                        kind: row.verdictKind,
                        isError: false,
                        isEmpty: false,
                        palette: palette
                    )
                    let verdictLine = AudioReportFormatting.verdictLine(
                        verdictLabel: row.verdictLabel,
                        referenceTrackId: detail.referenceTrackId
                    )
                    let hasNotes = !(detail.adviceNote ?? "").isEmpty
                        || !(detail.languageNote ?? "").isEmpty
                        || !detail.unclearWindows.isEmpty
                    let headerRequest = AudioReportFormatting.headerVideoRequest(for: row, detail: detail)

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

                        if !verdictLine.isEmpty {
                            Text(verdictLine)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        ToolTruncatedBanner(message: row.truncatedWarning, font: bodyFont, tone: palette.warn)

                        ToolSyncCommandBox(
                            heading: "mkvmerge command",
                            command: row.syncCommand,
                            resetToken: row.selectionKey,
                            pointSize: pointSize
                        )

                        if let altSync = detail.altSyncCommand, !altSync.isEmpty {
                            ToolSyncCommandBox(
                                heading: "Alternative mkvmerge command",
                                command: altSync,
                                resetToken: row.selectionKey,
                                pointSize: pointSize
                            )
                        }

                        if hasNotes {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Notes")
                                    .font(bodyFont.bold())
                                    .opacity(0.8)

                                if let advice = detail.adviceNote, !advice.isEmpty {
                                    Text(advice)
                                        .font(bodyFont)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }

                                if let languageNote = detail.languageNote, !languageNote.isEmpty {
                                    Text("Language tags: \(languageNote)")
                                        .font(bodyFont)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }

                                if !detail.unclearWindows.isEmpty {
                                    Text("Unclear windows: \(detail.unclearWindows.joined(separator: ", "))")
                                        .font(monoFont)
                                        .opacity(0.8)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !detail.pairWindows.isEmpty {
                            let playColWidth = detail.aid > 0
                                ? Self.measuredPlayColumnWidth(pointSize: pointSize)
                                : 0
                            VStack(alignment: .leading, spacing: 12) {
                                ForEach(Array(detail.pairWindows.enumerated()), id: \.offset) { _, pair in
                                    pairWindowsTable(
                                        row: row,
                                        detail: detail,
                                        pair: pair,
                                        pointSize: pointSize,
                                        bodyFont: bodyFont,
                                        monoFont: monoFont,
                                        palette: palette,
                                        playColWidth: playColWidth
                                    )
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                Text("Run a check to inspect audio track sync.")
                    .font(bodyFont)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { newWidth in
            if abs(newWidth - containerWidth) > 0.5 {
                containerWidth = newWidth
            }
        }
    }

    private func pairWindowsTable(
        row: ToolReportRow,
        detail: AudioTrackDetail,
        pair: AudioPairWindows,
        pointSize: Double,
        bodyFont: Font,
        monoFont: Font,
        palette: PaletteColors,
        playColWidth: CGFloat
    ) -> some View {
        let nsMono = NSFont.monospacedSystemFont(ofSize: pointSize, weight: .regular)
        let nsBody = NSFont.systemFont(ofSize: pointSize, weight: .bold)
        let showPlayColumn = detail.aid > 0
        let timeColWidth = max(52, ceil(("00:00:00" as NSString).size(withAttributes: [.font: nsMono]).width) + 8)
        let lagColWidth = max(96, ceil(("+9999.99 ms" as NSString).size(withAttributes: [.font: nsMono]).width) + 8)
        let scoreColWidth = max(52, ceil(("Score" as NSString).size(withAttributes: [.font: nsBody]).width) + 8)
        let minStatusWidth = max(64, ceil(("unclear" as NSString).size(withAttributes: [.font: nsMono]).width) + 8)
        let fixedLeadWidth = timeColWidth + lagColWidth + scoreColWidth + 24 + (showPlayColumn ? playColWidth + 8 : 0)
        let statusColWidth = max(minStatusWidth, containerWidth - fixedLeadWidth)

        return VStack(alignment: .leading, spacing: 6) {
            Text(pair.heading)
                .font(bodyFont.bold())
                .opacity(0.85)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)

            if !pair.windows.isEmpty {
                ScrollView(.horizontal) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 8) {
                            Text("Time")
                                .font(bodyFont.bold())
                                .opacity(0.75)
                                .frame(width: timeColWidth, alignment: .leading)

                            Text("Lag")
                                .font(bodyFont.bold())
                                .opacity(0.75)
                                .frame(width: lagColWidth, alignment: .trailing)

                            Text("Score")
                                .font(bodyFont.bold())
                                .opacity(0.75)
                                .frame(width: scoreColWidth, alignment: .trailing)

                            Text("Status")
                                .font(bodyFont.bold())
                                .opacity(0.75)
                                .frame(width: statusColWidth, alignment: .leading)

                            if showPlayColumn {
                                Color.clear
                                    .frame(width: playColWidth, height: 1)
                            }
                        }

                        Divider()

                        ForEach(Array(pair.windows.enumerated()), id: \.offset) { _, window in
                            let windowRequest = AudioReportFormatting.windowVideoRequest(
                                for: row,
                                detail: detail,
                                pair: pair,
                                window: window
                            )
                            HStack(spacing: 8) {
                                Text(window.time)
                                    .font(monoFont)
                                    .frame(width: timeColWidth, alignment: .leading)

                                Text(AudioReportFormatting.formattedCell(window.lagMs))
                                    .font(monoFont)
                                    .frame(width: lagColWidth, alignment: .trailing)

                                Text(AudioReportFormatting.formattedCell(window.score))
                                    .font(monoFont)
                                    .frame(width: scoreColWidth, alignment: .trailing)

                                Text(window.status)
                                    .font(monoFont)
                                    .foregroundStyle(
                                        AudioReportFormatting.windowStatusColor(
                                            status: window.status,
                                            palette: palette
                                        )
                                    )
                                    .frame(width: statusColWidth, alignment: .leading)

                                if let windowRequest {
                                    Button("Play") {
                                        onShowInVideo(windowRequest)
                                    }
                                    .buttonStyle(.bordered)
                                    .font(bodyFont)
                                    .fixedSize()
                                    .focusable(false)
                                    .frame(width: playColWidth, alignment: .trailing)
                                } else if showPlayColumn {
                                    Color.clear
                                        .frame(width: playColWidth, height: 1)
                                }
                            }
                            .opacity(window.status == "quiet" ? 0.65 : 1.0)
                        }
                    }
                    .frame(minWidth: max(0, containerWidth), alignment: .leading)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private static func measuredPlayColumnWidth(pointSize: Double) -> CGFloat {
        let font = NSFont.systemFont(ofSize: pointSize)
        let button = NSButton(title: "Play", target: nil, action: nil)
        button.bezelStyle = .push
        button.controlSize = .regular
        button.font = font
        button.sizeToFit()
        let textWidth = ceil(("Play" as NSString).size(withAttributes: [.font: font]).width)
        return max(ceil(button.fittingSize.width), textWidth + 22) + 8
    }
}
