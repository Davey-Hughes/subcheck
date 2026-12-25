import Foundation
import Observation

/// View model backing the details panel for the selected finding and episode log.
@MainActor
@Observable
public final class DetailViewModel {
    /// Presentation model for one flagged cue in an ASR retime detail section.
    public struct RetimeCueItem: Identifiable, Equatable, Hashable, Sendable {
        public var id: UInt64 { cueIndex }
        public let cueIndex: UInt64
        public let cueNumber: UInt64
        public let time: String
        public let reason: String
        public let text: String
        public let skipped: Bool
        public let skipConflict: String?
        public let skipTooltip: String?
        public let canToggleSkip: Bool

        public init(
            cueIndex: UInt64,
            cueNumber: UInt64,
            time: String,
            reason: String,
            text: String,
            skipped: Bool,
            skipConflict: String?,
            skipTooltip: String?,
            canToggleSkip: Bool
        ) {
            self.cueIndex = cueIndex
            self.cueNumber = cueNumber
            self.time = time
            self.reason = reason
            self.text = text
            self.skipped = skipped
            self.skipConflict = skipConflict
            self.skipTooltip = skipTooltip
            self.canToggleSkip = canToggleSkip
        }
    }

    private static let posixLocale = Locale(identifier: "en_US_POSIX")
    private static let lockedTooltip = "Already applied; restore .orig or recheck to change skips"
    private static let applyingTooltip = "Fixes are still being applied"

    public private(set) var shown: Bool = false
    public private(set) var file: String = ""
    public private(set) var kind: Check?
    public private(set) var kindLabel: String = ""
    public private(set) var place: String = ""
    public private(set) var state: State?
    public private(set) var stateGlyph: String = ""
    public private(set) var stateWord: String = ""
    public private(set) var edited: Bool = false
    public private(set) var nowTitle: String = "− In the subtitles now"
    public private(set) var fixedTitle: String = "+ With the fix"
    public private(set) var nowText: String = ""
    public private(set) var fixedText: String = ""
    public private(set) var nowSegments: [TextSegment] = []
    public private(set) var fixedSegments: [TextSegment] = []
    public private(set) var rewordable: Bool = false
    public private(set) var reason: String = ""
    public private(set) var before: [String] = []
    public private(set) var after: [String] = []
    public private(set) var episodesText: String = ""
    public private(set) var timingLines: [String] = []
    public private(set) var isRetime: Bool = false
    public private(set) var retimeLocked: Bool = false
    public private(set) var retimeSummary: [String] = []
    public private(set) var retimeFlaggedHeading: String = "Flagged cues"
    public private(set) var retimeCues: [RetimeCueItem] = []
    public private(set) var banners: [String] = []
    public private(set) var markText: String = ""
    public private(set) var technicalLines: [String] = []
    public private(set) var episodeLog: [String] = []
    public private(set) var isApplyingMutating: Bool = false
    public private(set) var isShowingEpisodeAlone: Bool = false
    public private(set) var episodeLogLabel: String = ""

    /// Heading above `episodeLog` when displaying a specific episode's log.
    public var episodeLogHeading: String {
        episodeLogLabel.isEmpty ? "" : "What the check said of \(episodeLogLabel)"
    }

    @ObservationIgnored private var currentDetail: Detail?
    @ObservationIgnored private var currentLogs: FileLogs?
    @ObservationIgnored private var quietMode: Bool = false
    @ObservationIgnored private var quietLabel: String = ""
    @ObservationIgnored private var quietLogs: FileLogs?

    public init() {}

    /// Applies updated `DetailNow` and/or `LogsNow` values (`nil` leaves the corresponding part unchanged).
    public func apply(detail: DetailNow?, logs: LogsNow?) {
        if let detail {
            currentDetail = detail.detail
            recomputeDetail()
        }
        if let logs {
            currentLogs = logs.logs
        }
        if detail != nil || logs != nil {
            recomputeLogs()
        }
    }

