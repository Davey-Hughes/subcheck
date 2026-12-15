import Observation
import os
import XCTest
@testable import SubcheckCore

final class ToolReportModelTests: XCTestCase {
    @MainActor
    func testFileHeaderGroupingAndSpecialRowStates() {
        let model = ToolReportModel()
        XCTAssertTrue(model.files.isEmpty)
        XCTAssertTrue(model.rows.isEmpty)
        XCTAssertNil(model.selectedIndex)
        XCTAssertNil(model.selectedRow)
        XCTAssertNil(model.firstSelectableIndex)
        XCTAssertEqual(model.allCount, 0)
        XCTAssertEqual(model.issuesCount, 0)
        XCTAssertEqual(model.summaryText, "")
        XCTAssertTrue(model.notices.isEmpty)
        XCTAssertNil(model.file(at: -1))
        XCTAssertNil(model.file(at: 0))
        XCTAssertNil(model.row(at: -1))
        XCTAssertNil(model.row(at: 0))

        model.appendFile(
            Self.makeFile(
                path: "/media/ep01.mkv",
                label: "ep01.mkv",
                tracks: [
                    Self.makeTrack(
                        id: 1,
                        name: "Dialogue",
                        verdictKind: "inSync",
                        verdictLabel: "in sync",
                        isIssue: false,
                        detail: "(100 times, 0 in 5 of 5 windows)"
                    ),
                    Self.makeTrack(
                        id: 2,
                        name: "Signs",
                        verdictKind: "shifted",
                        verdictLabel: "2 frames late",
                        isIssue: true,
                        syncCommand: "mkvmerge --sync 2:-83",
                        detail: "(20 times, +2 in 1 of 1 windows)"
                    ),
                ],
                truncatedWarning: "truncated file",
                fileDetail: .timing(videoFps: "23.976 fps", cutsSummary: "100 keyframes, 90 of them cuts")
            )
        )
        model.appendFile(
            Self.makeFile(
                path: "/media/audio.mkv",
                label: "audio.mkv",
                tracks: []
            )
        )
        model.appendFile(
            Self.makeFile(
                path: "/media/broken.mkv",
                label: "broken.mkv",
                tracks: [],
                errorText: "parse error at byte 0"
            )
        )

        // 3 headers + 2 tracks + 1 empty-file row + 1 file-error row = 7 rows.
        XCTAssertEqual(model.fileCount, 3)
        XCTAssertEqual(model.rows.count, 7)
        XCTAssertEqual(model.allCount, 4)
        XCTAssertEqual(model.issuesCount, 2)
        // First appendFile auto-selects first selectable row (row 1).
        XCTAssertEqual(model.selectedIndex, 1)
        XCTAssertEqual(model.firstSelectableIndex, 1)

        // Row 0: ep01.mkv header
        let r0 = model.rows[0]
        XCTAssertEqual(r0.kind, .header)
        XCTAssertTrue(r0.isHeader)
        XCTAssertFalse(r0.isSelectable)
        XCTAssertFalse(r0.isError)
        XCTAssertFalse(r0.isEmptyFile)
        XCTAssertEqual(r0.fileIndex, 0)
        XCTAssertNil(r0.trackIndex)
        XCTAssertEqual(r0.label, "ep01.mkv")
        XCTAssertEqual(r0.path, "/media/ep01.mkv")
        XCTAssertEqual(r0.truncatedWarning, "truncated file")
        XCTAssertEqual(r0.displayTitle, "ep01.mkv")
        XCTAssertEqual(r0.verdictLabel, "")
        XCTAssertEqual(r0.detail, "")
        XCTAssertEqual(r0.trackCount, 2)
        XCTAssertEqual(r0.issueCount, 1)
        XCTAssertEqual(r0.headerBadgeText, "1 issue")
        XCTAssertEqual(
            r0.fileDetail,
            .timing(videoFps: "23.976 fps", cutsSummary: "100 keyframes, 90 of them cuts")
        )
        XCTAssertNil(r0.selectionKey)

        // Row 1: track 1
        let r1 = model.rows[1]
        XCTAssertEqual(r1.kind, .track)
        XCTAssertFalse(r1.isHeader)
        XCTAssertTrue(r1.isSelectable)
        XCTAssertTrue(r1.isTrack)
        XCTAssertEqual(r1.fileIndex, 0)
        XCTAssertEqual(r1.trackIndex, 0)
        XCTAssertEqual(r1.trackId, 1)
        XCTAssertEqual(r1.trackName, "Dialogue")
        XCTAssertEqual(r1.displayTitle, "Dialogue")
        XCTAssertEqual(r1.verdictKind, "inSync")
        XCTAssertEqual(r1.verdictLabel, "in sync")
        XCTAssertFalse(r1.isIssue)
        XCTAssertFalse(r1.hasSyncCommand)
        XCTAssertEqual(r1.syncCommand, "")
        XCTAssertEqual(r1.detail, "(100 times, 0 in 5 of 5 windows)")

        // Row 2: track 2
        let r2 = model.rows[2]
        XCTAssertEqual(r2.trackIndex, 1)
        XCTAssertEqual(r2.trackId, 2)
        XCTAssertEqual(r2.verdictKind, "shifted")
        XCTAssertTrue(r2.isIssue)
        XCTAssertTrue(r2.hasSyncCommand)
        XCTAssertEqual(r2.syncCommand, "mkvmerge --sync 2:-83")

        // Row 3: audio.mkv header; Row 4: selectable emptyFile row
        let r3 = model.rows[3]
        XCTAssertTrue(r3.isHeader)
        XCTAssertTrue(r3.isEmptyFile)
        XCTAssertFalse(r3.isError)
        XCTAssertEqual(r3.emptyBadge, "0 tracks")
        XCTAssertEqual(r3.emptyLabel, "no text tracks")
        XCTAssertEqual(r3.headerBadgeText, "0 tracks")

        let r4 = model.rows[4]
        XCTAssertEqual(r4.kind, .emptyFile)
        XCTAssertFalse(r4.isHeader)
        XCTAssertTrue(r4.isEmptyFile)
        XCTAssertFalse(r4.isError)
        XCTAssertFalse(r4.isIssue)
        XCTAssertEqual(r4.displayTitle, "no text subtitle tracks to check")
        XCTAssertEqual(r4.verdictLabel, "no text tracks")
        XCTAssertEqual(r4.emptyBadge, "0 tracks")
        XCTAssertEqual(r4.emptyLabel, "no text tracks")
        XCTAssertEqual(r4.detail, "no text subtitle tracks to check")
        XCTAssertEqual(r4.fileIndex, 1)
        XCTAssertNil(r4.trackIndex)

        // Row 5: broken.mkv header; Row 6: selectable fileError row
        let r5 = model.rows[5]
        XCTAssertTrue(r5.isHeader)
        XCTAssertTrue(r5.isError)
        XCTAssertEqual(r5.headerBadgeText, "error")

        let r6 = model.rows[6]
        XCTAssertEqual(r6.kind, .fileError)
        XCTAssertFalse(r6.isHeader)
        XCTAssertTrue(r6.isError)
        XCTAssertFalse(r6.isEmptyFile)
        XCTAssertFalse(r6.isIssue)
        XCTAssertEqual(r6.displayTitle, "parse error at byte 0")
        XCTAssertEqual(r6.verdictLabel, "error")
        XCTAssertEqual(r6.detail, "parse error at byte 0")
        XCTAssertEqual(r6.fileIndex, 2)
        XCTAssertEqual(r6.errorText, "parse error at byte 0")

        // 0-track vs 1-track empty badges and plural track header badges
        let singleAudioModel = ToolReportModel()
        singleAudioModel.appendFile(
            Self.makeFile(
                path: "/media/one.mkv",
                label: "one.mkv",
                tracks: [],
                emptyBadge: "1 track",
                emptyLabel: "1 audio track",
                emptyDetail: "one audio track, nothing to compare"
            )
        )
        singleAudioModel.appendFile(
            Self.makeFile(
                path: "/media/clean.mkv",
                label: "clean.mkv",
                tracks: [
                    Self.makeTrack(id: 1, name: "T1", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false),
                    Self.makeTrack(id: 2, name: "T2", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false),
                ]
            )
        )
        XCTAssertEqual(singleAudioModel.rows[0].headerBadgeText, "1 track")
        XCTAssertEqual(singleAudioModel.rows[1].verdictLabel, "1 audio track")
        XCTAssertEqual(singleAudioModel.rows[1].detail, "one audio track, nothing to compare")
        XCTAssertEqual(singleAudioModel.rows[2].headerBadgeText, "2 tracks")
    }

