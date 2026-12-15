import AppKit
import SubcheckCore
import SwiftUI

/// Formatting and palette mapping helpers for Check Timing… list rows and inspector panels.
@MainActor
enum TimingReportFormatting {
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
        case "shifted", "tooFew":
            return palette.warn
        case "partial", "conflict", "unclear", "readError":
            return palette.error
        case "unsupported":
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
            return "No text subtitle tracks"
        }
        return "Track \(row.trackId ?? 0) · \(row.trackName)"
    }

    static func inspectorPillText(verdictKind: TimingVerdictKind, verdictLabel: String) -> String {
        switch verdictKind {
        case .unsupported:
            return "unsupported"
        case .readError:
            return "read error"
        case .inSync, .shifted, .partial, .conflict, .tooFew, .unclear:
            return verdictLabel
        }
    }

    static func inspectorDetailText(
        verdictKind: TimingVerdictKind,
        verdictLabel: String,
        detail: String
    ) -> String {
        switch verdictKind {
        case .unsupported, .readError:
            if !detail.isEmpty && detail != verdictLabel {
                return "\(verdictLabel)\n\(detail)"
            }
            return verdictLabel
        case .inSync, .shifted, .partial, .conflict, .tooFew, .unclear:
            return detail
        }
    }

    static func videoSummaryText(fileDetail: ToolFileDetail) -> String {
        guard case let .timing(videoFps, cutsSummary) = fileDetail else {
            return ""
        }
        let parts = [videoFps, cutsSummary].compactMap { value -> String? in
            guard let value, !value.isEmpty else {
                return nil
            }
            return value
        }
        return parts.joined(separator: " · ")
    }

    static func notes(from detail: TimingTrackDetail) -> [String] {
        [detail.sharedNote, detail.mixedNote, detail.rivalNote].compactMap { note in
            guard let note, !note.isEmpty else {
                return nil
            }
            return note
        }
    }

    static func videoRequest(for row: ToolReportRow, detail: TimingTrackDetail) -> ToolVideoRequest? {
        makeVideoRequest(
            for: row,
            sid: detail.sid,
            sampleMs: detail.sampleMs,
            exactFrame: detail.sampleExactFrame
        )
    }

    static func stretchVideoRequest(
        for row: ToolReportRow,
        detail: TimingTrackDetail,
        stretch: TimingRangeRow
    ) -> ToolVideoRequest? {
        makeVideoRequest(
            for: row,
            sid: detail.sid,
            sampleMs: stretch.sampleMs,
            exactFrame: stretch.sampleExactFrame
        )
    }

    private static func makeVideoRequest(
        for row: ToolReportRow,
        sid: UInt64?,
        sampleMs: Int64?,
        exactFrame: Bool
    ) -> ToolVideoRequest? {
        guard let sid, sid > 0,
              let sampleMs, sampleMs >= 0
        else {
            return nil
        }
        return ToolVideoRequest(
            file: row.path,
            atMs: sampleMs,
            exactFrame: exactFrame,
            sid: sid,
            aid: nil,
            play: false,
            forcePause: true,
            title: ToolVideoFormatting.title(for: row),
            audioChoices: []
        )
    }
}

/// Factory creating the non-modal Check Timing… `ReportWindowShell`.
@MainActor
enum TimingReportWindow {
    static func makeShell(
        bridge: TimingReportBridge = TimingReportBridge(),
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        onShowInVideo: @escaping @MainActor (ToolVideoRequest) -> Void = { _ in }
    ) -> ReportWindowShell {
        ReportWindowShell(
            toolKey: "timing",
            toolTitle: "Check Timing",
            defaultReportFilename: "timing-report.txt",
            copyCommandsLabel: "Copy All --sync",
            bridge: bridge,
            settings: settings,
            geometryStore: geometryStore,
            optionsContent: {
                TimingReportOptionsView(bridge: bridge, settings: settings)
            },
            rowContent: { row, _, _ in
                TimingReportRowView(row: row, settings: settings)
            },
            inspectorContent: { row in
                TimingReportInspectorView(
                    row: row,
                    settings: settings,
                    onShowInVideo: onShowInVideo
                )
            }
        )
    }
}

