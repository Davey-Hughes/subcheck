import Foundation
import Observation

/// A diagnostic warning or error surfaced in a standalone tool report's notices drawer.
public struct NoticeItem: Identifiable, Equatable, Hashable, Sendable {
    public enum Kind: String, Equatable, Hashable, Sendable {
        case error
        case warning
    }

    public let id: Int
    public let kind: Kind
    public let message: String

    /// User-facing prefixed line matching the notices drawer display.
    public var label: String {
        switch kind {
        case .error: "Error: \(message)"
        case .warning: "Warning: \(message)"
        }
    }

    public init(id: Int, kind: Kind, message: String) {
        self.id = id
        self.kind = kind
        self.message = message
    }
}

/// Tool-specific per-file metadata attached to a `ToolFileEntry` and its rows.
public enum ToolFileDetail: Equatable, Hashable, Sendable {
    case none
    case timing(videoFps: String?, cutsSummary: String?)
}

/// Structured timing detail fields for one track row.
public struct TimingTrackDetail: Equatable, Hashable, Sendable {
    public let verdictKind: TimingVerdictKind
    public let ownVerdictLabel: String?
    public let stretches: [TimingRangeRow]
    public let rivalNote: String?
    public let sharedNote: String?
    public let mixedNote: String?
    public let offsetHeaders: [String]
    public let styleRows: [TimingStyleRow]
    public let widePeaks: [String]
    public let sid: UInt64?
    public let sampleMs: Int64?
    public let sampleExactFrame: Bool

    public init(
        verdictKind: TimingVerdictKind,
        ownVerdictLabel: String?,
        stretches: [TimingRangeRow],
        rivalNote: String?,
        sharedNote: String?,
        mixedNote: String?,
        offsetHeaders: [String],
        styleRows: [TimingStyleRow],
        widePeaks: [String],
        sid: UInt64? = nil,
        sampleMs: Int64? = nil,
        sampleExactFrame: Bool = false
    ) {
        self.verdictKind = verdictKind
        self.ownVerdictLabel = ownVerdictLabel
        self.stretches = stretches
        self.rivalNote = rivalNote
        self.sharedNote = sharedNote
        self.mixedNote = mixedNote
        self.offsetHeaders = offsetHeaders
        self.styleRows = styleRows
        self.widePeaks = widePeaks
        self.sid = sid
        self.sampleMs = sampleMs
        self.sampleExactFrame = sampleExactFrame
    }
}

/// Structured audio sync detail fields for one track row.
public struct AudioTrackDetail: Equatable, Hashable, Sendable {
    public let verdictKind: AudioVerdictKind
    public let referenceTrackId: UInt64?
    public let altSyncCommand: String?
    public let adviceNote: String?
    public let languageNote: String?
    public let unclearWindows: [String]
    public let pairWindows: [AudioPairWindows]
    public let aid: UInt64

    public init(
        verdictKind: AudioVerdictKind,
        referenceTrackId: UInt64?,
        altSyncCommand: String?,
        adviceNote: String?,
        languageNote: String?,
        unclearWindows: [String],
        pairWindows: [AudioPairWindows],
        aid: UInt64 = 0
    ) {
        self.verdictKind = verdictKind
        self.referenceTrackId = referenceTrackId
        self.altSyncCommand = altSyncCommand
        self.adviceNote = adviceNote
        self.languageNote = languageNote
        self.unclearWindows = unclearWindows
        self.pairWindows = pairWindows
        self.aid = aid
    }
}

/// Structured ASR retime preview detail fields for one track row.
public struct RetimeTrackDetail: Equatable, Hashable, Sendable {
    public let verdictKind: RetimeVerdictKind
    public let pairedTracks: [RetimePairedTrack]
    public let audioTrackId: UInt64?
    public let audioName: String?
    public let wordMatchPct: UInt8?
    public let matchedWords: UInt64?
    public let totalWords: UInt64?
    public let hasVad: Bool?
    public let totalCues: UInt64?
    public let untouchedBlocks: UInt64
    public let medianMoveMs: Int64?
    public let p90MoveMs: Int64?
    public let maxMoveMs: Int64?
    public let vadConfirmed: UInt64?
    public let wordOnly: UInt64?
    public let gapFilled: UInt64?
    public let shifted: UInt64?
    public let sound: UInt64?
    public let flaggedCount: UInt64
    public let skipReason: String?
    public let flaggedCues: [RetimeCueItem]
    public let sid: UInt64?
    public let audioAid: UInt64?
    public let sampleMs: Int64?

