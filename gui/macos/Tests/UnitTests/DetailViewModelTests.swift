import XCTest
import SubcheckCore

final class DetailViewModelTests: XCTestCase {
    @MainActor
    func testNilDetailClearsFieldsAndUnchangedPreservesDetail() {
        let model = DetailViewModel()
        XCTAssertFalse(model.shown)
        XCTAssertEqual(model.file, "")
        XCTAssertNil(model.kind)
        XCTAssertEqual(model.kindLabel, "")
        XCTAssertEqual(model.place, "")
        XCTAssertEqual(model.nowSegments, [])
        XCTAssertEqual(model.fixedSegments, [])
        XCTAssertFalse(model.rewordable)
        XCTAssertFalse(model.isRetime)
        XCTAssertFalse(model.retimeLocked)
        XCTAssertEqual(model.retimeCues, [])
        XCTAssertEqual(model.banners, [])
        XCTAssertEqual(model.technicalLines, [])
        XCTAssertEqual(model.episodeLog, [])

        model.apply(detail: DetailNow(detail: Self.lineDetail()), logs: LogsNow(logs: FileLogs(log: ["Checked OK"], applyLog: [])))
        XCTAssertTrue(model.shown)
        XCTAssertEqual(model.episodeLog, ["Checked OK"])

        // Passing nil for detail leaves detail intact while updating logs.
        model.apply(detail: nil, logs: LogsNow(logs: FileLogs(log: ["Updated"], applyLog: [])))
        XCTAssertTrue(model.shown)
        XCTAssertEqual(model.file, "/m/S1/E03.mkv")
        XCTAssertEqual(model.episodeLog, ["Updated"])

        // Passing DetailNow(detail: nil) and LogsNow(logs: nil) clears everything.
        model.apply(detail: DetailNow(detail: nil), logs: LogsNow(logs: nil))
        XCTAssertFalse(model.shown)
        XCTAssertEqual(model.file, "")
        XCTAssertEqual(model.nowSegments, [])
        XCTAssertEqual(model.fixedSegments, [])
        XCTAssertEqual(model.before, [])
        XCTAssertEqual(model.after, [])
        XCTAssertEqual(model.technicalLines, [])
        XCTAssertEqual(model.episodeLog, [])
        XCTAssertFalse(model.rewordable)
        XCTAssertFalse(model.isRetime)
        XCTAssertFalse(model.retimeLocked)
        XCTAssertEqual(model.retimeSummary, [])
        XCTAssertEqual(model.retimeCues, [])
    }

    @MainActor
    func testTypoDetailFieldsSegmentsFixedTitleBannersAndMarks() {
        let model = DetailViewModel()
        var d = Self.lineDetail()
        d.note = .changed
        d.checking = .asking(answered: 1, chunks: 4)
        d.truncated = Truncated(declaredEnd: 2_000_000, fileSize: 1_000_000)
        d.group = Group(
            members: [
                Member(label: "E01", fix: nil),
                Member(label: "E02", fix: .shift(frames: -3)),
                Member(label: "E04", fix: .partial),
            ],
            hidden: 5
        )
        d.mark = .wouldApply

        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertTrue(model.shown)
        XCTAssertEqual(model.file, "/m/S1/E03.mkv")
        XCTAssertEqual(model.kind, .llm)
        XCTAssertEqual(model.kindLabel, "Typo")
        XCTAssertEqual(model.place, "E03 · 12:34")
        XCTAssertEqual(model.state, .accepted)
        XCTAssertEqual(model.stateGlyph, "✓")
        XCTAssertEqual(model.stateWord, "Accepted")
        XCTAssertFalse(model.edited)
        XCTAssertEqual(model.nowTitle, "− In the subtitles now")
        XCTAssertEqual(model.fixedTitle, "+ With the fix")
        XCTAssertTrue(model.rewordable)
        XCTAssertFalse(model.isRetime)

        XCTAssertEqual(
            model.nowSegments,
            [
                TextSegment(text: "𝄞 ", highlighted: false),
                TextSegment(text: "Your", highlighted: true),
                TextSegment(text: " going <there> & back", highlighted: false),
            ]
        )
        XCTAssertEqual(
            model.fixedSegments,
            [
                TextSegment(text: "𝄞 ", highlighted: false),
                TextSegment(text: "You're", highlighted: true),
                TextSegment(text: " going <there> & back", highlighted: false),
            ]
        )
        XCTAssertEqual(model.reason, "your for you're")
        XCTAssertEqual(model.before, ["First before", "Second before"])
        XCTAssertEqual(model.after, ["After"])
        XCTAssertEqual(model.timingLines, [])
        XCTAssertEqual(
            model.episodesText,
            "In 8 places: E01, E02 (3 frames early), E04 (partly off); 5 more the filter hides"
        )
        XCTAssertTrue(model.isOf("E03"))
        XCTAssertTrue(model.isOf("E02"))
        XCTAssertFalse(model.isOf("E05"))
        XCTAssertFalse(model.isOf(""))

        XCTAssertEqual(
            model.banners,
            [
                "This episode changed since it was checked",
                "Being checked again",
                "Checked from a copy cut short: 976.6 KiB of 1.9 MiB",
            ]
        )
        XCTAssertEqual(model.markText, "The preview would apply it")
        XCTAssertEqual(
            model.technicalLines,
            [
                "File: /m/S1/E03.mkv",
                "Track 3, sid 2: Full (en)",
                "Starts at 0:12:34.450",
                "Also in 2 other places",
            ]
        )

        // Edited wording flips fixedTitle and missing/queued/sub-KiB truncated banners render cleanly.
        d.edited = true
        d.note = .missing
        d.checking = .queued
        d.truncated = Truncated(declaredEnd: 1024, fileSize: 512)
        d.group = Group(members: [Member(label: "E01", fix: .shift(frames: 1))], hidden: 0)
        d.mark = .byHand(why: "styled line")
        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertTrue(model.edited)
        XCTAssertEqual(model.fixedTitle, "+ With your wording")
        XCTAssertEqual(model.episodesText, "In 1 place: E01 (1 frame late)")
        XCTAssertEqual(
            model.banners,
            [
                "This episode's file is missing",
                "Waiting to be checked again",
                "Checked from a copy cut short: 512 bytes of 1.0 KiB",
            ]
        )
        XCTAssertEqual(model.markText, "Left for a fix by hand: styled line")
    }

