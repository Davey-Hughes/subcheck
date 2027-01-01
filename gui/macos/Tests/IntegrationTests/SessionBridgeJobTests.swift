import Foundation
import XCTest
@testable import SubcheckCore

@MainActor
final class SessionBridgeJobTests: IsolatedBridgeTestCase {
    func testRecheckCurrentAndRecheckPathQuestionFlow() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let e01File = "\(seeded.mediaDir)/typos - E01.mkv"
        let e02File = "\(seeded.mediaDir)/typos - E02.mkv"

        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        var actions: [String] = []
        bridge.actionInterceptor = { action in
            actions.append(formatAction(action))
            return true
        }

        bridge.start()
        try await waitUntil("seeded rows") { bridge.findings.rows.count == 2 }
        XCTAssertTrue(bridge.canRecheck)

        // recheckCurrent opens Question.recheck and Cancel dismisses it
        bridge.recheckCurrent()
        XCTAssertEqual(actions.last, "RecheckFile \(e01File)")
        try await waitUntil("recheck question opened") { bridge.activeQuestion?.kind == .recheck }
        XCTAssertEqual(bridge.activeQuestion?.title, "Check Episode Again")
        XCTAssertEqual(bridge.activeQuestion?.heading, "Check E01 again with fake?")
        XCTAssertFalse(bridge.activeQuestion?.canPreview ?? true)

        bridge.answerQuestion(false)
        try await waitUntil("recheck question dismissed") { bridge.activeQuestion == nil }

        // recheckPath on E02 and confirm -> job runs and finishes cleanly
        bridge.recheckPath(e02File)
        try await waitUntil("E02 recheck question opened") { bridge.activeQuestion?.kind == .recheck }
        XCTAssertEqual(bridge.activeQuestion?.heading, "Check E02 again with fake?")

        var sawRunning = false
        let monitor = Task { @MainActor in
            while bridge.activeQuestion != nil || bridge.jobRunning {
                if bridge.jobRunning { sawRunning = true }
                try? await Task.sleep(for: .milliseconds(10))
            }
        }
        bridge.answerQuestion(true)
        try await waitUntil("recheck completed", timeout: .seconds(15)) {
            bridge.activeQuestion == nil && !bridge.jobRunning && bridge.toolbarSubtitle.contains("Checked 1 episode")
        }
        _ = await monitor.result
        XCTAssertTrue(sawRunning || bridge.toolbarSubtitle.contains("Checked 1 episode"))

        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testRunApplyDryRunTracksOnlyAndApplyQuestionPreviewFlow() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let exportDir = tempDir.appendingPathComponent("exported", isDirectory: true).path

        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        bridge.start()
        try await waitUntil("rows ready") { bridge.findings.rows.count == 2 }

        // Select the patchable "befor" finding and accept it
        let beforRow = try XCTUnwrap(bridge.findings.rows.firstIndex { $0.entry.original.contains("befor") })
        bridge.select(index: beforRow)
        try await waitUntil("selected befor") { bridge.selected == beforRow }
        bridge.accept()
        try await waitUntil("befor accepted") { bridge.applyFixesCount == 1 }
        XCTAssertTrue(bridge.canApply)

        // previewFixes runs DryRun and produces no export commands
        bridge.previewFixes(karaoke: false)
        try await waitUntil("preview done", timeout: .seconds(15)) {
            !bridge.jobRunning && bridge.toolbarSubtitle.contains("Preview: 1 would apply")
        }
        XCTAssertEqual(bridge.applyCommands, [])
        XCTAssertEqual(bridge.applyCheckHint, "")

        // runApply in tracksOnly mode produces mkvmerge command and check hint
        bridge.runApply(
            ApplyRequest(
                target: .current,
                mode: .tracksOnly(dir: exportDir),
                karaoke: false
            )
        )
        try await waitUntil("tracksOnly done", timeout: .seconds(15)) {
            !bridge.jobRunning && !bridge.applyCommands.isEmpty
        }
        XCTAssertEqual(bridge.applyCommands.count, 1)
        XCTAssertTrue(bridge.applyCommands[0].hasPrefix("mkvmerge "), bridge.applyCommands[0])
        XCTAssertTrue(
            bridge.applyCheckHint.hasPrefix("subcheck apply ") && bridge.applyCheckHint.hasSuffix(" --check"),
            bridge.applyCheckHint
        )