    /// Updates whether a mutating apply job is active, refreshing retime cue lock tooltips.
    public func setApplyingMutating(_ applying: Bool) {
        guard applying != isApplyingMutating else {
            return
        }
        isApplyingMutating = applying
        recomputeRetimeCues()
    }

    /// Switches into episode-log-alone mode for a greyed zero-finding episode while keeping `currentDetail`.
    public func showEpisodeAlone(label: String, logs: FileLogs?) {
        quietMode = true
        quietLabel = label
        quietLogs = logs
        recomputeLogs()
    }

    /// Leaves explicit episode-log-alone mode and restores the underlying detail/logs view.
    public func clearEpisodeAlone() {
        guard quietMode else {
            return
        }
        quietMode = false
        quietLabel = ""
        quietLogs = nil
        recomputeLogs()
    }

    /// Returns `true` when `label` names the selected finding's file or one of its grouped members.
    public func isOf(_ label: String) -> Bool {
        guard let detail = currentDetail, !label.isEmpty else {
            return false
        }
        if detail.label == label {
            return true
        }
        return detail.group?.members.contains { $0.label == label } ?? false
    }

    private func recomputeDetail() {
        resetKindSpecificFields()

        guard let detail = currentDetail else {
            shown = false
            file = ""
            kind = nil
            kindLabel = ""
            place = ""
            state = nil
            stateGlyph = ""
            stateWord = ""
            edited = false
            fixedTitle = "+ With the fix"
            nowText = ""
            fixedText = ""
            nowSegments = []
            fixedSegments = []
            rewordable = false
            reason = ""
            episodesText = ""
            banners = []
            markText = ""
            technicalLines = []
            return
        }

        shown = true
        file = detail.file
        kind = Self.check(of: detail.kind)
        kindLabel = Words.kindLabel(detail.kind)
        place = detail.atMs.map { "\(detail.label) · \(Words.shortClock(ms: $0))" } ?? detail.label
        state = detail.state
        stateGlyph = Words.stateGlyph(detail.state)
        stateWord = Words.stateWord(detail.state)
        edited = detail.edited
        fixedTitle = detail.edited ? "+ With your wording" : "+ With the fix"
        nowText = detail.original
        fixedText = detail.wording
        nowSegments = splitUTF16(detail.original, spans: [detail.originalChanged])
        fixedSegments = splitUTF16(detail.wording, spans: [detail.wordingChanged])
        reason = detail.reason
        episodesText = Self.formatEpisodes(detail.group)
        banners = Self.formatBanners(detail)
        markText = detail.mark.map(Words.markLabel) ?? ""
        technicalLines = Self.formatTechnicalLines(detail)

        switch detail.kind {
        case let .line(beforeLines, afterLines):
            rewordable = true
            before = beforeLines
            after = afterLines

        case let .timing(stretches, unshifted, opens):
            rewordable = false
            timingLines = Self.formatTimingLines(stretches: stretches, unshifted: unshifted, opens: opens)

        case let .retime(retimeDetail):
            rewordable = false
            isRetime = true
            retimeLocked = retimeDetail.locked
            retimeSummary = Self.formatRetimeSummary(retimeDetail)
            retimeFlaggedHeading = retimeDetail.locked
                ? "Flagged cues (locked — already applied)"
                : "Flagged cues"
            retimeCues = Self.buildRetimeCues(retimeDetail, isApplyingMutating: isApplyingMutating)
        }
    }

    private func resetKindSpecificFields() {
        before = []
        after = []
        timingLines = []
        isRetime = false
        retimeLocked = false
        retimeSummary = []
        retimeFlaggedHeading = "Flagged cues"
        retimeCues = []
    }

    private func recomputeRetimeCues() {
        guard case let .retime(retimeDetail)? = currentDetail?.kind else {
            return
        }
        retimeCues = Self.buildRetimeCues(retimeDetail, isApplyingMutating: isApplyingMutating)
    }

