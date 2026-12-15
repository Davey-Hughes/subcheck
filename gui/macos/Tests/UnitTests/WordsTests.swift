import XCTest
import SubcheckCore

final class WordsTests: XCTestCase {
    func testExactClockFormattingAndEdgeCases() {
        XCTAssertEqual(Words.exactClock(ms: 165_060), "0:02:45.060")
        XCTAssertEqual(Words.exactClock(ms: 754_450), "0:12:34.450")
        XCTAssertEqual(Words.exactClock(ms: 3_723_004), "1:02:03.004")
        XCTAssertEqual(Words.exactClock(ms: 0), "0:00:00.000")
        XCTAssertEqual(Words.exactClock(ms: -40), "0:00:00.000")
        XCTAssertEqual(Words.exactClock(ms: Int64.min), "0:00:00.000")
    }

    func testShortClockFormattingAndEdgeCases() {
        XCTAssertEqual(Words.shortClock(ms: 5_400), "0:05")
        XCTAssertEqual(Words.shortClock(ms: 754_999), "12:34")
        XCTAssertEqual(Words.shortClock(ms: 3_723_456), "1:02:03")
        XCTAssertEqual(Words.shortClock(ms: 0), "0:00")
        XCTAssertEqual(Words.shortClock(ms: -40), "0:00")
        XCTAssertEqual(Words.shortClock(ms: Int64.min), "0:00")
    }

    func testStateGlyphWordAndMixedLook() {
        XCTAssertEqual(Words.stateGlyph(.pending), "●")
        XCTAssertEqual(Words.stateGlyph(.accepted), "✓")
        XCTAssertEqual(Words.stateGlyph(.rejected), "✕")

        XCTAssertEqual(Words.stateWord(.pending), "To review")
        XCTAssertEqual(Words.stateWord(.accepted), "Accepted")
        XCTAssertEqual(Words.stateWord(.rejected), "Rejected")

        XCTAssertEqual(Words.stateLook(.pending, mixed: false).glyph, "●")
        XCTAssertEqual(Words.stateLook(.pending, mixed: false).word, "To review")
        XCTAssertEqual(Words.stateLook(.accepted, mixed: false).glyph, "✓")
        XCTAssertEqual(Words.stateLook(.accepted, mixed: false).word, "Accepted")
        XCTAssertEqual(Words.stateLook(.rejected, mixed: false).glyph, "✕")
        XCTAssertEqual(Words.stateLook(.rejected, mixed: false).word, "Rejected")

        XCTAssertEqual(Words.stateLook(nil, mixed: false).glyph, "◐")
        XCTAssertEqual(Words.stateLook(nil, mixed: false).word, "Mixed")
        XCTAssertEqual(Words.stateLook(.pending, mixed: true).glyph, "◐")
        XCTAssertEqual(Words.stateLook(.pending, mixed: true).word, "To review")
        XCTAssertEqual(Words.stateLook(.accepted, mixed: true).glyph, "◐")
        XCTAssertEqual(Words.stateLook(.accepted, mixed: true).word, "Accepted")
        XCTAssertEqual(Words.stateLook(.rejected, mixed: true).glyph, "◐")
        XCTAssertEqual(Words.stateLook(.rejected, mixed: true).word, "Rejected")
    }

    func testKindAndCheckLabels() {
        let retimeDetail = RetimeDetail(
            trackName: "English",
            pairedTracks: [],
            audioTrack: 1,
            audioName: "English",
            audioLanguage: "eng",
            totalCues: 10,
            wordMatchPct: 90,
            hasVad: true,
            medianMoveMs: 120,
            p90MoveMs: 240,
            maxMoveMs: 360,
            vadConfirmed: 8,
            wordOnly: 1,
            gapFilled: 1,
            shifted: 0,
            sound: 0,
            skippedCount: 0,
            untouchedBlocks: 0,
            locked: false,
            flagged: [],
            opens: nil
        )
        XCTAssertEqual(Words.kindLabel(.line(before: [], after: [])), "Typo")
        XCTAssertEqual(Words.kindLabel(.timing(stretches: [], unshifted: [], opens: nil)), "Timing")
        XCTAssertEqual(Words.kindLabel(.retime(detail: retimeDetail)), "Retime")

        XCTAssertEqual(Words.checkLabel(.llm), "Typo")
        XCTAssertEqual(Words.checkLabel(.timing), "Timing")
        XCTAssertEqual(Words.checkLabel(.asr), "Retime")
    }

    func testAllMarkLabels() {
        XCTAssertEqual(Words.markLabel(.byHand(why: "overlapping tags")), "Left for a fix by hand: overlapping tags")
        XCTAssertEqual(Words.markLabel(.notFound), "Not found in the file")
        XCTAssertEqual(Words.markLabel(.wouldApply), "The preview would apply it")
        XCTAssertEqual(Words.markLabel(.alreadyApplied), "The preview found it in the file already")
        XCTAssertEqual(
            Words.markLabel(.wouldBeByHand(why: "styled")),
            "The preview would leave it for a fix by hand: styled"
        )
        XCTAssertEqual(Words.markLabel(.wouldNotBeFound), "The preview would not find it in the file")
        XCTAssertEqual(Words.markLabel(.failed(why: "disk full")), "Applying it failed: disk full")
        XCTAssertEqual(Words.markLabel(.wouldFail(why: "bad cues")), "The preview failed: bad cues")
        XCTAssertEqual(Words.markLabel(.applied), "Applied: the fix is in the file")
    }