    @MainActor
    func testTimingDetailFieldsAndNonRewordable() {
        let model = DetailViewModel()
        var d = Self.lineDetail()
        d.atMs = nil
        d.track = Track(id: 4, sid: 3, name: nil, language: "")
        d.more = 0
        d.state = .rejected
        d.kind = .timing(
            stretches: [
                Stretch(frames: 2, fromMs: nil, toMs: 60_000),
                Stretch(frames: 0, fromMs: 60_000, toMs: 120_500),
                Stretch(frames: -1, fromMs: 120_500, toMs: nil),
            ],
            unshifted: [Times(startMs: 1_000, endMs: 2_000), Times(startMs: 3_000, endMs: 4_000)],
            opens: TimingMoment(atMs: 2_500, sid: 3, onFrame: true)
        )

        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertTrue(model.shown)
        XCTAssertEqual(model.kind, .timing)
        XCTAssertEqual(model.kindLabel, "Timing")
        XCTAssertEqual(model.place, "E03")
        XCTAssertEqual(model.stateGlyph, "✕")
        XCTAssertEqual(model.stateWord, "Rejected")
        XCTAssertFalse(model.rewordable)
        XCTAssertFalse(model.isRetime)
        XCTAssertEqual(model.before, [])
        XCTAssertEqual(model.after, [])
        XCTAssertEqual(
            model.timingLines,
            [
                "2 frames late, from the start to 0:01:00.000",
                "In sync, from 0:01:00.000 to 0:02:00.500",
                "1 frame early, from 0:02:00.500 to the end",
                "2 lines stay where they are",
                "Show in Video opens it at 0:00:02.500, on the frame that shows the error",
            ]
        )
        XCTAssertEqual(model.technicalLines, ["File: /m/S1/E03.mkv", "Track 4, sid 3"])

        d.kind = .timing(
            stretches: [Stretch(frames: 1, fromMs: nil, toMs: nil)],
            unshifted: [Times(startMs: 1_000, endMs: 2_000)],
            opens: TimingMoment(atMs: 9_000, sid: nil, onFrame: false)
        )
        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertEqual(
            model.timingLines,
            [
                "1 frame late, from the start to the end",
                "1 line stays where it is",
                "Show in Video opens it at 0:00:09.000, on the first line of a stretch that moves",
            ]
        )
    }