    private func recomputeLogs() {
        let activeLogs = quietMode ? quietLogs : currentLogs
        let formatted = Self.formatEpisodeLog(activeLogs)
        episodeLog = formatted
        episodeLogLabel = quietMode ? quietLabel : ""
        isShowingEpisodeAlone = quietMode || (currentDetail == nil && !formatted.isEmpty)
    }

    private static func check(of kind: Kind) -> Check {
        switch kind {
        case .line:
            .llm
        case .timing:
            .timing
        case .retime:
            .asr
        }
    }

    private static func formatEpisodes(_ group: Group?) -> String {
        guard let group else {
            return ""
        }
        let members = group.members.map { member -> String in
            guard let fix = member.fix else {
                return member.label
            }
            return "\(member.label) (\(Words.fixWords(fix)))"
        }
        let total = UInt64(members.count) + group.hidden
        var line = "In \(Words.counted(total, one: "place", many: "places")): \(members.joined(separator: ", "))"
        if group.hidden > 0 {
            line += "; \(group.hidden) more the filter hides"
        }
        return line
    }

    private static func formatTimingLines(
        stretches: [Stretch],
        unshifted: [Times],
        opens: TimingMoment?
    ) -> [String] {
        var lines = stretches.map { stretch -> String in
            let from = stretch.fromMs.map { "from \(Words.exactClock(ms: $0))" } ?? "from the start"
            let to = stretch.toMs.map { "to \(Words.exactClock(ms: $0))" } ?? "to the end"
            let offset = capitalizeFirst(Words.framesOff(stretch.frames))
            return "\(offset), \(from) \(to)"
        }
        if !unshifted.isEmpty {
            let count = UInt64(unshifted.count)
            let verb = count == 1 ? "stays where it is" : "stay where they are"
            lines.append("\(Words.counted(count, one: "line", many: "lines")) \(verb)")
        }
        if let opens {
            let target = opens.onFrame
                ? "on the frame that shows the error"
                : "on the first line of a stretch that moves"
            lines.append("Show in Video opens it at \(Words.exactClock(ms: opens.atMs)), \(target)")
        }
        return lines
    }

    private static func formatRetimeSummary(_ detail: RetimeDetail) -> [String] {
        var lines: [String] = []
        if !detail.pairedTracks.isEmpty {
            lines.append("Paired tracks: \(detail.pairedTracks.joined(separator: ", "))")
        }
        let vadLabel = detail.hasVad ? "VAD" : "no VAD"
        let cueCount = Words.counted(detail.totalCues, one: "cue", many: "cues")
        lines.append("\(detail.wordMatchPct)% word match · \(vadLabel) · \(cueCount)")
        lines.append(
            "Moves: median \(detail.medianMoveMs) ms · p90 \(detail.p90MoveMs) ms · max \(detail.maxMoveMs) ms"
        )
        var breakdown =
            "Cues: \(detail.vadConfirmed) VAD-confirmed, \(detail.wordOnly) word-only, " +
            "\(detail.gapFilled) gap-filled, \(detail.shifted) shifted, \(detail.sound) sound"
        if detail.skippedCount > 0 {
            breakdown += " · \(detail.skippedCount) skipped"
        }
        if detail.untouchedBlocks > 0 {
            breakdown += " · \(detail.untouchedBlocks) non-dialogue untouched"
        }
        lines.append(breakdown)
        if detail.locked {
            lines.append(lockedTooltip)
        }
        if detail.flagged.isEmpty, let opens = detail.opens {
            lines.append(
                "Show in Video opens it at \(Words.exactClock(ms: opens.atMs)), on cue #\(opens.cueIndex + 1)"
            )
        }
        return lines
    }