    func testAllFilterLabels() {
        XCTAssertEqual(Words.filterLabel(.all), "All")
        XCTAssertEqual(Words.filterLabel(.pending), "To Review")
        XCTAssertEqual(Words.filterLabel(.accepted), "Accepted")
        XCTAssertEqual(Words.filterLabel(.rejected), "Rejected")
    }

    func testCountsLineAndCountingHelpers() {
        XCTAssertEqual(
            Words.countsLine(title: "Show", accepted: 3, rejected: 1, pending: 2),
            "Show: 3 accepted, 1 rejected, 2 pending"
        )
        XCTAssertEqual(
            Words.countsLine(title: "clean", accepted: 0, rejected: 0, pending: 0),
            "clean: 0 accepted, 0 rejected, 0 pending"
        )
        XCTAssertEqual(
            Words.reviewCounts(pending: 4, accepted: 2, rejected: 1),
            "4 to review · 2 accepted · 1 rejected"
        )

        XCTAssertEqual(Words.counted(0, one: "finding", many: "findings"), "0 findings")
        XCTAssertEqual(Words.counted(1, one: "finding", many: "findings"), "1 finding")
        XCTAssertEqual(Words.counted(3, one: "finding", many: "findings"), "3 findings")

        XCTAssertEqual(Words.framesOff(0), "in sync")
        XCTAssertEqual(Words.framesOff(1), "1 frame late")
        XCTAssertEqual(Words.framesOff(2), "2 frames late")
        XCTAssertEqual(Words.framesOff(-1), "1 frame early")
        XCTAssertEqual(Words.framesOff(-3), "3 frames early")
        XCTAssertEqual(Words.fixWords(.shift(frames: 2)), "2 frames late")
        XCTAssertEqual(Words.fixWords(.partial), "partly off")
    }

    func testPlayerErrorMessages() {
        XCTAssertEqual(Words.playerError(.notOpen), "No video is open")
        XCTAssertEqual(Words.playerError(.noFile), "The video has no file open")
        XCTAssertEqual(Words.playerError(.stillOpening), "The video is still opening the file")
        XCTAssertEqual(Words.playerError(.couldNotOpen(file: "/a.mkv")), "The video could not open /a.mkv")
        XCTAssertEqual(Words.playerError(.noAnswer), "The video did not answer")
        XCTAssertEqual(Words.playerError(.hungUp), "The video stopped without answering")
        XCTAssertEqual(Words.playerError(.noVideo), "The video pane could not show video")
        XCTAssertEqual(Words.playerError(.mpv("invalid")), "The video refused: invalid")
        XCTAssertEqual(Words.playerError(.failed("boom")), "The video failed: boom")
    }

    func testKeyFormattingNativeShortcutsAndGroups() {
        XCTAssertEqual(KeyFormatting.nativeShortcut("Ctrl+F"), "⌘F")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Cmd+F"), "⌘F")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Shift+G"), "⇧G")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Ctrl+Shift+O"), "⇧⌘O")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Control+Option+Left"), "⌃⌥←")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Alt+Right"), "⌥→")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Return"), "↩")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Enter"), "⌤")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Escape"), "⎋")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Home"), "↖")
        XCTAssertEqual(KeyFormatting.nativeShortcut("End"), "↘")
        XCTAssertEqual(KeyFormatting.nativeShortcut("PgUp"), "⇞")
        XCTAssertEqual(KeyFormatting.nativeShortcut("PgDown"), "⇟")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Space"), "Space")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Ctrl+,"), "⌘,")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Up"), "↑")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Down"), "↓")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Backspace"), "⌫")
        XCTAssertEqual(KeyFormatting.nativeShortcut("F12"), "F12")
        XCTAssertEqual(KeyFormatting.nativeShortcut(""), "")
        XCTAssertEqual(KeyFormatting.nativeShortcut("Custom+F1"), "Custom+F1")

        XCTAssertEqual(KeyFormatting.format(modifiers: [.command, .shift], key: "a"), "⇧⌘A")
        XCTAssertEqual(KeyFormatting.format(modifiers: [.control, .option], key: "Return"), "⌃⌥↩")

        let groups = KeyFormatting.shortcutGroups
        XCTAssertEqual(groups.map(\.title), ["Navigation", "Decisions & Editing", "Video", "Reviews, View & Jobs"])
        let navShortcuts = groups[0].entries.map(\.shortcut)
        XCTAssertTrue(navShortcuts.contains("J / ↓"))
        XCTAssertTrue(navShortcuts.contains("↖ / G"))
        XCTAssertTrue(navShortcuts.contains("↘ / ⇧G"))
        XCTAssertTrue(navShortcuts.contains("⌘F"))
        let videoShortcuts = groups[2].entries.map(\.shortcut)
        XCTAssertTrue(videoShortcuts.contains("← / →"))
        XCTAssertTrue(videoShortcuts.contains("⇧O"))
    }
}