    @MainActor
    func testRetimeDetailSummaryCuesAndLockConflictTooltips() {
        let model = DetailViewModel()
        var d = Self.lineDetail()
        d.atMs = nil
        d.track = Track(id: 2, sid: 1, name: "English Full", language: "en")
        d.more = 0
        d.state = .pending

        var rd = RetimeDetail(
            trackName: "English Full",
            pairedTracks: ["English Plain"],
            audioTrack: 1,
            audioName: "English Dub",
            audioLanguage: "eng",
            totalCues: 12,
            wordMatchPct: 92,
            hasVad: true,
            medianMoveMs: 140,
            p90MoveMs: 620,
            maxMoveMs: 1850,
            vadConfirmed: 7,
            wordOnly: 2,
            gapFilled: 1,
            shifted: 1,
            sound: 1,
            skippedCount: 1,
            untouchedBlocks: 0,
            locked: false,
            flagged: [
                FlaggedCue(
                    cueIndex: 1,
                    oldStartMs: 4_000,
                    newStartMs: 5_250,
                    moveMs: 1_250,
                    durationMs: 1_500,
                    class: .wordOnly,
                    reason: "large move (+1250 ms)",
                    text: "Wait for me!",
                    skipped: true,
                    skipConflict: nil
                ),
                FlaggedCue(
                    cueIndex: 4,
                    oldStartMs: 12_000,
                    newStartMs: 11_300,
                    moveMs: -700,
                    durationMs: 380,
                    class: .gapFilled,
                    reason: "gap-filled, short (380 ms)",
                    text: "Go!",
                    skipped: false,
                    skipConflict: "cue #5 start (12000 ms) crosses cue #4 start (12100 ms)"
                ),
            ],
            opens: RetimeMoment(cueIndex: 1, atMs: 4_000, sid: 1)
        )
        d.kind = .retime(detail: rd)

        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertEqual(model.kind, .asr)
        XCTAssertEqual(model.kindLabel, "Retime")
        XCTAssertTrue(model.isRetime)
        XCTAssertFalse(model.retimeLocked)
        XCTAssertFalse(model.rewordable)
        XCTAssertEqual(model.retimeFlaggedHeading, "Flagged cues")
        XCTAssertEqual(
            model.retimeSummary,
            [
                "Paired tracks: English Plain",
                "92% word match · VAD · 12 cues",
                "Moves: median 140 ms · p90 620 ms · max 1850 ms",
                "Cues: 7 VAD-confirmed, 2 word-only, 1 gap-filled, 1 shifted, 1 sound · 1 skipped",
            ]
        )
        XCTAssertEqual(model.retimeCues.count, 2)

        let first = model.retimeCues[0]
        XCTAssertEqual(first.id, 1)
        XCTAssertEqual(first.cueIndex, 1)
        XCTAssertEqual(first.cueNumber, 2)
        XCTAssertEqual(first.time, "0:00:04.000 → 0:00:05.250 (+1250 ms)")
        XCTAssertEqual(first.reason, "large move (+1250 ms)")
        XCTAssertEqual(first.text, "Wait for me!")
        XCTAssertTrue(first.skipped)
        XCTAssertNil(first.skipConflict)
        XCTAssertNil(first.skipTooltip)
        XCTAssertTrue(first.canToggleSkip)

        let second = model.retimeCues[1]
        XCTAssertEqual(second.cueIndex, 4)
        XCTAssertEqual(second.cueNumber, 5)
        XCTAssertEqual(second.time, "0:00:12.000 → 0:00:11.300 (-700 ms)")
        XCTAssertFalse(second.skipped)
        XCTAssertEqual(second.skipConflict, "cue #5 start (12000 ms) crosses cue #4 start (12100 ms)")
        XCTAssertEqual(second.skipTooltip, "cue #5 start (12000 ms) crosses cue #4 start (12100 ms)")
        XCTAssertFalse(second.canToggleSkip)

        XCTAssertEqual(
            model.technicalLines,
            [
                "File: /m/S1/E03.mkv",
                "Track 2, sid 1: English Full (en)",
                "Audio track 1: English Dub (eng)",
                "Paired tracks: English Plain",
            ]
        )

        // Mutating apply locks toggle with explanatory tooltip on cues without a conflict.
        model.setApplyingMutating(true)
        model.setApplyingMutating(true)
        XCTAssertTrue(model.isApplyingMutating)
        XCTAssertEqual(model.retimeCues[0].skipTooltip, "Fixes are still being applied")
        XCTAssertFalse(model.retimeCues[0].canToggleSkip)
        XCTAssertEqual(model.retimeCues[1].skipTooltip, "Fixes are still being applied")
        model.setApplyingMutating(false)
        XCTAssertNil(model.retimeCues[0].skipTooltip)

        // Setting mutating apply while not showing a retime detail is a safe no-op for cues.
        let nonRetimeModel = DetailViewModel()
        nonRetimeModel.apply(detail: DetailNow(detail: Self.lineDetail()), logs: nil)
        nonRetimeModel.setApplyingMutating(true)
        XCTAssertTrue(nonRetimeModel.isApplyingMutating)
        XCTAssertEqual(nonRetimeModel.retimeCues, [])

        // Locked retime overrides conflict/applying tooltips and updates heading + summary.
        rd.locked = true
        d.kind = .retime(detail: rd)
        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertTrue(model.retimeLocked)
        XCTAssertEqual(model.retimeFlaggedHeading, "Flagged cues (locked — already applied)")
        XCTAssertEqual(
            model.retimeCues[0].skipTooltip,
            "Already applied; restore .orig or recheck to change skips"
        )
        XCTAssertEqual(
            model.retimeCues[1].skipTooltip,
            "Already applied; restore .orig or recheck to change skips"
        )
        XCTAssertFalse(model.retimeCues[0].canToggleSkip)

        // No flagged cues fallback shows opens cue + untouchedBlocks + no VAD.
        rd.hasVad = false
        rd.skippedCount = 0
        rd.untouchedBlocks = 14
        rd.pairedTracks = []
        rd.flagged = []
        rd.audioName = ""
        rd.audioLanguage = ""
        d.kind = .retime(detail: rd)
        model.apply(detail: DetailNow(detail: d), logs: nil)
        XCTAssertEqual(
            model.retimeSummary,
            [
                "92% word match · no VAD · 12 cues",
                "Moves: median 140 ms · p90 620 ms · max 1850 ms",
                "Cues: 7 VAD-confirmed, 2 word-only, 1 gap-filled, 1 shifted, 1 sound · 14 non-dialogue untouched",
                "Already applied; restore .orig or recheck to change skips",
                "Show in Video opens it at 0:00:04.000, on cue #2",
            ]
        )
        XCTAssertEqual(
            model.technicalLines,
            [
                "File: /m/S1/E03.mkv",
                "Track 2, sid 1: English Full (en)",
                "Audio track 1",
            ]
        )
    }