/// Top-bar options slot for Check Timing… exposing the `Languages:` filter field.
struct TimingReportOptionsView: View {
    let bridge: TimingReportBridge
    let settings: AppSettings

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = Font.system(size: pointSize)

        HStack(spacing: 6) {
            Text("Languages:")
                .font(baseFont)
                .fixedSize()

            ToolLanguagesField(
                text: Binding(
                    get: { bridge.langsText },
                    set: { bridge.langsText = $0 }
                ),
                enabled: !bridge.running,
                placeholder: "All (e.g. eng, jpn)",
                pointSize: pointSize,
                onSubmit: {
                    if !bridge.running && !bridge.targets.isEmpty {
                        bridge.run()
                    }
                }
            )
        }
    }
}

/// One track/error/empty row in the Check Timing… master list.
struct TimingReportRowView: View {
    let row: ToolReportRow
    let settings: AppSettings

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let tone = TimingReportFormatting.verdictColor(
            kind: row.verdictKind,
            isError: row.isError,
            isEmpty: row.isEmptyFile,
            palette: palette
        )

        ToolListRowView(
            primaryText: TimingReportFormatting.rowTitle(for: row),
            dimmedPrimary: row.isEmptyFile,
            hasSyncCommand: row.hasSyncCommand,
            verdictText: row.verdictLabel,
            verdictTone: tone,
            pointSize: pointSize
        )
    }
}