    public init(
        verdictKind: RetimeVerdictKind,
        pairedTracks: [RetimePairedTrack],
        audioTrackId: UInt64?,
        audioName: String?,
        wordMatchPct: UInt8?,
        matchedWords: UInt64?,
        totalWords: UInt64?,
        hasVad: Bool?,
        totalCues: UInt64?,
        untouchedBlocks: UInt64,
        medianMoveMs: Int64?,
        p90MoveMs: Int64?,
        maxMoveMs: Int64?,
        vadConfirmed: UInt64?,
        wordOnly: UInt64?,
        gapFilled: UInt64?,
        shifted: UInt64?,
        sound: UInt64?,
        flaggedCount: UInt64,
        skipReason: String?,
        flaggedCues: [RetimeCueItem],
        sid: UInt64? = nil,
        audioAid: UInt64? = nil,
        sampleMs: Int64? = nil
    ) {
        self.verdictKind = verdictKind
        self.pairedTracks = pairedTracks
        self.audioTrackId = audioTrackId
        self.audioName = audioName
        self.wordMatchPct = wordMatchPct
        self.matchedWords = matchedWords
        self.totalWords = totalWords
        self.hasVad = hasVad
        self.totalCues = totalCues
        self.untouchedBlocks = untouchedBlocks
        self.medianMoveMs = medianMoveMs
        self.p90MoveMs = p90MoveMs
        self.maxMoveMs = maxMoveMs
        self.vadConfirmed = vadConfirmed
        self.wordOnly = wordOnly
        self.gapFilled = gapFilled
        self.shifted = shifted
        self.sound = sound
        self.flaggedCount = flaggedCount
        self.skipReason = skipReason
        self.flaggedCues = flaggedCues
        self.sid = sid
        self.audioAid = audioAid
        self.sampleMs = sampleMs
    }
}

/// Tool-specific structured detail payload stored on a track row.
public enum ToolTrackDetail: Equatable, Hashable, Sendable {
    case none
    case timing(TimingTrackDetail)
    case audio(AudioTrackDetail)
    case retime(RetimeTrackDetail)
}

/// One analyzed subtitle or audio track entry belonging to a `ToolFileEntry`.
public struct ToolTrackEntry: Equatable, Hashable, Sendable {
    public let trackId: UInt64
    public let trackName: String
    public let verdictKind: String
    public let verdictLabel: String
    public let isIssue: Bool
    public let syncCommand: String
    public let detail: String
    public let payload: ToolTrackDetail

    public var hasSyncCommand: Bool { !syncCommand.isEmpty }

    public init(
        trackId: UInt64,
        trackName: String,
        verdictKind: String,
        verdictLabel: String,
        isIssue: Bool,
        syncCommand: String = "",
        detail: String = "",
        payload: ToolTrackDetail = .none
    ) {
        self.trackId = trackId
        self.trackName = trackName
        self.verdictKind = verdictKind
        self.verdictLabel = verdictLabel
        self.isIssue = isIssue
        self.syncCommand = syncCommand
        self.detail = detail
        self.payload = payload
    }
}

/// One analyzed MKV file entry emitting a header plus track, error, or empty child rows.
public struct ToolFileEntry: Equatable, Hashable, Sendable {
    public let path: String
    public let label: String
    public let truncatedWarning: String
    public let errorText: String
    public let emptyBadge: String
    public let emptyLabel: String
    public let emptyDetail: String
    public let renderedText: String
    public let renderedVerboseText: String
    public let tracks: [ToolTrackEntry]
    public let fileDetail: ToolFileDetail

    public init(
        path: String,
        label: String,
        truncatedWarning: String = "",
        errorText: String = "",
        emptyBadge: String = "0 tracks",
        emptyLabel: String = "no text tracks",
        emptyDetail: String = "no text subtitle tracks to check",
        renderedText: String = "",
        renderedVerboseText: String = "",
        tracks: [ToolTrackEntry] = [],
        fileDetail: ToolFileDetail = .none
    ) {
        self.path = path
        self.label = label
        self.truncatedWarning = truncatedWarning
        self.errorText = errorText
        self.emptyBadge = emptyBadge
        self.emptyLabel = emptyLabel
        self.emptyDetail = emptyDetail
        self.renderedText = renderedText
        self.renderedVerboseText = renderedVerboseText
        self.tracks = tracks
        self.fileDetail = fileDetail
    }
}