    private static func buildRetimeCues(
        _ detail: RetimeDetail,
        isApplyingMutating: Bool
    ) -> [RetimeCueItem] {
        detail.flagged.map { cue in
            let sign = cue.moveMs >= 0 ? "+" : ""
            let time =
                "\(Words.exactClock(ms: cue.oldStartMs)) → \(Words.exactClock(ms: cue.newStartMs)) " +
                "(\(sign)\(cue.moveMs) ms)"
            let conflict = cue.skipConflict.flatMap { $0.isEmpty ? nil : $0 }
            let tooltip: String? = if detail.locked {
                lockedTooltip
            } else if isApplyingMutating {
                applyingTooltip
            } else {
                conflict
            }
            let canToggle = !detail.locked && !isApplyingMutating && conflict == nil
            return RetimeCueItem(
                cueIndex: cue.cueIndex,
                cueNumber: cue.cueIndex + 1,
                time: time,
                reason: cue.reason,
                text: cue.text,
                skipped: cue.skipped,
                skipConflict: conflict,
                skipTooltip: tooltip,
                canToggleSkip: canToggle
            )
        }
    }

    private static func formatBanners(_ detail: Detail) -> [String] {
        var lines: [String] = []
        if let note = detail.note {
            lines.append(
                note == .changed
                    ? "This episode changed since it was checked"
                    : "This episode's file is missing"
            )
        }
        if let checking = detail.checking {
            switch checking {
            case .queued:
                lines.append("Waiting to be checked again")
            case .reading, .asking:
                lines.append("Being checked again")
            }
        }
        if let truncated = detail.truncated {
            lines.append(
                "Checked from a copy cut short: \(formatIECSize(truncated.fileSize)) of " +
                "\(formatIECSize(truncated.declaredEnd))"
            )
        }
        return lines
    }

    private static func formatTechnicalLines(_ detail: Detail) -> [String] {
        var lines = ["File: \(detail.file)"]
        if let track = detail.track {
            var line = "Track \(track.id), sid \(track.sid)"
            if let name = track.name {
                line += ": \(name)"
            }
            if !track.language.isEmpty {
                line += " (\(track.language))"
            }
            lines.append(line)
        }
        if case let .retime(retimeDetail) = detail.kind {
            var audio = "Audio track \(retimeDetail.audioTrack)"
            if !retimeDetail.audioName.isEmpty {
                audio += ": \(retimeDetail.audioName)"
            }
            if !retimeDetail.audioLanguage.isEmpty {
                audio += " (\(retimeDetail.audioLanguage))"
            }
            lines.append(audio)
            if !retimeDetail.pairedTracks.isEmpty {
                lines.append("Paired tracks: \(retimeDetail.pairedTracks.joined(separator: ", "))")
            }
        }
        if let atMs = detail.atMs {
            lines.append("Starts at \(Words.exactClock(ms: atMs))")
        }
        if detail.more > 0 {
            lines.append(
                "Also in \(Words.counted(detail.more, one: "other place", many: "other places"))"
            )
        }
        return lines
    }

    private static func formatEpisodeLog(_ logs: FileLogs?) -> [String] {
        guard let logs else {
            return []
        }
        var lines = logs.log
        if !logs.applyLog.isEmpty {
            lines.append("")
            lines.append(contentsOf: logs.applyLog)
        }
        return lines
    }

    private static func capitalizeFirst(_ text: String) -> String {
        text.prefix(1).uppercased() + text.dropFirst()
    }

    private static func formatIECSize(_ bytes: UInt64) -> String {
        // As the Qt window words it (`QLocale::formattedDataSize`), so the two say the same line.
        if bytes < 1024 {
            return "\(bytes) bytes"
        }
        let units = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
        var value = Double(bytes) / 1024.0
        var unitIndex = 0
        while value >= 1024.0 && unitIndex + 1 < units.count {
            value /= 1024.0
            unitIndex += 1
        }
        return String(format: "%.1f %@", locale: posixLocale, value, units[unitIndex])
    }
}
