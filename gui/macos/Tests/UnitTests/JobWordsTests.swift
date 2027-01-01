import XCTest
import SubcheckCore

final class JobWordsTests: XCTestCase {
    private let emptySpent = Spent(calls: 0, unreported: 0, inputTokens: 0, outputTokens: 0, priced: 0, costUsd: 0.0)
    private let emptyApply = ApplySummary(fixed: 0, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0)

    func testApplyQuestionCopy() {
        let one = JobWords.questionCopy(.apply(fixes: 1, files: 1, applied: 0))
        XCTAssertEqual(one.kind, .apply)
        XCTAssertEqual(one.title, "Apply Fixes")
        XCTAssertEqual(one.heading, "Apply 1 fix to 1 episode?")
        XCTAssertEqual(
            one.body,
            "Originals are kept beside the modified files (.orig).\nYou can keep reviewing while this runs."
        )
        XCTAssertEqual(one.acceptLabel, "Apply Fixes")
        XCTAssertEqual(one.cancelLabel, "Cancel")
        XCTAssertTrue(one.canPreview)

        let singularApplied = JobWords.questionCopy(.apply(fixes: 3, files: 2, applied: 1))
        XCTAssertEqual(singularApplied.heading, "Apply 3 fixes to 2 episodes?")
        XCTAssertEqual(
            singularApplied.body,
            "Originals are kept beside the modified files (.orig).\n1 of these is already in its file.\nYou can keep reviewing while this runs."
        )

        let pluralApplied = JobWords.questionCopy(.apply(fixes: 4, files: 2, applied: 2))
        XCTAssertEqual(pluralApplied.heading, "Apply 4 fixes to 2 episodes?")
        XCTAssertEqual(
            pluralApplied.body,
            "Originals are kept beside the modified files (.orig).\n2 of these are already in their files.\nYou can keep reviewing while this runs."
        )
    }

    func testRecheckQuestionCopy() {
        let llm = JobWords.questionCopy(.recheck(label: "E03", backend: "claude"))
        XCTAssertEqual(llm.kind, .recheck)
        XCTAssertEqual(llm.title, "Check Episode Again")
        XCTAssertEqual(llm.heading, "Check E03 again with claude?")
        XCTAssertEqual(llm.body, "This calls the language model, which can cost money. You can keep reviewing while it runs.")
        XCTAssertEqual(llm.acceptLabel, "Check Again")
        XCTAssertEqual(llm.cancelLabel, "Cancel")
        XCTAssertFalse(llm.canPreview)

        let asr = JobWords.questionCopy(.recheck(label: "E03", backend: "asr"))
        XCTAssertEqual(asr.heading, "Check E03 again with asr?")
        XCTAssertEqual(asr.body, "This runs ASR retiming again. You can keep reviewing while it runs.")
        XCTAssertFalse(asr.canPreview)

        let literalPct = JobWords.questionCopy(.recheck(label: "E%2", backend: "llm%1"))
        XCTAssertEqual(literalPct.heading, "Check E%2 again with llm%1?")
    }