/// One row in `ToolReportModel.rows`: either a non-selectable file header or a selectable child row.
public struct ToolReportRow: Identifiable, Equatable, Hashable, Sendable {
    public enum Kind: Equatable, Hashable, Sendable {
        case header
        case track
        case fileError
        case emptyFile
    }

    public struct SelectionKey: Equatable, Hashable, Sendable {
        public let fileIndex: Int
        public let trackIndex: Int?
        public let isError: Bool
        public let isEmptyFile: Bool
    }

    public struct RowID: Hashable, Sendable {
        public let kind: Kind
        public let fileIndex: Int
        public let trackIndex: Int?
    }

    public var id: RowID { RowID(kind: kind, fileIndex: fileIndex, trackIndex: trackIndex) }
    public let kind: Kind
    public let fileIndex: Int
    public let trackIndex: Int?
    public let label: String
    public let path: String
    public let truncatedWarning: String
    public let errorText: String
    public let trackId: UInt64?
    public let trackName: String
    public let verdictKind: String
    public let verdictLabel: String
    public let isIssue: Bool
    public let hasSyncCommand: Bool
    public let syncCommand: String
    public let detail: String
    public let displayTitle: String
    public let trackCount: Int
    public let issueCount: Int
    public let emptyBadge: String
    public let emptyLabel: String
    public let fileDetail: ToolFileDetail
    public let trackDetail: ToolTrackDetail

    public var isHeader: Bool { kind == .header }
    public var isSelectable: Bool { kind != .header }
    public var isError: Bool { kind == .fileError || (kind == .header && !errorText.isEmpty) }
    public var isEmptyFile: Bool { kind == .emptyFile || (kind == .header && errorText.isEmpty && trackCount == 0) }
    public var isTrack: Bool { kind == .track }

    public var selectionKey: SelectionKey? {
        guard isSelectable else {
            return nil
        }
        return SelectionKey(
            fileIndex: fileIndex,
            trackIndex: trackIndex,
            isError: kind == .fileError,
            isEmptyFile: kind == .emptyFile
        )
    }

    /// Summary badge displayed on file headers (error / emptyBadge / issues / tracks).
    public var headerBadgeText: String {
        if isError {
            return "error"
        }
        if isEmptyFile {
            return emptyBadge.isEmpty ? "0 tracks" : emptyBadge
        }
        if issueCount > 0 {
            return Words.counted(UInt64(issueCount), one: "issue", many: "issues")
        }
        return Words.counted(UInt64(trackCount), one: "track", many: "tracks")
    }

    fileprivate init(
        kind: Kind,
        fileIndex: Int,
        trackIndex: Int?,
        file: ToolFileEntry,
        issueCount: Int,
        track: ToolTrackEntry?
    ) {
        self.kind = kind
        self.fileIndex = fileIndex
        self.trackIndex = trackIndex
        self.label = file.label
        self.path = file.path
        self.truncatedWarning = file.truncatedWarning
        self.errorText = file.errorText
        self.trackId = track?.trackId
        self.trackName = track?.trackName ?? ""
        self.verdictKind = track?.verdictKind ?? ""
        self.verdictLabel = switch kind {
        case .header: ""
        case .track: track?.verdictLabel ?? ""
        case .fileError: "error"
        case .emptyFile: file.emptyLabel
        }
        self.isIssue = track?.isIssue ?? false
        self.hasSyncCommand = track?.hasSyncCommand ?? false
        self.syncCommand = track?.syncCommand ?? ""
        let statusDetail: String = switch kind {
        case .header, .track: ""
        case .fileError: file.errorText
        case .emptyFile: file.emptyDetail
        }
        self.detail = track?.detail ?? statusDetail
        self.displayTitle = switch kind {
        case .header: file.label
        case .track: track?.trackName ?? ""
        case .fileError, .emptyFile: statusDetail
        }
        self.trackCount = file.tracks.count
        self.issueCount = issueCount
        self.emptyBadge = file.emptyBadge
        self.emptyLabel = file.emptyLabel
        self.fileDetail = file.fileDetail
        self.trackDetail = track?.payload ?? .none
    }
}