    @MainActor
    func testIssuesOnlyFilteringPreservesValidSelectionAndFallsBackFromCleanSelection() {
        let model = ToolReportModel()
        model.appendFile(
            Self.makeFile(
                path: "/media/clean.mkv",
                label: "clean.mkv",
                tracks: [
                    Self.makeTrack(id: 1, name: "Dialogue", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false),
                    Self.makeTrack(id: 2, name: "Signs", verdictKind: "tooFew", verdictLabel: "too few lines", isIssue: false),
                ]
            )
        )
        model.appendFile(
            Self.makeFile(
                path: "/media/zero_tracks.mkv",
                label: "zero_tracks.mkv",
                tracks: []
            )
        )
        model.appendFile(
            Self.makeFile(
                path: "/media/broken.mkv",
                label: "broken.mkv",
                tracks: [],
                errorText: "cannot open: permission denied"
            )
        )
        model.appendFile(
            Self.makeFile(
                path: "/media/mixed.mkv",
                label: "mixed.mkv",
                tracks: [
                    Self.makeTrack(id: 1, name: "Clean", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false),
                    Self.makeTrack(id: 2, name: "Late", verdictKind: "shifted", verdictLabel: "1 frame late", isIssue: true, syncCommand: "mkvmerge --sync 2:-42"),
                    Self.makeTrack(id: 3, name: "Conflicting", verdictKind: "conflict", verdictLabel: "conflict", isIssue: true),
                    Self.makeTrack(id: 4, name: "BrokenTrack", verdictKind: "readError", verdictLabel: "cannot read: corrupt block", isIssue: true),
                ]
            )
        )

        // All rows: 4 headers + 2 + 1 + 1 + 4 = 12 rows. Selectable = 8, issues = 4.
        XCTAssertEqual(model.rows.count, 12)
        XCTAssertEqual(model.allCount, 8)
        XCTAssertEqual(model.issuesCount, 4)

        // Select an issue track in mixed.mkv (track 3 at index 10).
        model.selectRow(at: 10)
        XCTAssertEqual(model.selectedRow?.trackId, 3)
        XCTAssertEqual(model.selectedRow?.label, "mixed.mkv")

        // Enabling issuesOnly keeps track 3 selected at its new filtered index!
        model.issuesOnly = true
        XCTAssertEqual(model.rows.count, 6) // H(broken) + err + H(mixed) + 3 issues
        XCTAssertEqual(model.rows[0].label, "broken.mkv")
        XCTAssertTrue(model.rows[1].isError)
        XCTAssertEqual(model.rows[2].label, "mixed.mkv")
        XCTAssertEqual(model.rows[3].trackId, 2)
        XCTAssertEqual(model.rows[4].trackId, 3)
        XCTAssertEqual(model.rows[5].trackId, 4)
        XCTAssertEqual(model.selectedIndex, 4)
        XCTAssertEqual(model.selectedRow?.trackId, 3)
        XCTAssertEqual(model.selectedRow?.label, "mixed.mkv")

        // Restoring All preserves track 3 back at index 10.
        model.issuesOnly = false
        XCTAssertEqual(model.rows.count, 12)
        XCTAssertEqual(model.selectedIndex, 10)
        XCTAssertEqual(model.selectedRow?.trackId, 3)

        // Selecting a clean track (index 1 in clean.mkv) then enabling issuesOnly moves selection
        // to the first remaining selectable issue row (broken.mkv error at index 1).
        model.selectRow(at: 1)
        XCTAssertEqual(model.selectedRow?.label, "clean.mkv")
        model.issuesOnly = true
        XCTAssertEqual(model.selectedIndex, 1)
        XCTAssertEqual(model.selectedRow?.label, "broken.mkv")
        XCTAssertTrue(model.selectedRow?.isError == true)

        // Filtering only clean/empty files leaves 0 rows and nil selection.
        let cleanOnly = ToolReportModel()
        cleanOnly.issuesOnly = true
        cleanOnly.appendFile(
            Self.makeFile(
                path: "/media/ok.mkv",
                label: "ok.mkv",
                tracks: [
                    Self.makeTrack(id: 1, name: "T1", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false)
                ]
            )
        )
        XCTAssertTrue(cleanOnly.rows.isEmpty)
        XCTAssertNil(cleanOnly.selectedIndex)
        XCTAssertNil(cleanOnly.selectedRow)
    }