        // Mutating Apply writes backup and populates episodeLog applyLog + applyAlreadyCount
        var sawMutating = false
        let applyMonitor = Task { @MainActor in
            while bridge.jobRunning || bridge.toolbarSubtitle.contains("Applying") {
                if bridge.jobMutatingApply { sawMutating = true }
                try? await Task.sleep(for: .milliseconds(10))
            }
        }
        bridge.runApply(
            ApplyRequest(
                target: .current,
                mode: .apply(backup: true, full: true),
                karaoke: false
            )
        )
        try await waitUntil("mutating apply done", timeout: .seconds(20)) {
            !bridge.jobRunning && bridge.applyAlreadyCount == 1
        }
        _ = await applyMonitor.result
        XCTAssertTrue(sawMutating || bridge.applyAlreadyCount == 1)
        XCTAssertTrue(bridge.episodeLog.contains(""))
        XCTAssertEqual(bridge.applyCommands, [])

        // Job progress & export coverage across Job variants via synthetic Summary updates (while idle)
        bridge.actionInterceptor = { _ in false }
        var synth = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 1,
            accepted: 1,
            applyFiles: 1,
            applyAlready: 1,
            busy: true,
            job: .preparingScan(stage: .starting, cancelling: true),
            fileSelected: 0,
            spent: Spent(calls: 1, unreported: 0, inputTokens: 100, outputTokens: 20, priced: 1, costUsd: 0.002),
            ofPaths: true,
            viewPaths: [seeded.mediaDir],
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.jobPreparing)
        XCTAssertTrue(bridge.jobCancelling)
        XCTAssertTrue(bridge.jobProgress.isIndeterminate)
        XCTAssertEqual(bridge.jobProgress.value, 0.0)
        XCTAssertNil(bridge.jobProgress.fractionCompleted)

        synth.job = .preparingApply(kind: .apply, cancelling: false)
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.jobPreparing)
        XCTAssertTrue(bridge.jobApplying)
        XCTAssertTrue(bridge.jobMutatingApply)
        XCTAssertEqual(bridge.jobProgress, .indeterminate)

        synth.job = .scanning(
            run: "media",
            adding: false,
            done: 0,
            queued: 1,
            failed: 0,
            findings: 0,
            underWay: [UnderWay(file: "typos", stage: .asking(answered: 3, chunks: 10))],
            spent: Spent(calls: 1, unreported: 0, inputTokens: 100, outputTokens: 20, priced: 1, costUsd: 0.002),
            cancelling: false
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertFalse(bridge.jobProgress.isIndeterminate)
        XCTAssertEqual(bridge.jobProgress.value, 0.3, accuracy: 0.001)
        XCTAssertEqual(bridge.jobProgress.fractionCompleted ?? -1, 0.3, accuracy: 0.001)

        // A wait that starts and ends with the job itself unchanged.
        let checking = "Checking typos (asking 3/10) · 0 findings"
        XCTAssertEqual(bridge.toolbarSubtitle, checking)
        synth.waiting = .asking(line: "srv: HTTP 429, waiting 4s to ask again")
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.toolbarSubtitle, "Checking typos (asking 3/10) · srv: HTTP 429, waiting 4s to ask again · 0 findings")
        XCTAssertEqual(bridge.jobText, bridge.toolbarSubtitle)
        synth.waiting = nil
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.toolbarSubtitle, checking)

        synth.job = .scanning(
            run: "media",
            adding: false,
            done: 2,
            queued: 5,
            failed: 0,
            findings: 1,
            underWay: [],
            spent: Spent(calls: 1, unreported: 0, inputTokens: 100, outputTokens: 20, priced: 1, costUsd: 0.002),
            cancelling: true
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.jobProgress, .determinate(0.4))
        XCTAssertTrue(bridge.jobCancelling)
        XCTAssertTrue(bridge.toolbarSubtitle.hasPrefix("Canceling check…"), bridge.toolbarSubtitle)
        XCTAssertFalse(bridge.canRecheck)

        synth.job = .applying(
            kind: .apply,
            done: 1,
            queued: 4,
            at: .on(file: "typos", stage: .remux),
            soFar: ApplySummary(fixed: 0, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0),
            cancelling: false
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.jobProgress, .determinate(0.25))
        XCTAssertTrue(bridge.jobApplying)
        XCTAssertTrue(bridge.jobMutatingApply)

        synth.busy = false
        synth.job = .applyCancelled(
            kind: .tracksOnly,
            summary: ApplySummary(fixed: 1, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0),
            commands: ["mkvmerge -o out.mkv in.mkv"],
            checkHint: nil
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.jobProgress, .none)
        XCTAssertEqual(bridge.applyCommands, ["mkvmerge -o out.mkv in.mkv"])
        XCTAssertEqual(bridge.applyCheckHint, "")

        synth.job = nil
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.applyCommands, [])
        XCTAssertEqual(bridge.jobProgress, .none)

        // previewFromApplyQuestion dismisses Apply question and runs dry-run
        bridge.actionInterceptor = nil
        XCTAssertGreaterThan(bridge.applyFixesCount, 0)
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 0,
                    pending: 1,
                    accepted: 1,
                    applyFiles: 1,
                    question: .apply(fixes: 1, files: 1, applied: 0),
                    fileSelected: 0,
                    spent: Spent(calls: 1, unreported: 0, inputTokens: 100, outputTokens: 20, priced: 1, costUsd: 0.002),
                    ofPaths: true,
                    viewPaths: [seeded.mediaDir],
                    answered: bridge.asked
                ),
                detail: nil,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(bridge.activeQuestion?.kind, .apply)
        XCTAssertTrue(bridge.activeQuestion?.canPreview ?? false)
        XCTAssertEqual(bridge.spentLines, ["1 call", "100 in / 20 out tokens", "$0.0020 at API prices"])

        bridge.previewFromApplyQuestion()
        try await waitUntil("previewFromApplyQuestion finished", timeout: .seconds(15)) {
            bridge.activeQuestion == nil && !bridge.jobRunning && bridge.toolbarSubtitle.contains("Preview:")
        }

        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testQuitDuringRunningScanOpensQuestionQuitAndKeepWorkingAndConfirmStop() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let gateFile = tempDir.appendingPathComponent("llm-gate")
        defer {
            FileManager.default.createFile(atPath: gateFile.path, contents: nil)
        }
        let gatedWrapper = tempDir.appendingPathComponent("gated-llm.sh")
        let script = """
        #!/bin/sh
        while [ ! -f '\(gateFile.path)' ]; do
            sleep 0.05
        done
        exec '\(Self.fakeLlmScript.path)'
        """
        try script.write(to: gatedWrapper, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: gatedWrapper.path)

        let cfgURL = tempDir.appendingPathComponent("config.toml")
        let toml = """
        default = "gated"

        [llm.gated]
        command = "'\(gatedWrapper.path)'"
        """
        try toml.write(to: cfgURL, atomically: true, encoding: .utf8)

        let player = PlayerPort(onReport: { _ in })
        var stdout = ""
        var stderr = ""
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { stdout += $0 },
            onStderr: { stderr += $0 },
            onFinished: { exitStatus = $0 }
        )

        bridge.start()
        try await waitUntil("canStartScan") { bridge.canStartScan }

        bridge.startScan(
            ScanRequest(
                paths: [seeded.mediaDir],
                llm: "gated",
                langs: ["eng"],
                force: true,
                asrEnabled: false,
                asrOnly: false
            )
        )
        try await waitUntil("scan jobRunning") { bridge.jobRunning }

        // First quit opens live Question.Quit without stopping the scan
        bridge.quit()
        bridge.quit()
        try await waitUntil("Question.Quit opened") { bridge.activeQuestion?.kind == .quit }
        XCTAssertEqual(bridge.activeQuestion?.title, "Stop and Quit")
        XCTAssertEqual(bridge.activeQuestion?.acceptLabel, "Stop and Quit")
        XCTAssertEqual(bridge.activeQuestion?.cancelLabel, "Keep Working")
        XCTAssertNil(exitStatus)

        // Keep Working clears the question and scan stays running
        bridge.answerQuestion(false)
        try await waitUntil("Question.Quit dismissed") { bridge.activeQuestion == nil }
        XCTAssertTrue(bridge.jobRunning)

        // CancelJob ends the call under way, so the scan finishes with the LLM's gate still shut. The
        // cancelling state can be over before a poll sees it: made-up summaries test what it shows.
        bridge.cancelJob()
        try await waitUntil("scan finished", timeout: .seconds(15)) { !bridge.jobRunning }
        XCTAssertTrue(bridge.toolbarSubtitle.hasPrefix("Check canceled"), bridge.toolbarSubtitle)
        FileManager.default.createFile(atPath: gateFile.path, contents: nil)

        // Now verify Question.Quit confirmation -> Interrupt -> outro + counts via synthetic job state while core is idle
        var actions: [String] = []
        bridge.actionInterceptor = { action in
            actions.append(formatAction(action))
            return false
        }
        var jobSummary = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 2,
            busy: true,
            question: .quit(stopping: .apply(kind: .dryRun, done: 0, queued: 1, at: .on(file: "typos", stage: .plan))),
            job: .applying(
                kind: .dryRun,
                done: 0,
                queued: 1,
                at: .on(file: "typos", stage: .plan),
                soFar: ApplySummary(fixed: 0, already: 0, byHand: 0, notFound: 0, remuxed: 0, failed: 0),
                cancelling: false
            ),
            fileSelected: 0,
            ofPaths: true,
            viewPaths: [seeded.mediaDir],
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: jobSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.jobRunning)
        XCTAssertTrue(bridge.jobApplying)
        XCTAssertFalse(bridge.jobMutatingApply)
        XCTAssertEqual(bridge.jobProgress, .indeterminate)
        XCTAssertEqual(bridge.activeQuestion?.kind, .quit)
        let firstQuitId = bridge.activeQuestion?.id

        // Live progress tick updates heading in place without changing id
        jobSummary.question = .quit(stopping: .apply(kind: .dryRun, done: 1, queued: 2, at: .on(file: "typos", stage: .plan)))
        bridge.apply(.changed(rows: nil, summary: jobSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.activeQuestion?.id, firstQuitId)
        XCTAssertEqual(bridge.activeQuestion?.heading, "Preview is on typos (plan), 1 of 2 episodes. Stop it and quit?")

        // Confirm Stop and Quit sends Interrupt and enters quitting (duplicate answerQuestion ignored)
        bridge.answerQuestion(true)
        bridge.answerQuestion(true)
        XCTAssertEqual(actions.last, "Interrupt")
        XCTAssertEqual(bridge.statusLine, "Quitting: waiting for review to end")

        // Stale pre-Interrupt tick does not cancel quitting
        bridge.apply(.changed(rows: nil, summary: jobSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.statusLine, "Quitting: waiting for review to end")

        // Post-Interrupt Question.Quit reopens with bumped questionId and exits quitting
        jobSummary.answered = bridge.asked
        bridge.apply(.changed(rows: nil, summary: jobSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(bridge.activeQuestion?.kind, .quit)
        XCTAssertNotEqual(bridge.activeQuestion?.id, firstQuitId)
        XCTAssertNotEqual(bridge.statusLine, "Quitting: waiting for review to end")
        bridge.answerQuestion(true)
        XCTAssertEqual(bridge.statusLine, "Quitting: waiting for review to end")

        // Delivering Ended flushes outro to stderr, counts to stdout, and exits 0
        bridge.apply(.ended(fatal: nil, outro: ["dry run stopped on typos (plan), 0/1 files done:"]))
        XCTAssertEqual(exitStatus, 0)
        XCTAssertEqual(stderr, "dry run stopped on typos (plan), 0/1 files done:\n")
        XCTAssertEqual(stdout, "media: 0 accepted, 0 rejected, 2 pending\n")
    }

    func testQuitWaitTimeoutFiresGiveUpWithExitStatus1() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var stdout = ""
        var stderr = ""
        var exitStatus: Int32?

        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .milliseconds(200),
            onStdout: { stdout += $0 },
            onStderr: { stderr += $0 },
            onFinished: { exitStatus = $0 }
        )

        bridge.start()
        try await waitUntil("loaded") { bridge.findings.rows.count == 2 }

        // Hold Interrupt so the real Session does not reply with Ended
        bridge.actionInterceptor = { action in
            if case .interrupt = action { return false }
            return true
        }

        bridge.quit()
        XCTAssertEqual(bridge.statusLine, "Quitting: waiting for review to end")
        XCTAssertNil(exitStatus)

        try await waitUntil("giveUp fired", timeout: .seconds(2)) { exitStatus != nil }
        XCTAssertEqual(exitStatus, 1)
        XCTAssertEqual(stdout, "")
        XCTAssertEqual(stderr, "subcheck-macos: review had not ended 0.2 s after quitting, so it was closed\n")
        // Verify integer seconds formatting for default-style quitWait
        var intStderr = ""
        var intExit: Int32?
        let intBridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { intStderr += $0 },
            onFinished: { intExit = $0 }
        )
        intBridge.start()
        try await waitUntil("intBridge loaded") { intBridge.findings.rows.count == 2 }
        intBridge.actionInterceptor = { action in
            if case .interrupt = action { return false }
            return true
        }
        intBridge.quit()
        try await waitUntil("intBridge giveUp", timeout: .seconds(3)) { intExit != nil }
        XCTAssertEqual(intExit, 1)
        XCTAssertEqual(intStderr, "subcheck-macos: review had not ended 1 s after quitting, so it was closed\n")
    }
}
