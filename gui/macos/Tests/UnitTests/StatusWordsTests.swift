import XCTest
import SubcheckCore

final class StatusWordsTests: XCTestCase {
    func testAllStatusVariants() {
        let cases: [(Status, String)] = [
            (.decided(state: .accepted, findings: 3, replaced: 0, kept: nil), "Accepted 3 findings"),
            (.decided(state: .rejected, findings: 1, replaced: 0, kept: nil), "Rejected 1 finding"),
            (
                .decided(state: .accepted, findings: 1, replaced: 1, kept: nil),
                "Accepted 1 finding, replacing your wording on 1 (Undo puts it back)"
            ),
            (
                .decided(state: .accepted, findings: 2, replaced: 0, kept: Kept(findings: 1, state: .rejected)),
                "Accepted 2 findings, leaving 1 rejected"
            ),
            (
                .decided(state: .rejected, findings: 4, replaced: 2, kept: Kept(findings: 3, state: .pending)),
                "Rejected 4 findings, replacing your wording on 2 (Undo puts it back), leaving 3 to review"
            ),
            (.cleared(findings: 3), "3 findings back to undecided"),
            (.cleared(findings: 1), "1 finding back to undecided"),
            (.retimeSkip(cueIndex: 2, skipped: true), "Skipped cue #3"),
            (.retimeSkip(cueIndex: 2, skipped: false), "Included cue #3"),
            (.undone(findings: 1, labels: ["E04"]), "Undone: 1 finding in E04"),
            (.undone(findings: 2, labels: ["E05", "E04"]), "Undone: 2 findings in E05, E04"),
            (
                .inherited(label: "E04", findings: 1, state: .accepted),
                "E04: a new finding took its row's decision, accepted (Undo puts it back)"
            ),
            (
                .inherited(label: "E06", findings: 2, state: .rejected),
                "E06: 2 new findings took their rows' decisions (Undo puts them back)"
            ),
            (.replaced(label: "E02", gone: false), "E02 was checked again; your decision went to its new finding"),
            (.replaced(label: "E03", gone: true), "E03 was checked again; that finding is gone"),
            (.editEnded(label: "E07"), "E07 was checked again; its finding changed, so the edit ended"),
            (.refused(why: .selectionStays), "That finding changed; the selection stays"),
            (.queuedAgain(label: "E12"), "E12 will be checked again when the check under way ends"),
            (.checkingAgain(label: "E10"), "Checking E10 again…"),
            (.noSuchFile(label: "E13"), "E13 is not on disk, so it was not checked again"),
            (.openingView, "Opening the view…"),
            (.scanNothing(files: 0, cached: 0), "No MKV files found."),
            (.scanNothing(files: 1, cached: 1), "All 1 file is already checked."),
            (.scanNothing(files: 3, cached: 0), "All 3 files are already checked."),
            (.scanNothing(files: 5, cached: 5), "All 5 files are already checked."),
            (.scanCancelled, "Check cancelled."),
            (.applyCancelled, "Apply cancelled."),
            (.opening(label: "E14", atMs: 165_060, play: false), "Opening E14 at 0:02:45.060"),
            (.opening(label: "E14", atMs: 165_060, play: true), "Opening E14 at 0:02:45.060, will play"),
            (.opening(label: "E17", atMs: -1_500, play: false), "Opening E17 at 0:00:00.000"),
            (.notAnswering(label: "E18"), "E18: the share isn't answering, still waiting"),
            (.stoppedWaiting(label: "E19"), "Stopped waiting for E19"),
            (.opened(paused: true), "Showing it, paused"),
            (.opened(paused: false), "Playing"),
            (.played(state: PlayState(paused: true, atMs: 171_060)), "Paused at 0:02:51.060"),
            (.played(state: PlayState(paused: false, atMs: 3_723_004)), "Playing at 1:02:03.004"),
            (.closed, "Video closed"),
            (.following(on: true), "The video follows the selection"),
            (.following(on: false), "The video stays put; Show in Video or a double-click shows a row"),
            (.notOpen(asked: .playback), "No video is open; Show in Video opens one"),
            (.notOpen(asked: .open), "No video is open"),
            (.notOpen(asked: .close), "No video is open"),
            (.noFile, "The video has no file open; Show in Video opens one"),
            (.stillOpening, "The video is still opening the file"),
            (.couldNotOpen(label: "E15"), "The video could not open E15"),
            (.noAnswer, "The video did not answer"),
            (.hungUp, "The video stopped without answering"),
            (.noVideo, "The video pane could not show video"),
            (.failed(what: .save, error: "disk full"), "Not saved: disk full"),
            (.warned(first: "warning: /m/locked: skipped", more: 3), "warning: /m/locked: skipped (and 3 more)"),
            (.warned(first: "warning: /m/lost: skipped", more: 0), "warning: /m/lost: skipped"),
            (.lineBreak(message: "Kept line break"), "Kept line break"),
            // Literal %1/%2 preservation
            (.warned(first: "warning: /m/100%1: skipped", more: 2), "warning: /m/100%1: skipped (and 2 more)"),
            (.inherited(label: "E%2", findings: 3, state: .accepted), "E%2: 3 new findings took their rows' decisions (Undo puts them back)"),
            (.replaced(label: "E2%1", gone: false), "E2%1 was checked again; your decision went to its new finding"),
            (.opening(label: "E3%1", atMs: 61_025, play: false), "Opening E3%1 at 0:01:01.025"),
        ]

        let terminalKeyPattern = try! NSRegularExpression(
            pattern: "\\((u|o|Esc|y/n)\\b|\\bmpv\\b|\\b[a-zA-Z] (accepts|rejects|clears|undoes|opens|closes|quits|moves|plays|edits)\\b"
        )
        for sample in ["o opens it", "u undoes", "q quits", "(u undoes)"] {
            let range = NSRange(sample.startIndex..., in: sample)
            XCTAssertNotNil(terminalKeyPattern.firstMatch(in: sample, range: range))
        }

        for (status, expected) in cases {
            let actual = StatusWords.describe(status)
            XCTAssertEqual(actual, expected)
            let range = NSRange(actual.startIndex..., in: actual)
            XCTAssertNil(terminalKeyPattern.firstMatch(in: actual, range: range), "Unexpected terminal hint in: \(actual)")
        }
    }