    @MainActor
    func testMoveSelectionSkipsHeadersAndClamps() {
        let model = ToolReportModel()
        XCTAssertNil(model.moveSelection(by: 1))
        XCTAssertNil(model.moveSelection(by: -1))

        model.appendFile(
            Self.makeFile(
                path: "/media/ep01.mkv",
                label: "ep01.mkv",
                tracks: [
                    Self.makeTrack(id: 1, name: "T1", verdictKind: "inSync", verdictLabel: "in sync", isIssue: false),
                    Self.makeTrack(id: 2, name: "T2", verdictKind: "shifted", verdictLabel: "1 frame late", isIssue: true),
                ]
            )
        )
        model.appendFile(Self.makeFile(path: "/media/empty.mkv", label: "empty.mkv", tracks: []))
        model.appendFile(Self.makeFile(path: "/media/err.mkv", label: "err.mkv", tracks: [], errorText: "bad mkv"))

        // Layout:
        // 0: H(ep01)
        // 1: T1
        // 2: T2
        // 3: H(empty)
        // 4: EmptyFile
        // 5: H(err)
        // 6: FileError
        XCTAssertEqual(model.selectedIndex, 1)

        // Direct selection rejects headers and out-of-bounds indices while nil clears selection.
        model.selectRow(at: 0)
        XCTAssertEqual(model.selectedIndex, 1)
        model.selectRow(at: 99)
        XCTAssertEqual(model.selectedIndex, 1)
        model.selectedIndex = 3
        XCTAssertEqual(model.selectedIndex, 1)

        XCTAssertEqual(model.moveSelection(by: -1), 1)
        XCTAssertEqual(model.moveSelection(by: 1), 2)
        XCTAssertEqual(model.moveSelection(by: 1), 4) // skips header at 3
        XCTAssertEqual(model.moveSelection(by: 1), 6) // skips header at 5
        XCTAssertEqual(model.moveSelection(by: 1), 6) // clamps at end
        XCTAssertEqual(model.moveSelection(by: -1), 4)
        XCTAssertEqual(model.moveSelection(by: -1), 2)
        XCTAssertEqual(model.moveSelection(by: -1), 1)
        XCTAssertEqual(model.moveSelection(by: 2), 4)
        XCTAssertEqual(model.moveSelection(by: 0), 4)

        model.selectRow(at: nil)
        XCTAssertNil(model.selectedIndex)
        XCTAssertNil(model.selectedRow)
        XCTAssertEqual(model.moveSelection(by: 1), 1)

        model.selectRow(at: nil)
        XCTAssertEqual(model.moveSelection(by: -1), 6)

        // Under issuesOnly: 0: H(ep01), 1: T2, 2: H(err), 3: FileError
        model.issuesOnly = true
        XCTAssertEqual(model.selectedIndex, 3)
        XCTAssertEqual(model.moveSelection(by: -1), 1)
        XCTAssertEqual(model.moveSelection(by: 1), 3)

        model.clear()
        model.clear()
        XCTAssertTrue(model.rows.isEmpty)
        XCTAssertNil(model.selectedIndex)
        XCTAssertNil(model.moveSelection(by: 1))
    }