/// Grouped report list model with `issuesOnly` filtering, header-skipping navigation, and notices.
@MainActor
@Observable
public final class ToolReportModel {
    public private(set) var files: [ToolFileEntry] = []
    public private(set) var rows: [ToolReportRow] = []
    public private(set) var allCount: Int = 0
    public private(set) var issuesCount: Int = 0
    public var summaryText: String = ""
    public private(set) var notices: [NoticeItem] = []

    @ObservationIgnored private var allRows: [ToolReportRow] = []
    private var _issuesOnly: Bool = false
    private var _selectedIndex: Int?

    public var issuesOnly: Bool {
        get { _issuesOnly }
        set {
            guard newValue != _issuesOnly else {
                return
            }
            let previous = selectedRow?.selectionKey
            _issuesOnly = newValue
            rebuildVisibleRows()
            reconcileSelection(preferred: previous)
        }
    }

    public var selectedIndex: Int? {
        get { _selectedIndex }
        set { selectRow(at: newValue) }
    }

    public var selectedRow: ToolReportRow? {
        guard let index = _selectedIndex, rows.indices.contains(index), rows[index].isSelectable else {
            return nil
        }
        return rows[index]
    }

    public var firstSelectableIndex: Int? {
        rows.firstIndex(where: \.isSelectable)
    }

    public var lastSelectableIndex: Int? {
        rows.lastIndex(where: \.isSelectable)
    }

    public var fileCount: Int {
        files.count
    }

    public var errors: [String] {
        notices.compactMap { $0.kind == .error ? $0.message : nil }
    }

    public var warnings: [String] {
        notices.compactMap { $0.kind == .warning ? $0.message : nil }
    }

    public init() {}

    /// Clears all files, visible rows, selection, counts, summary, and notices.
    public func clear() {
        files.removeAll()
        allRows.removeAll()
        rows.removeAll()
        _selectedIndex = nil
        allCount = 0
        issuesCount = 0
        summaryText = ""
        notices.removeAll()
    }

    /// Appends an analyzed file entry as a non-selectable header followed by its child row(s).
    public func appendFile(_ entry: ToolFileEntry) {
        let fileIndex = files.count
        let fileIssueCount = entry.tracks.reduce(into: 0) { count, track in
            if track.isIssue {
                count += 1
            }
        }

        var group: [ToolReportRow] = [
            ToolReportRow(
                kind: .header,
                fileIndex: fileIndex,
                trackIndex: nil,
                file: entry,
                issueCount: fileIssueCount,
                track: nil
            ),
        ]

        if !entry.errorText.isEmpty {
            allCount += 1
            issuesCount += 1
            group.append(
                ToolReportRow(
                    kind: .fileError,
                    fileIndex: fileIndex,
                    trackIndex: nil,
                    file: entry,
                    issueCount: fileIssueCount,
                    track: nil
                )
            )
        } else if entry.tracks.isEmpty {
            allCount += 1
            group.append(
                ToolReportRow(
                    kind: .emptyFile,
                    fileIndex: fileIndex,
                    trackIndex: nil,
                    file: entry,
                    issueCount: fileIssueCount,
                    track: nil
                )
            )
        } else {
            group.reserveCapacity(1 + entry.tracks.count)
            for (trackIndex, track) in entry.tracks.enumerated() {
                allCount += 1
                if track.isIssue {
                    issuesCount += 1
                }
                group.append(
                    ToolReportRow(
                        kind: .track,
                        fileIndex: fileIndex,
                        trackIndex: trackIndex,
                        file: entry,
                        issueCount: fileIssueCount,
                        track: track
                    )
                )
            }
        }

        files.append(entry)
        allRows.append(contentsOf: group)
        appendVisibleGroup(group)

        if _selectedIndex == nil {
            _selectedIndex = firstSelectableIndex
        }
    }