    func testAllRefusalVariants() {
        let refusals: [(Refusal, String)] = [
            (.selectionStays, "That finding changed; the selection stays"),
            (.notInView(label: "E08"), "E08 is not in this view"),
            (.timingFix, "A timing fix is accepted or rejected, not reworded"),
            (.retimeApplied, "This retime is already applied; restore .orig or recheck to change skips"),
            (.retimeSkipConflict(reason: "cue #3 start (4200 ms) crosses cue #2 start (4500 ms)"),
             "Cannot change cue skip: cue #3 start (4200 ms) crosses cue #2 start (4500 ms)"),
            (.retimeSkipConflict(reason: "conflict %1"), "Cannot change cue skip: conflict %1"),
            (.emptyWording, "The wording cannot be empty"),
            (.editOutOfDate, "The edit is out of date; nothing was decided"),
            (.already(state: .accepted), "Already accepted"),
            (.already(state: .rejected), "Already rejected"),
            (.already(state: .pending), "Already to review"),
            (.nothingToClear, "Nothing to put back: none of it is decided"),
            (.nothingToUndo, "Nothing to undo"),
            (.lastFile, "This is the last episode"),
            (.firstFile, "This is the first episode"),
            (.fileMissing(path: "/m/s1/E09.mkv"), "The file is missing: /m/s1/E09.mkv"),
            (.nothingToOpen, "Nothing to show: no line of this track moves"),
            (.scanRunning, "A check is still running"),
            (.applyRunning, "Fixes are still being applied"),
            (.alreadyApplying, "Fixes are being applied already"),
            (.noAcceptedFixes, "No accepted fixes to apply"),
            (.beingChecked(label: "E10"), "E10 is being checked now"),
            (.noFindingsShown(label: "E11"), "No findings of E11 are shown"),
        ]

        for (refusal, expected) in refusals {
            XCTAssertEqual(StatusWords.describe(refusal), expected)
            XCTAssertEqual(StatusWords.describe(.refused(why: refusal)), expected)
        }
    }

    func testAllFailureVariants() {
        let failures: [(Failure, String, String, String)] = [
            (.save, "Not saved", "disk full", "Not saved: disk full"),
            (.switch, "Could not open that view", "nothing recorded under '/m/x'", "Could not open that view: nothing recorded under '/m/x'"),
            (.readBack(label: "E16"), "Could not read E16 back", "database is locked", "Could not read E16 back: database is locked"),
            (.recheck, "Could not check again", "run r: no LLM is called gpt", "Could not check again: run r: no LLM is called gpt"),
            (.scan, "Could not start check", "bad %1 llm", "Could not start check: bad %1 llm"),
            (.apply, "Could not apply", "bad %1 path", "Could not apply: bad %1 path"),
            (.mpv, "The video refused", "invalid parameter", "The video refused: invalid parameter"),
            (.player, "The video failed", "no such program", "The video failed: no such program"),
        ]

        for (failure, prefix, error, full) in failures {
            XCTAssertEqual(StatusWords.describe(failure), prefix)
            XCTAssertEqual(StatusWords.describe(.failed(what: failure, error: error)), full)
        }
    }
}