    @MainActor
    func testNoticesAggregationSummaryAndObservation() {
        let model = ToolReportModel()
        let noticesObserved = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = model.notices
        } onChange: {
            noticesObserved.withLock { $0 += 1 }
        }

        model.setNotices(
            errors: ["missing path A", "missing path B"],
            warnings: ["skipped symlink C"]
        )
        XCTAssertEqual(noticesObserved.withLock { $0 }, 1)
        XCTAssertEqual(model.notices.count, 3)
        XCTAssertEqual(model.notices[0], NoticeItem(id: 0, kind: .error, message: "missing path A"))
        XCTAssertEqual(model.notices[0].label, "Error: missing path A")
        XCTAssertEqual(model.notices[1], NoticeItem(id: 1, kind: .error, message: "missing path B"))
        XCTAssertEqual(model.notices[2], NoticeItem(id: 2, kind: .warning, message: "skipped symlink C"))
        XCTAssertEqual(model.notices[2].label, "Warning: skipped symlink C")
        XCTAssertEqual(model.errors, ["missing path A", "missing path B"])
        XCTAssertEqual(model.warnings, ["skipped symlink C"])

        model.addNotice(kind: .warning, message: "late warning")
        XCTAssertEqual(model.notices.count, 4)
        XCTAssertEqual(model.notices[3], NoticeItem(id: 3, kind: .warning, message: "late warning"))