    @MainActor
    func testEpisodeLogAloneMode() {
        let model = DetailViewModel()

        // 1. No finding selected, episode logs present: episode log alone mode.
        let logs = FileLogs(
            log: ["Checked with claude", "0 findings"],
            applyLog: ["Previewed: 0 fixes"]
        )
        model.apply(detail: DetailNow(detail: nil), logs: LogsNow(logs: logs))
        XCTAssertFalse(model.shown)
        XCTAssertTrue(model.isShowingEpisodeAlone)
        XCTAssertEqual(model.episodeLog, ["Checked with claude", "0 findings", "", "Previewed: 0 fixes"])

        // 2. Finding selected alongside its own logs, then switching to a quiet episode alone and back.
        model.apply(
            detail: DetailNow(detail: Self.lineDetail()),
            logs: LogsNow(logs: FileLogs(log: ["E03 log"], applyLog: []))
        )
        XCTAssertTrue(model.shown)
        XCTAssertFalse(model.isShowingEpisodeAlone)
        XCTAssertEqual(model.episodeLog, ["E03 log"])

        model.showEpisodeAlone(label: "E01", logs: logs)
        XCTAssertTrue(model.isShowingEpisodeAlone)
        XCTAssertEqual(model.episodeLogLabel, "E01")
        XCTAssertEqual(model.episodeLogHeading, "What the check said of E01")
        XCTAssertEqual(model.episodeLog, ["Checked with claude", "0 findings", "", "Previewed: 0 fixes"])

        model.clearEpisodeAlone()
        model.clearEpisodeAlone()
        XCTAssertFalse(model.isShowingEpisodeAlone)
        XCTAssertEqual(model.episodeLogLabel, "")
        XCTAssertEqual(model.episodeLogHeading, "")
        XCTAssertEqual(model.episodeLog, ["E03 log"])
    }

    private static func lineDetail() -> Detail {
        Detail(
            file: "/m/S1/E03.mkv",
            label: "E03",
            group: nil,
            atMs: 754_450,
            track: Track(id: 3, sid: 2, name: "Full", language: "en"),
            more: 2,
            note: nil,
            checking: nil,
            truncated: nil,
            state: .accepted,
            edited: false,
            mark: nil,
            original: "𝄞 Your going <there> & back",
            wording: "𝄞 You're going <there> & back",
            originalChanged: Span(start: 3, end: 7),
            wordingChanged: Span(start: 3, end: 9),
            reason: "your for you're",
            kind: .line(before: ["First before", "Second before"], after: ["After"])
        )
    }
}