    /// Replaces the aggregated notices list, ordering errors before warnings.
    public func setNotices(errors: [String], warnings: [String]) {
        var next: [NoticeItem] = []
        next.reserveCapacity(errors.count + warnings.count)
        for message in errors {
            next.append(NoticeItem(id: next.count, kind: .error, message: message))
        }
        for message in warnings {
            next.append(NoticeItem(id: next.count, kind: .warning, message: message))
        }
        notices = next
    }

    /// Appends one diagnostic notice while preserving deterministic sequential IDs.
    public func addNotice(kind: NoticeItem.Kind, message: String) {
        notices.append(NoticeItem(id: notices.count, kind: kind, message: message))
    }

    /// Clears all aggregated notices without modifying file rows.
    public func clearNotices() {
        notices.removeAll()
    }

    /// Selects `index` if it is a valid selectable row, clears selection for `nil`, and ignores headers/out-of-bounds indices.
    public func selectRow(at index: Int?) {
        guard let index else {
            _selectedIndex = nil
            return
        }
        guard rows.indices.contains(index), rows[index].isSelectable else {
            return
        }
        _selectedIndex = index
    }

    /// Moves `selectedIndex` by `delta` selectable steps, skipping non-selectable file headers and clamping to bounds.
    @discardableResult
    public func moveSelection(by delta: Int) -> Int? {
        guard !rows.isEmpty else {
            return nil
        }
        guard let current = _selectedIndex else {
            let next = delta < 0 ? lastSelectableIndex : firstSelectableIndex
            _selectedIndex = next
            return next
        }
        guard rows.indices.contains(current) else {
            let next = lastSelectableIndex
            _selectedIndex = next
            return next
        }
        if delta == 0 {
            let next = rows[current].isHeader ? firstSelectableIndex : current
            _selectedIndex = next
            return next
        }

        var pos = current
        let stepDir = delta > 0 ? 1 : -1
        let steps = min(rows.count, abs(delta))
        for _ in 0..<steps {
            var candidate: Int?
            var r = pos + stepDir
            while r >= 0 && r < rows.count {
                if rows[r].isSelectable {
                    candidate = r
                    break
                }
                r += stepDir
            }
            guard let found = candidate else {
                break
            }
            pos = found
        }
        let next = rows[pos].isHeader ? firstSelectableIndex : pos
        _selectedIndex = next
        return next
    }

    /// Returns the visible row at `index`, or `nil` when out of bounds.
    public func row(at index: Int) -> ToolReportRow? {
        rows.indices.contains(index) ? rows[index] : nil
    }

    /// Returns the stored `ToolFileEntry` at `index`, or `nil` when out of bounds.
    public func file(at index: Int) -> ToolFileEntry? {
        files.indices.contains(index) ? files[index] : nil
    }

    /// Reconciles `selectedIndex` to keep `preferred` selected if visible, falling back to `firstSelectableIndex`.
    public func reconcileSelection(preferred: ToolReportRow.SelectionKey? = nil) {
        if let preferred, let matching = rows.firstIndex(where: { $0.selectionKey == preferred }) {
            _selectedIndex = matching
            return
        }
        _selectedIndex = firstSelectableIndex
    }

    private func appendVisibleGroup(_ group: [ToolReportRow]) {
        guard _issuesOnly else {
            rows.append(contentsOf: group)
            return
        }
        let matchingChildren = group.dropFirst().filter { $0.isIssue || $0.kind == .fileError }
        guard !matchingChildren.isEmpty, let header = group.first else {
            return
        }
        rows.append(header)
        rows.append(contentsOf: matchingChildren)
    }

    private func rebuildVisibleRows() {
        guard _issuesOnly else {
            rows = allRows
            return
        }
        var filtered: [ToolReportRow] = []
        var idx = 0
        while idx < allRows.count {
            let header = allRows[idx]
            let fileIndex = header.fileIndex
            var nextIdx = idx + 1
            var matchingChildren: [ToolReportRow] = []
            while nextIdx < allRows.count && allRows[nextIdx].fileIndex == fileIndex {
                let child = allRows[nextIdx]
                if child.isIssue || child.kind == .fileError {
                    matchingChildren.append(child)
                }
                nextIdx += 1
            }
            if !matchingChildren.isEmpty {
                filtered.append(header)
                filtered.append(contentsOf: matchingChildren)
            }
            idx = nextIdx
        }
        rows = filtered
    }
}