        model.summaryText = "2 files · 1 shifted"
        XCTAssertEqual(model.summaryText, "2 files · 1 shifted")

        model.clearNotices()
        XCTAssertTrue(model.notices.isEmpty)

        model.setNotices(errors: ["err"], warnings: ["warn"])
        model.clear()
        XCTAssertTrue(model.notices.isEmpty)
        XCTAssertEqual(model.summaryText, "")
        XCTAssertEqual(model.allCount, 0)
        XCTAssertEqual(model.issuesCount, 0)
    }

    @MainActor
    func testTrackDetailJumpMetadataPreserved() {
        let timingDetail = TimingTrackDetail(
            verdictKind: .shifted,
            ownVerdictLabel: nil,
            stretches: [],
            rivalNote: nil,
            sharedNote: nil,
            mixedNote: nil,
            offsetHeaders: [],
            styleRows: [],
            widePeaks: [],
            sid: 2,
            sampleMs: 12_340,
            sampleExactFrame: true
        )
        let defaultTimingDetail = TimingTrackDetail(
            verdictKind: .inSync,
            ownVerdictLabel: nil,
            stretches: [],
            rivalNote: nil,
            sharedNote: nil,
            mixedNote: nil,
            offsetHeaders: [],
            styleRows: [],
            widePeaks: []
        )
        XCTAssertNil(defaultTimingDetail.sid)
        XCTAssertNil(defaultTimingDetail.sampleMs)
        XCTAssertFalse(defaultTimingDetail.sampleExactFrame)

        let audioDetail = AudioTrackDetail(
            verdictKind: .off,
            referenceTrackId: 0,
            altSyncCommand: nil,
            adviceNote: nil,
            languageNote: nil,
            unclearWindows: [],
            pairWindows: [],
            aid: 3
        )
        let defaultAudioDetail = AudioTrackDetail(
            verdictKind: .reference,
            referenceTrackId: nil,
            altSyncCommand: nil,
            adviceNote: nil,
            languageNote: nil,
            unclearWindows: [],
            pairWindows: []
        )
        XCTAssertEqual(defaultAudioDetail.aid, 0)

        let retimeDetail = RetimeTrackDetail(
            verdictKind: .retimed,
            pairedTracks: [],
            audioTrackId: 1,
            audioName: "Japanese",
            wordMatchPct: nil,
            matchedWords: nil,
            totalWords: nil,
            hasVad: nil,
            totalCues: nil,
            untouchedBlocks: 0,
            medianMoveMs: nil,
            p90MoveMs: nil,
            maxMoveMs: nil,
            vadConfirmed: nil,
            wordOnly: nil,
            gapFilled: nil,
            shifted: nil,
            sound: nil,
            flaggedCount: 0,
            skipReason: nil,
            flaggedCues: [],
            sid: 1,
            audioAid: 2,
            sampleMs: 5_000
        )
        let defaultRetimeDetail = RetimeTrackDetail(
            verdictKind: .alreadyAligned,
            pairedTracks: [],
            audioTrackId: nil,
            audioName: nil,
            wordMatchPct: nil,
            matchedWords: nil,
            totalWords: nil,
            hasVad: nil,
            totalCues: nil,
            untouchedBlocks: 0,
            medianMoveMs: nil,
            p90MoveMs: nil,
            maxMoveMs: nil,
            vadConfirmed: nil,
            wordOnly: nil,
            gapFilled: nil,
            shifted: nil,
            sound: nil,
            flaggedCount: 0,
            skipReason: nil,
            flaggedCues: []
        )
        XCTAssertNil(defaultRetimeDetail.sid)
        XCTAssertNil(defaultRetimeDetail.audioAid)
        XCTAssertNil(defaultRetimeDetail.sampleMs)

        let model = ToolReportModel()
        model.appendFile(
            Self.makeFile(
                path: "/media/jump.mkv",
                label: "jump.mkv",
                tracks: [
                    Self.makeTrack(
                        id: 1,
                        name: "Timing",
                        verdictKind: "shifted",
                        verdictLabel: "2 frames late",
                        isIssue: true,
                        payload: .timing(timingDetail)
                    ),
                    Self.makeTrack(
                        id: 2,
                        name: "Audio",
                        verdictKind: "off",
                        verdictLabel: "50 ms late",
                        isIssue: true,
                        payload: .audio(audioDetail)
                    ),
                    Self.makeTrack(
                        id: 3,
                        name: "Retime",
                        verdictKind: "retimed",
                        verdictLabel: "retimed",
                        isIssue: true,
                        payload: .retime(retimeDetail)
                    ),
                ]
            )
        )

        XCTAssertEqual(model.rows.count, 4)

        guard case let .timing(roundTrippedTiming) = model.rows[1].trackDetail else {
            return XCTFail("Expected .timing detail")
        }
        XCTAssertEqual(roundTrippedTiming.sid, 2)
        XCTAssertEqual(roundTrippedTiming.sampleMs, 12_340)
        XCTAssertTrue(roundTrippedTiming.sampleExactFrame)

        guard case let .audio(roundTrippedAudio) = model.rows[2].trackDetail else {
            return XCTFail("Expected .audio detail")
        }
        XCTAssertEqual(roundTrippedAudio.aid, 3)

        guard case let .retime(roundTrippedRetime) = model.rows[3].trackDetail else {
            return XCTFail("Expected .retime detail")
        }
        XCTAssertEqual(roundTrippedRetime.sid, 1)
        XCTAssertEqual(roundTrippedRetime.audioAid, 2)
        XCTAssertEqual(roundTrippedRetime.sampleMs, 5_000)
    }

    private static func makeTrack(
        id: UInt64,
        name: String,
        verdictKind: String,
        verdictLabel: String,
        isIssue: Bool,
        syncCommand: String = "",
        detail: String = "",
        payload: ToolTrackDetail = .none
    ) -> ToolTrackEntry {
        ToolTrackEntry(
            trackId: id,
            trackName: name,
            verdictKind: verdictKind,
            verdictLabel: verdictLabel,
            isIssue: isIssue,
            syncCommand: syncCommand,
            detail: detail,
            payload: payload
        )
    }

    private static func makeFile(
        path: String,
        label: String,
        tracks: [ToolTrackEntry],
        errorText: String = "",
        truncatedWarning: String = "",
        emptyBadge: String = "0 tracks",
        emptyLabel: String = "no text tracks",
        emptyDetail: String = "no text subtitle tracks to check",
        fileDetail: ToolFileDetail = .none
    ) -> ToolFileEntry {
        ToolFileEntry(
            path: path,
            label: label,
            truncatedWarning: truncatedWarning,
            errorText: errorText,
            emptyBadge: emptyBadge,
            emptyLabel: emptyLabel,
            emptyDetail: emptyDetail,
            renderedText: "\(label)\n",
            renderedVerboseText: "\(label)\n",
            tracks: tracks,
            fileDetail: fileDetail
        )
    }
}