    func testQuitQuestionCopy() {
        let plain = JobWords.questionCopy(.quit(stopping: .scan(done: 1, queued: 3, again: 0)))
        XCTAssertEqual(plain.kind, .quit)
        XCTAssertEqual(plain.title, "Stop and Quit")
        XCTAssertEqual(plain.heading, "A check is on 1 of 3 episodes. Stop it and quit?")
        XCTAssertEqual(plain.body, "Any work already saved is kept; unfinished episodes are left as they were.")
        XCTAssertEqual(plain.acceptLabel, "Stop and Quit")
        XCTAssertEqual(plain.cancelLabel, "Keep Working")
        XCTAssertFalse(plain.canPreview)

        let single = JobWords.questionCopy(.quit(stopping: .scan(done: 0, queued: 1, again: 0)))
        XCTAssertEqual(single.heading, "A check is on 0 of 1 episode. Stop it and quit?")

        let queued = JobWords.questionCopy(.quit(stopping: .scan(done: 1, queued: 3, again: 2)))
        XCTAssertEqual(queued.heading, "A check is on 1 of 3 episodes; 2 more queued to check again. Stop it and quit?")

        let starting = JobWords.questionCopy(.quit(stopping: .scan(done: 0, queued: 0, again: 0)))
        XCTAssertEqual(starting.heading, "A check is starting. Stop it and quit?")

        let stages: [(ApplyStage, String)] = [
            (.plan, "plan"),
            (.remux, "remux"),
            (.check, "check"),
            (.swap, "swap"),
        ]
        let kinds: [(ApplyKind, String, String)] = [
            (.apply, "Apply", "The episode under way is left as it was; finished episodes stay applied."),
            (.dryRun, "Preview", "Nothing has been written to any file."),
            (.tracksOnly, "Export", "Already exported tracks stay on disk; original files are untouched."),
            (.check, "Check", "Nothing has been written to any file."),
        ]

        for (kind, noun, body) in kinds {
            for (stage, stageWord) in stages {
                let q = JobWords.questionCopy(.quit(stopping: .apply(kind: kind, done: 1, queued: 4, at: .on(file: "E03", stage: stage))))
                XCTAssertEqual(q.kind, .quit)
                XCTAssertEqual(q.title, "Stop and Quit")
                XCTAssertEqual(q.heading, "\(noun) is on E03 (\(stageWord)), 1 of 4 episodes. Stop it and quit?")
                XCTAssertEqual(q.body, body)
                XCTAssertEqual(q.acceptLabel, "Stop and Quit")
                XCTAssertEqual(q.cancelLabel, "Keep Working")
                XCTAssertFalse(q.canPreview)
            }
            let before = JobWords.questionCopy(.quit(stopping: .apply(kind: kind, done: 1, queued: 1, at: .before(file: "E04"))))
            XCTAssertEqual(before.heading, "\(noun) is before E04, 1 of 1 episode. Stop it and quit?")

            let finishing = JobWords.questionCopy(.quit(stopping: .apply(kind: kind, done: 4, queued: 4, at: .finishing)))
            XCTAssertEqual(finishing.heading, "\(noun) is finishing, 4 of 4 episodes. Stop it and quit?")

            let applyStarting = JobWords.questionCopy(.quit(stopping: .apply(kind: kind, done: 0, queued: 0, at: .starting)))
            XCTAssertEqual(applyStarting.heading, "\(noun) is starting. Stop it and quit?")
        }
    }

    func testAScansWaitComesAfterHowFarItIs() {
        let wait = Wait.asking(line: "srv: HTTP 429, waiting 2s to ask again")
        func scanning(_ done: UInt64, _ queued: UInt64, _ failed: UInt64, _ findings: UInt64, on: [UnderWay], cancelling: Bool = false) -> Job {
            .scanning(run: "r1", adding: false, done: done, queued: queued, failed: failed, findings: findings,
                      underWay: on, spent: emptySpent, cancelling: cancelling)
        }
        let reading = [UnderWay(file: "E03", stage: .reading)]
        let cases: [(Job, String)] = [
            (scanning(0, 0, 0, 0, on: []), "Checking… · srv: HTTP 429, waiting 2s to ask again · 0 findings"),
            (scanning(0, 1, 0, 1, on: reading), "Checking E03 (reading) · srv: HTTP 429, waiting 2s to ask again · 1 finding"),
            (scanning(2, 4, 1, 3, on: reading), "Checking 2/4 · srv: HTTP 429, waiting 2s to ask again · 3 findings · 1 failed"),
            (scanning(2, 4, 1, 3, on: reading, cancelling: true), "Canceling check… · 2/4"),
        ]
        for (job, expected) in cases {
            XCTAssertEqual(JobWords.jobSummary(job, waiting: wait), expected)
            XCTAssertEqual(JobWords.toolbarSummary(job: job, waiting: wait, counts: "2 to review"), expected)
        }
    }