/// Detail inspector for Check Timing… showing cuts, `--sync` command, stretches, notes, style matrix, and wide peaks.
struct TimingReportInspectorView: View {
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
                    let statusTone = TimingReportFormatting.verdictColor(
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
                } else if case let .timing(detail) = row.trackDetail {
                    let pillTone = TimingReportFormatting.verdictColor(
                        kind: row.verdictKind,
                        isError: false,
                        isEmpty: false,
                        palette: palette
                    )
                    let pillText = TimingReportFormatting.inspectorPillText(
                        verdictKind: detail.verdictKind,
                        verdictLabel: row.verdictLabel
                    )
                    let detailText = TimingReportFormatting.inspectorDetailText(
                        verdictKind: detail.verdictKind,
                        verdictLabel: row.verdictLabel,
                        detail: row.detail
                    )
                    let videoLine = TimingReportFormatting.videoSummaryText(fileDetail: row.fileDetail)
                    let notes = TimingReportFormatting.notes(from: detail)
                    let headerRequest = TimingReportFormatting.videoRequest(for: row, detail: detail)

                    VStack(alignment: .leading, spacing: 10) {
                        HStack(alignment: .top, spacing: 8) {
                            Text("\(row.label) · Track \(row.trackId ?? 0) (\(row.trackName))")
                                .font(titleFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)

                            showInVideoButton(for: headerRequest, font: bodyFont)

                            ToolVerdictPill(text: pillText, tone: pillTone, font: bodyFont)
                                .fixedSize()
                        }

                        if let ownLabel = detail.ownVerdictLabel, !ownLabel.isEmpty {
                            Text("Own track verdict: \(ownLabel)")
                                .font(bodyFont)
                                .opacity(0.75)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !detailText.isEmpty {
                            Text(detailText)
                                .font(bodyFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !videoLine.isEmpty {
                            Text(videoLine)
                                .font(bodyFont)
                                .opacity(0.75)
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

                        if !detail.stretches.isEmpty {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Stretches")
                                    .font(bodyFont.bold())
                                    .opacity(0.8)

                                ForEach(Array(detail.stretches.enumerated()), id: \.offset) { _, stretch in
                                    let stretchRequest = TimingReportFormatting.stretchVideoRequest(
                                        for: row,
                                        detail: detail,
                                        stretch: stretch
                                    )
                                    HStack(alignment: .top, spacing: 8) {
                                        Text(stretch.label)
                                            .font(bodyFont.bold())
                                            .frame(width: 160, alignment: .leading)

                                        Text("\(stretch.from) → \(stretch.to)")
                                            .font(monoFont)
                                            .fixedSize(horizontal: false, vertical: true)
                                            .frame(maxWidth: .infinity, alignment: .leading)

                                        showInVideoButton(for: stretchRequest, font: bodyFont)
                                    }
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !notes.isEmpty {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Notes")
                                    .font(bodyFont.bold())
                                    .opacity(0.8)

                                ForEach(Array(notes.enumerated()), id: \.offset) { _, note in
                                    Text(note)
                                        .font(bodyFont)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }

                        if !detail.styleRows.isEmpty {
                            styleOffsetsMatrix(
                                offsetHeaders: detail.offsetHeaders,
                                styleRows: detail.styleRows,
                                pointSize: pointSize,
                                bodyFont: bodyFont,
                                monoFont: monoFont
                            )
                        }

                        if !detail.widePeaks.isEmpty {
                            Text("Wide scan peaks: \(detail.widePeaks.joined(separator: ", "))")
                                .font(monoFont)
                                .opacity(0.8)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else {
                Text("Run a check to inspect subtitle timing against video cuts.")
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

    @ViewBuilder
    private func showInVideoButton(for request: ToolVideoRequest?, font: Font) -> some View {
        if let request {
            Button("Show in Video") {
                onShowInVideo(request)
            }
            .buttonStyle(.bordered)
            .font(font)
            .fixedSize()
            .focusable(false)
        }
    }

    private func styleOffsetsMatrix(
        offsetHeaders: [String],
        styleRows: [TimingStyleRow],
        pointSize: Double,
        bodyFont: Font,
        monoFont: Font
    ) -> some View {
        let nsMono = NSFont.monospacedSystemFont(ofSize: pointSize, weight: .regular)
        let nsMonoBold = NSFont.monospacedSystemFont(ofSize: pointSize, weight: .bold)
        let sampleCountWidth = ceil(("00000" as NSString).size(withAttributes: [.font: nsMono]).width)
        let maxHeaderWidth = offsetHeaders.reduce(CGFloat(0)) { partial, header in
            max(partial, ceil((header as NSString).size(withAttributes: [.font: nsMonoBold]).width) + 4)
        }
        let countColWidth = max(36, max(sampleCountWidth, maxHeaderWidth))
        let statusColWidth = ceil(("ignored" as NSString).size(withAttributes: [.font: nsMono]).width) + 8
        let fixedWidth = CGFloat(offsetHeaders.count) * (countColWidth + 6) + statusColWidth + 6
        let styleColWidth = max(80, containerWidth - fixedWidth)

        return VStack(alignment: .leading, spacing: 4) {
            Text("Style offsets")
                .font(bodyFont.bold())
                .opacity(0.8)

            ScrollView(.horizontal) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text("Style")
                            .font(bodyFont.bold())
                            .opacity(0.75)
                            .frame(width: styleColWidth, alignment: .leading)

                        ForEach(Array(offsetHeaders.enumerated()), id: \.offset) { _, header in
                            Text(header)
                                .font(monoFont.bold())
                                .lineLimit(1)
                                .opacity(0.75)
                                .frame(width: countColWidth, alignment: .trailing)
                        }

                        Color.clear
                            .frame(width: statusColWidth, height: 1)
                    }
                    .frame(minWidth: max(0, containerWidth), alignment: .leading)

                    Divider()

                    ForEach(Array(styleRows.enumerated()), id: \.offset) { _, styleRow in
                        HStack(spacing: 6) {
                            Text(styleRow.style)
                                .font(monoFont)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .frame(width: styleColWidth, alignment: .leading)

                            ForEach(Array(styleRow.counts.enumerated()), id: \.offset) { _, count in
                                Text(String(count))
                                    .font(monoFont)
                                    .frame(width: countColWidth, alignment: .trailing)
                            }

                            Text(styleRow.used ? "used" : "ignored")
                                .font(monoFont)
                                .frame(width: statusColWidth, alignment: .leading)
                        }
                        .opacity(styleRow.used ? 1.0 : 0.65)
                    }
                }
                .frame(minWidth: max(0, containerWidth), alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