    func testAllJobSummariesAndToolbarSummary() {
        func scanSummary(_ checked: UInt64, _ failed: UInt64, _ findings: UInt64) -> ScanSummary {
            ScanSummary(run: "r1", files: 3, checked: checked, failed: failed, cached: 0, findings: findings, timing: 0, spent: emptySpent, paths: [])
        }

        let cases: [(Job, String, Bool)] = [
            (.preparingScan(stage: .starting, cancelling: false), "Starting check…", true),
            (.preparingScan(stage: .scanningFolders, cancelling: false), "Scanning folders…", true),
            (.preparingScan(stage: .waiting(wait: .keyCommand(line: "local: waiting for its key command")), cancelling: false),
             "local: waiting for its key command", true),
            (.preparingScan(stage: .waiting(wait: .asking(line: "srv: asking http://h/v1 what it serves")), cancelling: false),
             "srv: asking http://h/v1 what it serves", true),
            (.preparingScan(stage: .waiting(wait: .loading(line: "loading qwen into Ollama at http://h")), cancelling: false),
             "loading qwen into Ollama at http://h", true),
            (.preparingScan(stage: .starting, cancelling: true), "Canceling check…", true),
            (.preparingApply(kind: .apply, cancelling: false), "Loading folder…", true),
            (.preparingApply(kind: .dryRun, cancelling: true), "Canceling…", true),
            (.scanning(run: "r1", adding: false, done: 0, queued: 0, failed: 0, findings: 0, underWay: [], spent: emptySpent, cancelling: false),
             "Checking…", true),
            (.scanning(run: "r1", adding: false, done: 0, queued: 1, failed: 0, findings: 0,
                       underWay: [UnderWay(file: "E02", stage: .reading)], spent: emptySpent, cancelling: false),
             "Checking E02 (reading) · 0 findings", true),
            (.scanning(run: "r1", adding: false, done: 0, queued: 1, failed: 0, findings: 1,
                       underWay: [UnderWay(file: "E01", stage: .queued)], spent: emptySpent, cancelling: false),
             "Checking E01 (queued) · 1 finding", true),
            (.scanning(run: "r1", adding: false, done: 1, queued: 3, failed: 0, findings: 2,
                       underWay: [UnderWay(file: "E02", stage: .asking(answered: 2, chunks: 4))], spent: emptySpent, cancelling: false),
             "Checking 1/3 · E02 (asking 2/4) · 2 findings", true),
            (.scanning(run: "r1", adding: true, done: 2, queued: 4, failed: 1, findings: 3,
                       underWay: [UnderWay(file: "E03", stage: .reading), UnderWay(file: "E04", stage: .queued)],
                       spent: emptySpent, cancelling: false),
             "Checking 2/4 · E03 (reading), E04 (queued) · 3 findings · 1 failed", true),
            (.scanning(run: "r1", adding: true, done: 0, queued: 1, failed: 0, findings: 0, underWay: [], spent: emptySpent, cancelling: true),
             "Canceling check…", true),
            (.scanning(run: "r1", adding: false, done: 1, queued: 3, failed: 0, findings: 2, underWay: [], spent: emptySpent, cancelling: true),
             "Canceling check… · 1/3", true),
            (.scanDone(adding: false, summary: scanSummary(0, 0, 0)), "Check finished · 0 episodes", false),
            (.scanDone(adding: false, summary: scanSummary(0, 2, 0)), "Check finished · 2 failed", false),
            (.scanDone(adding: false, summary: scanSummary(1, 0, 2)), "Checked 1 episode · 2 findings", false),
            (.scanDone(adding: true, summary: scanSummary(3, 1, 1)), "Checked 3 episodes · 1 finding · 1 failed", false),
            (.scanCancelled(adding: false, summary: scanSummary(0, 0, 0)), "Check canceled", false),
            (.scanCancelled(adding: false, summary: scanSummary(0, 2, 0)), "Check canceled · 2 failed", false),
            (.scanCancelled(adding: false, summary: scanSummary(2, 0, 3)), "Check canceled · Checked 2 episodes · 3 findings", false),
            (.scanCancelled(adding: true, summary: scanSummary(1, 1, 0)), "Check canceled · Checked 1 episode · 0 findings · 1 failed", false),
            (.scanFailed(run: "r1", adding: false, error: "no API key %1"), "Check failed: no API key %1", false),
            (.applying(kind: .apply, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: false), "Applying…", true),
            (.applying(kind: .dryRun, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: false), "Previewing…", true),
            (.applying(kind: .tracksOnly, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: false), "Exporting…", true),
            (.applying(kind: .check, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: false), "Checking…", true),
            (.applying(kind: .apply, done: 0, queued: 2, at: .starting, soFar: emptyApply, cancelling: false), "Applying 0/2 · starting", true),
            (.applying(kind: .apply, done: 1, queued: 2, at: .on(file: "E01", stage: .remux), soFar: emptyApply, cancelling: false),
             "Applying 1/2 · E01 (remux)", true),
            (.applying(kind: .tracksOnly, done: 1, queued: 2, at: .on(file: "E01", stage: .plan),
                       soFar: ApplySummary(fixed: 2, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0), cancelling: false),
             "Exporting 1/2 · E01 (plan) · 2 exported", true),
            (.applying(kind: .check, done: 1, queued: 2, at: .on(file: "E01", stage: .check),
                       soFar: ApplySummary(fixed: 3, already: 1, byHand: 0, notFound: 0, remuxed: 0, failed: 0), cancelling: false),
             "Checking 1/2 · E01 (check) · 3 verified · 1 already applied", true),
            (.applying(kind: .apply, done: 1, queued: 3, at: .on(file: "E02", stage: .swap),
                       soFar: ApplySummary(fixed: 2, already: 1, byHand: 0, notFound: 0, remuxed: 1, failed: 0), cancelling: false),
             "Applying 1/3 · E02 (swap) · 2 applied · 1 already applied", true),
            (.applying(kind: .dryRun, done: 1, queued: 3, at: .before(file: "E03"),
                       soFar: ApplySummary(fixed: 2, already: 0, byHand: 1, notFound: 0, remuxed: 0, failed: 0), cancelling: false),
             "Previewing 1/3 · before E03 · 2 would apply · 1 by hand", true),
            (.applying(kind: .apply, done: 2, queued: 2, at: .finishing,
                       soFar: ApplySummary(fixed: 1, already: 0, byHand: 0, notFound: 1, remuxed: 1, failed: 1), cancelling: false),
             "Applying 2/2 · finishing · 1 applied · 1 not found · 1 failed", true),
            (.applying(kind: .apply, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: true), "Canceling apply…", true),
            (.applying(kind: .dryRun, done: 1, queued: 2, at: .finishing, soFar: emptyApply, cancelling: true), "Canceling preview… · 1/2", true),
            (.applying(kind: .tracksOnly, done: 1, queued: 3, at: .before(file: "E02"), soFar: emptyApply, cancelling: true), "Canceling export… · 1/3", true),
            (.applying(kind: .check, done: 0, queued: 0, at: .starting, soFar: emptyApply, cancelling: true), "Canceling check…", true),
            (.applyDone(kind: .apply, summary: ApplySummary(fixed: 3, already: 0, byHand: 0, notFound: 0, remuxed: 2, failed: 0), commands: [], checkHint: nil),
             "Applied 3 fixes in 2 episodes", false),
            (.applyDone(kind: .apply, summary: ApplySummary(fixed: 0, already: 2, byHand: 0, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "No fixes written · 2 already applied", false),
            (.applyDone(kind: .dryRun, summary: ApplySummary(fixed: 2, already: 1, byHand: 3, notFound: 1, remuxed: 0, failed: 2), commands: [], checkHint: nil),
             "Preview: 2 would apply · 1 already applied · 3 by hand · 1 not found · 2 failed", false),
            (.applyDone(kind: .tracksOnly, summary: ApplySummary(fixed: 1, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "Exported 1 fix", false),
            (.applyDone(kind: .tracksOnly, summary: ApplySummary(fixed: 0, already: 2, byHand: 1, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "No tracks exported · 2 already applied · 1 by hand", false),
            (.applyDone(kind: .check, summary: ApplySummary(fixed: 3, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 1), commands: [], checkHint: nil),
             "Verified 3 fixes · 1 failed", false),
            (.applyDone(kind: .check, summary: ApplySummary(fixed: 0, already: 1, byHand: 0, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "No fixes verified · 1 already applied", false),
            (.applyCancelled(kind: .apply, summary: emptyApply, commands: [], checkHint: nil), "Apply canceled", false),
            (.applyCancelled(kind: .apply, summary: ApplySummary(fixed: 2, already: 0, byHand: 1, notFound: 0, remuxed: 1, failed: 0), commands: [], checkHint: nil),
             "Apply canceled · Applied 2 fixes in 1 episode · 1 by hand", false),
            (.applyCancelled(kind: .dryRun, summary: ApplySummary(fixed: 3, already: 1, byHand: 0, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "Preview canceled · 3 would apply · 1 already applied", false),
            (.applyCancelled(kind: .tracksOnly, summary: ApplySummary(fixed: 2, already: 0, byHand: 1, notFound: 0, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "Export canceled · Exported 2 fixes · 1 by hand", false),
            (.applyCancelled(kind: .check, summary: ApplySummary(fixed: 3, already: 0, byHand: 0, notFound: 1, remuxed: 0, failed: 0), commands: [], checkHint: nil),
             "Check canceled · Verified 3 fixes · 1 not found", false),
            (.applyFailed(kind: .apply, error: "mkvmerge failed %1"), "Apply failed: mkvmerge failed %1", false),
            (.applyFailed(kind: .dryRun, error: "disk full %2"), "Preview failed: disk full %2", false),
            (.applyFailed(kind: .tracksOnly, error: "bad dir %1"), "Export failed: bad dir %1", false),
            (.applyFailed(kind: .check, error: "missing remux %1"), "Check failed: missing remux %1", false),
        ]

        let counts = "2 to review · 1 accepted · 0 rejected"
        XCTAssertEqual(JobWords.toolbarSummary(job: nil, counts: ""), "")
        XCTAssertEqual(JobWords.toolbarSummary(job: nil, counts: counts), counts)

        for (job, expectedSummary, isRunning) in cases {
            XCTAssertEqual(JobWords.jobSummary(job), expectedSummary)
            XCTAssertEqual(JobWords.isJobRunning(job), isRunning)
            XCTAssertEqual(JobWords.toolbarSummary(job: job, counts: ""), expectedSummary)
            if isRunning {
                XCTAssertEqual(JobWords.toolbarSummary(job: job, counts: counts), expectedSummary)
            } else {
                XCTAssertEqual(JobWords.toolbarSummary(job: job, counts: counts), "\(expectedSummary) · \(counts)")
            }
        }
    }

    func testEntryMarksTextAndMarkKinds() {
        XCTAssertEqual(JobWords.entryMarksText([], shown: 1), "")
        let uniforms: [(MarkKind, String)] = [
            (.applied, "Applied"),
            (.wouldApply, "Would apply"),
            (.byHand, "By hand"),
            (.alreadyApplied, "Already applied"),
            (.wouldBeByHand, "Would be by hand"),
            (.notFound, "Not found"),
            (.wouldNotBeFound, "Would not be found"),
            (.failed, "Failed"),
            (.wouldFail, "Would fail"),
        ]
        for (kind, text) in uniforms {
            XCTAssertEqual(JobWords.markKindLabel(kind), text)
            XCTAssertEqual(JobWords.entryMarksText([MarkCount(kind: kind, findings: 1)], shown: 1), text)
            XCTAssertEqual(JobWords.entryMarksText([MarkCount(kind: kind, findings: 3)], shown: 3), text)
        }
        XCTAssertEqual(JobWords.entryMarksText([MarkCount(kind: .applied, findings: 2)], shown: 3), "Applied 2")
        XCTAssertEqual(
            JobWords.entryMarksText([MarkCount(kind: .applied, findings: 2), MarkCount(kind: .byHand, findings: 1)], shown: 3),
            "Applied 2 · By hand 1"
        )
    }

    func testSpentLinesFormatting() {
        XCTAssertEqual(JobWords.spentLines(emptySpent), [])
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 980, outputTokens: 42, priced: 1, costUsd: 0.0025)),
            ["1 call", "980 in / 42 out tokens", "$0.0025 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 4, unreported: 4, inputTokens: 0, outputTokens: 0, priced: 0, costUsd: 0.0)),
            ["4 calls (none reported usage)"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 5, unreported: 2, inputTokens: 999_500, outputTokens: 31_240, priced: 3, costUsd: 3.21)),
            ["5 calls (2 reported no usage)", "1.00M in / 31.2k out tokens", "at least $3.21 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 1_234_000_000, outputTokens: 1, priced: 1, costUsd: 0.0)),
            ["1 call", "1.23G in / 1 out tokens", "$0.00 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 1, outputTokens: 1, priced: 1, costUsd: 1e-9)),
            ["1 call", "1 in / 1 out tokens", "<$0.000001 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 1, outputTokens: 1, priced: 1, costUsd: 0.10)),
            ["1 call", "1 in / 1 out tokens", "$0.10 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 1, outputTokens: 1, priced: 1, costUsd: 0.013)),
            ["1 call", "1 in / 1 out tokens", "$0.013 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 99_950, outputTokens: 999_499, priced: 1, costUsd: 0.0999)),
            ["1 call", "100k in / 999k out tokens", "$0.10 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: UInt64.max, outputTokens: 1, priced: 1, costUsd: 0.00999)),
            ["1 call", "18446744074G in / 1 out tokens", "$0.010 at API prices"]
        )
        XCTAssertEqual(
            JobWords.spentLines(Spent(calls: 1, unreported: 0, inputTokens: 1, outputTokens: 1, priced: 1, costUsd: 0.000003)),
            ["1 call", "1 in / 1 out tokens", "$0.000003 at API prices"]
        )
    }
}
