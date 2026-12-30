import Foundation
import XCTest
@testable import SubcheckCore

@MainActor
final class SessionBridgeTests: IsolatedBridgeTestCase {
    func testStartDecisionsEditUndoAndQuitCounts() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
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

        var recordedActions: [String] = []
        bridge.actionInterceptor = { action in
            recordedActions.append(formatAction(action))
            return true
        }

        // Pre-start state and no-op guards before start
        XCTAssertFalse(bridge.hasReview)
        XCTAssertEqual(bridge.title, "subcheck")
        XCTAssertEqual(bridge.statusLine, "Opening…")
        XCTAssertEqual(bridge.counts, "")
        XCTAssertEqual(bridge.toolbarSubtitle, "")
        XCTAssertEqual(bridge.heading, "")
        XCTAssertEqual(bridge.emptyWords, "")
        XCTAssertEqual(bridge.editText, "")
        XCTAssertEqual(bridge.episodeName, "")
        XCTAssertEqual(bridge.episodeLog, [])
        XCTAssertFalse(bridge.opensPlaying)
        XCTAssertFalse(bridge.canStartScan)
        XCTAssertFalse(bridge.canOpenApply)
        XCTAssertFalse(bridge.canPlayPause)
        XCTAssertFalse(bridge.canAccept)
        XCTAssertFalse(bridge.canDecide)
        XCTAssertFalse(bridge.canEdit)
        XCTAssertFalse(bridge.canCopy)
        XCTAssertFalse(bridge.canExpand)
        XCTAssertFalse(bridge.expanded)
        XCTAssertEqual(bridge.applyFixesCount, 0)
        XCTAssertEqual(bridge.applyFilesCount, 0)
        XCTAssertEqual(bridge.applyAlreadyCount, 0)
        XCTAssertEqual(bridge.currentReviewPaths(), [])
        XCTAssertNil(bridge.currentEpisodePath())
        bridge.edit()
        bridge.recheckCurrent()
        bridge.cancelJob()
        bridge.playPause()
        bridge.dismissFatal()

        bridge.start()
        bridge.start() // second start is a no-op
        try await waitUntil("initial findings") { bridge.findings.rows.count == 2 }

        XCTAssertTrue(bridge.hasReview)
        XCTAssertEqual(bridge.title, "media")
        XCTAssertEqual(bridge.heading, "All Findings · 4")
        XCTAssertEqual(bridge.statusLine, "")
        XCTAssertEqual(bridge.emptyWords, "")
        XCTAssertEqual(bridge.switchLabel, "Show Newest Check")
        XCTAssertEqual(bridge.toolbarSubtitle, "4 to review · 0 accepted · 0 rejected")
        XCTAssertEqual(bridge.selected, 0)
        XCTAssertEqual(bridge.findings.selectedIndex, 0)
        XCTAssertTrue(bridge.canAccept)
        XCTAssertTrue(bridge.canDecide)
        XCTAssertTrue(bridge.canEdit)
        XCTAssertTrue(bridge.canExpand)
        XCTAssertFalse(bridge.expanded)
        XCTAssertTrue(bridge.canCopy)
        XCTAssertTrue(bridge.canPlayPause)
        XCTAssertTrue(bridge.canStartScan)
        XCTAssertTrue(bridge.canOpenApply)
        XCTAssertTrue(bridge.canRecheck)
        XCTAssertFalse(bridge.canApply)
        XCTAssertEqual(bridge.currentReviewPaths(), [seeded.mediaDir])
        XCTAssertEqual(bridge.currentEpisodePath(), "\(seeded.mediaDir)/typos - E01.mkv")
        XCTAssertEqual(bridge.sidebar.folders.count, 2)
        XCTAssertEqual(bridge.sidebar.episodes.count, 2)
        XCTAssertTrue(bridge.detail.shown)
        XCTAssertTrue(bridge.detail.isOf("E01"))
        XCTAssertEqual(recordedActions, ["SetFollowing on"])

        // Expand/collapse group row and select/move
        bridge.toggle()
        try await waitUntil("expanded to 4") { bridge.findings.rows.count == 4 }
        XCTAssertTrue(bridge.expanded)

        bridge.move(by: 1)
        try await waitUntil("selected row 1") { bridge.selected == 1 }
        XCTAssertEqual(bridge.findings.selectedIndex, 1)

        bridge.toggleRow(index: 0)
        try await waitUntil("collapsed back to 2") { bridge.findings.rows.count == 2 }
        XCTAssertFalse(bridge.expanded)

        bridge.select(index: 1)
        try await waitUntil("selected row 1") { bridge.selected == 1 }
        bridge.select(index: 0)
        try await waitUntil("selected row 0") { bridge.selected == 0 }

        // Accept / Reject / Clear / Undo and out-of-range guards
        bridge.select(index: 999)
        bridge.toggleRow(index: 999)
        bridge.openFolder("")
        bridge.recheckPath("")
        bridge.startScan(ScanRequest(paths: [], llm: nil, langs: ["eng"], force: false, asrEnabled: false, asrOnly: false))

        bridge.accept()
        try await waitUntil("accepted status") { bridge.statusLine == "Accepted 2 findings" }
        XCTAssertTrue(bridge.canApply)
        XCTAssertEqual(bridge.applyFixesCount, 2)
        XCTAssertEqual(bridge.applyFilesCount, 2)
        XCTAssertEqual(bridge.applyAlreadyCount, 0)
        XCTAssertEqual(bridge.toolbarSubtitle, "2 to review · 2 accepted · 0 rejected")

        bridge.reject()
        try await waitUntil("rejected status") { bridge.statusLine == "Rejected 2 findings" }

        bridge.move(by: -1)
        try await waitUntil("selected 0") { bridge.selected == 0 }
        bridge.clear()
        try await waitUntil("cleared status") { bridge.statusLine == "2 findings back to undecided" }

        bridge.undo()
        try await waitUntil("undo restore row 0") { bridge.findings.rows[0].stateWord == "Accepted" }
        bridge.undo()
        try await waitUntil("undo row 1") { bridge.findings.rows[1].stateWord == "To review" }
        bridge.undo()
        try await waitUntil("undo row 0") { bridge.findings.rows[0].stateWord == "To review" }
        XCTAssertFalse(bridge.canApply)

        // Edit / Reword / CancelEdit
        bridge.edit()
        try await waitUntil("editing opened") { bridge.editing }
        XCTAssertFalse(bridge.editText.isEmpty)
        XCTAssertTrue(bridge.canAccept)
        XCTAssertFalse(bridge.canDecide)
        XCTAssertFalse(bridge.canOpenApply)

        bridge.reword("")
        try await waitUntil("empty wording refusal") { bridge.statusLine == "The wording cannot be empty" }
        XCTAssertTrue(bridge.editing)

        bridge.cancelEdit()
        try await waitUntil("edit cancelled") { !bridge.editing }
        XCTAssertEqual(bridge.editText, "")

        bridge.edit()
        try await waitUntil("second edit") { bridge.editing }
        bridge.reword("Custom fix wording.")
        try await waitUntil("reword applied") { !bridge.editing && bridge.findings.rows[0].stateWord == "Accepted" }

        bridge.undo()
        try await waitUntil("undo reword") { bridge.findings.rows[0].stateWord == "To review" }

        // Quit cleanly with exact stdout counts line and status 0
        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
        XCTAssertEqual(stdout, "media: 0 accepted, 0 rejected, 4 pending\n")
        XCTAssertEqual(stderr, "")
    }

    func testFindNoMatchFiltersQuietEpisodeAndViewSwitching() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let cleanFile = "\(seeded.cleanDir)/typos.mkv"
        let e01File = "\(seeded.mediaDir)/typos - E01.mkv"
        let e02File = "\(seeded.mediaDir)/typos - E02.mkv"

        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("multi-folder loaded") { bridge.findings.rows.count == 2 }
        XCTAssertEqual(bridge.currentReviewPaths(), [seeded.cleanDir, seeded.mediaDir])
        XCTAssertEqual(bridge.currentEpisodePath(), e01File)

        // Whitespace query is ignored
        bridge.find(query: "   \t ", back: false)
        XCTAssertFalse(bridge.findNoMatch)

        // Find forward & backward
        let secondLabel = bridge.findings.rows[1].entry.label
        bridge.find(query: secondLabel, back: false)
        try await waitUntil("found second row") { bridge.selected == 1 }
        XCTAssertFalse(bridge.findNoMatch)

        bridge.find(query: "befor", back: true)
        try await waitUntil("found first row back") { bridge.selected == 0 }
        XCTAssertFalse(bridge.findNoMatch)

        bridge.find(query: "definitely-not-in-findings", back: false)
        try await waitUntil("findNoMatch true") { bridge.findNoMatch }

        // Filter to rejected (0 rows) vs empty run
        bridge.setFilter(.rejected)
        try await waitUntil("rejected filter") { bridge.heading == "Rejected · 0" }
        XCTAssertTrue(bridge.findings.rows.isEmpty)
        XCTAssertEqual(bridge.emptyWords, "No findings under this filter")

        bridge.cycleFilter()
        try await waitUntil("cycled to all") { bridge.heading == "All Findings · 4" }
        XCTAssertEqual(bridge.findings.rows.count, 2)
        XCTAssertEqual(bridge.emptyWords, "")

        // Selecting an episode with findings selects E02 while detail still shows grouped row -> non-quiet log shows E02
        bridge.selectEpisode(path: e02File)
        try await waitUntil("selected E02") { bridge.currentEpisodePath() == e02File }
        XCTAssertFalse(bridge.showingEpisode)
        XCTAssertEqual(bridge.episodeName, "E02")
        XCTAssertFalse(bridge.episodeLog.isEmpty)

        // Expand and move to E01 member while fileSelected is still E02 -> non-quiet log gates out mismatched label
        bridge.toggle()
        try await waitUntil("expanded") { bridge.findings.rows.count == 4 }
        bridge.select(index: 1)
        try await waitUntil("selected E01 member") { bridge.selected == 1 }
        XCTAssertEqual(bridge.episodeName, "")
        XCTAssertEqual(bridge.episodeLog, [])
        XCTAssertEqual(bridge.detail.episodeLog, [])

        // Selecting a zero-finding greyed episode switches to showingEpisode mode
        bridge.selectEpisode(path: cleanFile)
        try await waitUntil("showingEpisode true") { bridge.showingEpisode }
        XCTAssertTrue(bridge.detail.isShowingEpisodeAlone)
        XCTAssertFalse(bridge.canAccept)
        XCTAssertFalse(bridge.canDecide)
        XCTAssertFalse(bridge.canPlayPause)
        XCTAssertEqual(bridge.currentEpisodePath(), cleanFile)
        XCTAssertFalse(bridge.episodeLog.isEmpty)

        // nextEpisode exits showingEpisode, and previousEpisode steps back
        bridge.playPause() // ignored while !canPlayPause on quiet episode with no video open
        bridge.selectEpisode(path: "/nonexistent/episode.mkv")
        bridge.nextEpisode()
        try await waitUntil("left showingEpisode") { !bridge.showingEpisode }
        XCTAssertFalse(bridge.detail.isShowingEpisodeAlone)

        let beforePrevPath = bridge.currentEpisodePath()
        bridge.nextEpisode()
        try await waitUntil("moved to another episode") { bridge.currentEpisodePath() != beforePrevPath }
        bridge.previousEpisode()
        try await waitUntil("stepped back to previous episode") { bridge.currentEpisodePath() == beforePrevPath }

        // Clicking quiet episode with an open question leaves quiet view closed; Answered settles view
        let prevInterceptor = bridge.actionInterceptor
        var capturedActions: [String] = []
        bridge.actionInterceptor = { action in
            capturedActions.append(formatAction(action))
            return false
        }
        bridge.playRetimeCue(2)
        bridge.toggleRetimeSkip(3)
        XCTAssertEqual(capturedActions, ["PlayRetimeCue 2", "ToggleRetimeSkip 3"])

        var syntheticSummary = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 4,
            videoOpen: true,
            videoRow: 0,
            question: .recheck(label: "E01", backend: "fake"),
            fileSelected: 1,
            ofPaths: true,
            viewPaths: [seeded.cleanDir, seeded.mediaDir],
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertEqual(
            bridge.activeQuestion?.body,
            "This calls the language model, which can cost money. You can keep reviewing while it runs."
        )
        // Click quiet episode while question is open -> settled back without showing quiet episode
        bridge.selectEpisode(path: cleanFile)
        syntheticSummary.question = nil
        syntheticSummary.answered = bridge.asked
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertFalse(bridge.showingEpisode)

        // Click quiet episode then settle via Event.answered (and test playPause on quiet episode with videoOpen)
        let cleanSourceIndex = UInt64(bridge.sidebar.episodes.first { $0.path == cleanFile }!.sourceIndex)
        bridge.selectEpisode(path: cleanFile)
        syntheticSummary.fileSelected = cleanSourceIndex
        syntheticSummary.answered = bridge.asked - 1
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        bridge.apply(.answered(answered: bridge.asked))
        XCTAssertTrue(bridge.showingEpisode)
        XCTAssertTrue(bridge.canPlayPause)
        bridge.playPause(mayOpen: true) // records toVideoRow = true
        syntheticSummary.selected = 0
        syntheticSummary.answered = bridge.asked
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertFalse(bridge.showingEpisode)

        // Click quiet episode then trigger file switch settling it away
        bridge.selectEpisode(path: cleanFile)
        syntheticSummary.answered = bridge.asked
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.showingEpisode)
        let e01SourceIndex = UInt64(bridge.sidebar.episodes.first { $0.path == e01File }!.sourceIndex)
        syntheticSummary.fileSelected = e01SourceIndex
        bridge.apply(.changed(rows: nil, summary: syntheticSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertFalse(bridge.showingEpisode)
        bridge.actionInterceptor = prevInterceptor

        // noFindingsLast reorders sidebar episodes visually
        settings.noFindingsLast = true
        try await waitUntil("noFindingsLast moved clean last") {
            bridge.sidebar.episodes.last?.path == cleanFile
        }

        // switchView / openFolder / openView
        bridge.switchView()
        try await waitUntil("switched to newest check") { bridge.switchLabel == "Show Folders" }
        bridge.openFolder(seeded.mediaDir)
        try await waitUntil("opened media folder") { bridge.switchLabel == "Show Newest Check" }
        bridge.openView([e02File])
        try await waitUntil("opened single episode view") {
            bridge.sidebar.episodes.count == 1 && bridge.currentEpisodePath() == e02File
        }

        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testFollowSelectionWakeTimerPlaybackAndLoadingFlag() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let mpv = TestMpvBackend()
        let player = PlayerPort(
            settle: .milliseconds(50),
            answer: .seconds(1),
            ready: .seconds(2),
            onReport: { _ in }
        )
        player.attach(mpv)
        mpv.simulateReady()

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
        try await waitUntil("findings ready") { bridge.findings.rows.count == 2 }
        XCTAssertTrue(bridge.following)

        // Play first finding -> mpv loadfile -> videoLabel updates
        bridge.play()
        try await waitUntil("mpv get path") { mpv.last == "get path" }
        mpv.answerLast(error: TestMpvBackend.unavailableError)
        try await waitUntil("mpv set pause yes") { mpv.last == "set pause yes" }
        mpv.answerLast()
        try await waitUntil("mpv loadfile") { mpv.last.hasPrefix("loadfile ") }
        mpv.answerLast()
        player.mpvVoConfiguredChanged(true)
        player.mpvPauseChanged(true)
        player.mpvPlaybackRestart()

        try await waitUntil("opened paused status") { bridge.statusLine == "Showing it, paused" }
        XCTAssertEqual(bridge.videoLabel, "typos")
        XCTAssertTrue(bridge.showsPlay)

        // Move to row 1 while following is ON -> wakeMs timer fires Action.wake (~250ms)
        let beforeMoveCount = actions.count
        bridge.move(by: 1)
        try await waitUntil("follow wake fired", timeout: .seconds(2)) {
            actions.dropFirst(beforeMoveCount).contains("Wake")
        }
        try await waitUntil("second open requested") { mpv.last == "get path" }
        mpv.answerLast(value: .string("\(seeded.mediaDir)/typos.mkv"))
        mpv.answerLast(value: .bool(true))
        mpv.answerLast()
        mpv.answerLast()
        player.mpvPlaybackRestart()

        // Playback controls: seek, previousFrame, nextFrame, playPause
        bridge.seek(seconds: -5)
        try await waitUntil("seek time-pos") { mpv.last == "get time-pos" }
        mpv.answerLast(value: .double(2.0))
        XCTAssertEqual(mpv.last, "seek -5 relative+exact")
        mpv.answerLast()
        player.mpvPlaybackRestart()
        mpv.answerLast(value: .bool(true))
        mpv.answerLast(value: .double(1.5))

        let beforePrev = mpv.requests.count
        bridge.previousFrame()
        try await waitUntil("prev frame time-pos") {
            mpv.requests.count > beforePrev && mpv.last == "get time-pos"
        }
        mpv.answerLast(value: .double(1.5))
        XCTAssertEqual(mpv.last, "frame-back-step")
        mpv.answerLast()
        player.mpvPlaybackRestart()
        mpv.answerLast(value: .bool(true))
        mpv.answerLast(value: .double(1.4))

        let beforeNext = mpv.requests.count
        bridge.nextFrame()
        try await waitUntil("next frame time-pos") {
            mpv.requests.count > beforeNext && mpv.last == "get time-pos"
        }
        mpv.answerLast(value: .double(1.4))
        XCTAssertEqual(mpv.last, "frame-step")
        mpv.answerLast()
        player.mpvTimePosChanged(1.45)
        mpv.answerLast(value: .bool(true))
        mpv.answerLast(value: .double(1.45))

        let beforePause = mpv.requests.count
        bridge.playPause(mayOpen: true)
        try await waitUntil("cycle pause time-pos") {
            mpv.requests.count > beforePause && mpv.last == "get time-pos"
        }
        mpv.answerLast(value: .double(1.45))
        XCTAssertEqual(mpv.last, "cycle pause")
        mpv.answerLast()
        mpv.answerLast(value: .bool(false))
        mpv.answerLast(value: .double(1.45))

        bridge.closePlayer()
        try await waitUntil("close get path") { mpv.last == "get path" }
        mpv.answerLast(value: .string("\(seeded.mediaDir)/typos.mkv"))
        XCTAssertEqual(mpv.last, "stop")
        mpv.answerLast()
        try await waitUntil("video closed") { bridge.statusLine == "Video closed" }
        XCTAssertEqual(bridge.videoLabel, "")
        // Stale onShows after Close does not restore videoLabel
        player.onShows?("\(seeded.mediaDir)/typos.mkv")
        XCTAssertEqual(bridge.videoLabel, "")

        // setFollowing toggles settings and sends SetFollowing; duplicate setFollowing is ignored
        bridge.setFollowing(false)
        bridge.setFollowing(false)
        XCTAssertFalse(bridge.following)
        XCTAssertFalse(settings.videoFollows)
        try await waitUntil("setFollowing off") {
            actions.contains("SetFollowing off")
        }
        settings.videoFollows = true
        try await waitUntil("setFollowing on via settings") {
            bridge.following && actions.last == "SetFollowing on"
        }

        // LoadingFlag hysteresis while stamping
        bridge.actionInterceptor = { action in
            actions.append(formatAction(action))
            return false
        }
        // Hold a synthetic stamping summary
        var summary = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 2,
            stamping: true,
            videoOpen: true,
            videoRow: 0,
            held: true,
            fileSelected: 0,
            ofPaths: true,
            viewPaths: [seeded.mediaDir],
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: summary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.videoWaits)
        XCTAssertTrue(bridge.opensPlaying)
        XCTAssertFalse(bridge.showsPlay)
        try await waitUntil("videoLoading turns true after 500ms", timeout: .seconds(2)) { bridge.videoLoading }

        summary.stamping = false
        summary.held = false
        // Also exercise future wakeMs re-arm path before cancelling wake timer
        let futureMs = Int64(Date().timeIntervalSince1970 * 1000.0) + 120
        summary.wakeMs = futureMs
        bridge.apply(.changed(rows: nil, summary: summary, detail: nil, files: nil, logs: nil, folders: nil))
        try await waitUntil("videoLoading turns false after 100ms", timeout: .seconds(2)) { !bridge.videoLoading }
        try await waitUntil("future wake fired", timeout: .seconds(2)) {
            actions.contains("Wake")
        }

        bridge.actionInterceptor = nil
        bridge.quit()
        bridge.quit() // duplicate quit while quitting is ignored
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
        // Events after letGo are ignored
        bridge.apply(.answered(answered: 999))
    }

    func testAssLineBreakPreviewEmptyStoreAndMissingRunFatal() async throws {
        // 1. ASS Line-Break Preview on seeded ass-line-break.mkv
        let seeded = try await seedGroupedMediaAndClean(
            fixture: Self.assLineBreakFixture,
            copies: 2,
            llmReply: "L1\tGrapefruit\tJoin the word"
        )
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
        try await waitUntil("ass-line-break group loaded") { bridge.findings.rows.count == 1 }
        XCTAssertFalse(bridge.canPreviewLineBreak)

        bridge.toggleRow(index: 0)
        try await waitUntil("ass-line-break expanded") { bridge.findings.rows.count == 3 }
        bridge.previewLineBreak() // guard when selected row is not previewable
        bridge.select(index: 1)
        try await waitUntil("canPreviewLineBreak true") { bridge.canPreviewLineBreak }

        bridge.previewLineBreak()
        try await waitUntil("lineBreakPreview populated") { bridge.lineBreakPreview != nil }
        XCTAssertEqual(bridge.lineBreakPreview?.sourceRows, ["Grape", "fruit", "water"])
        XCTAssertEqual(bridge.lineBreakPreview?.resultRows, ["Grape-", "fruit"])
        XCTAssertEqual(bridge.lineBreakPreview?.coverage, "28 events across 2 tracks")

        // Mismatched preview IDs are ignored
        bridge.useLineBreak(999_999)
        bridge.cancelLineBreak(999_999)
        XCTAssertNotNil(bridge.lineBreakPreview)

        bridge.cancelLineBreak()
        try await waitUntil("lineBreakPreview cleared") { bridge.lineBreakPreview == nil }

        bridge.previewLineBreak()
        try await waitUntil("lineBreakPreview reopened") { bridge.lineBreakPreview != nil }
        bridge.useLineBreak()
        try await waitUntil("lineBreak applied") {
            bridge.lineBreakPreview == nil && bridge.findings.rows[1].stateWord == "Accepted"
        }

        bridge.quit()
        try await waitUntil("ass-line-break quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)

        // 2. Missing run fatal end + launch note + dismissFatal
        var fatalStdout = ""
        var fatalStderr = ""
        var fatalExit: Int32?
        let fatalBridge = SessionBridge(
            selector: ["no-such-run"],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { fatalStdout += $0 },
            onStderr: { fatalStderr += $0 },
            onFinished: { fatalExit = $0 }
        )
        fatalBridge.setLaunchNote("login shell note")
        fatalBridge.start()
        try await waitUntil("fatalText set") { !fatalBridge.fatalText.isEmpty }
        XCTAssertEqual(fatalBridge.fatalText, "no run named no-such-run\n\nlogin shell note")
        XCTAssertEqual(fatalStderr, "subcheck-macos: no run named no-such-run\n")
        XCTAssertEqual(fatalStdout, "")
        XCTAssertNil(fatalExit)
        fatalBridge.quit()
        XCTAssertEqual(fatalExit, 1)

        // 3. Empty store launch
        let emptyDir = tempDir.appendingPathComponent("empty-db", isDirectory: true)
        try FileManager.default.createDirectory(at: emptyDir, withIntermediateDirectories: true)
        setIsolatedEnv("SUBCHECK_DB", to: emptyDir.appendingPathComponent("subcheck.db").path)
        setIsolatedEnv("XDG_STATE_HOME", to: emptyDir.appendingPathComponent("state").path)

        var emptyOut = ""
        var emptyErr = ""
        var emptyExit: Int32?
        let emptyBridge = SessionBridge(
            selector: [],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { emptyOut += $0 },
            onStderr: { emptyErr += $0 },
            onFinished: { emptyExit = $0 }
        )
        emptyBridge.start()
        try await waitUntil("empty canStartScan") { emptyBridge.canStartScan }
        XCTAssertFalse(emptyBridge.hasReview)
        XCTAssertTrue(emptyBridge.canOpenApply)
        XCTAssertEqual(emptyBridge.title, "Subcheck")
        XCTAssertEqual(emptyBridge.toolbarSubtitle, "")
        XCTAssertEqual(emptyBridge.spentLines, [])
        emptyBridge.quit()
        try await waitUntil("empty quit") { emptyExit != nil }
        XCTAssertEqual(emptyExit, 0)
        XCTAssertEqual(emptyOut, "")
        XCTAssertEqual(emptyErr, "")

        // 4. Out-of-step splice / files-splice / empty fatal fallback / deinit close while idle
        var spliceStderr = ""
        var spliceExit: Int32?
        var badRowsBridge: SessionBridge? = SessionBridge(
            selector: [],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { spliceStderr += $0 },
            onFinished: { spliceExit = $0 }
        )
        badRowsBridge?.start()
        try await waitUntil("badRowsBridge opened") { badRowsBridge?.canStartScan == true }
        let idleSummary = makeTestSummary()
        badRowsBridge?.apply(
            .changed(
                rows: Splice(at: 5, removed: 1, inserted: []),
                summary: idleSummary,
                detail: nil,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(badRowsBridge?.fatalText, "the list is out of step with review")
        XCTAssertEqual(spliceStderr, "subcheck-macos: the list is out of step with review\n")
        badRowsBridge?.quit()
        XCTAssertEqual(spliceExit, 1)
        badRowsBridge = nil

        var badFilesErr = ""
        var badFilesBridge: SessionBridge? = SessionBridge(
            selector: [],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { badFilesErr += $0 },
            onFinished: { _ in }
        )
        badFilesBridge?.start()
        try await waitUntil("badFilesBridge opened") { badFilesBridge?.canStartScan == true }
        badFilesBridge?.apply(
            .changed(
                rows: nil,
                summary: idleSummary,
                detail: nil,
                files: FilesSplice(at: 99, removed: 1, inserted: []),
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(badFilesBridge?.fatalText, "the episodes are out of step with review")
        XCTAssertTrue(badFilesErr.contains("the episodes are out of step with review"))
        badFilesBridge = nil

        // Empty fatal string falls back to default message; deinit cleans up idle unquit session
        var deinitStderr = ""
        do {
            var tempBridge: SessionBridge? = SessionBridge(
                selector: [],
                player: PlayerPort(onReport: { _ in }),
                settings: settings,
                quitWait: .seconds(1),
                onStdout: { _ in },
                onStderr: { deinitStderr += $0 },
                onFinished: { _ in }
            )
            tempBridge?.start()
            try await waitUntil("tempBridge opened") { tempBridge?.canStartScan == true }
            tempBridge?.apply(.ended(fatal: "", outro: ["tail note"]))
            XCTAssertEqual(tempBridge?.fatalText, "review ended on an error that gave no reason")
            XCTAssertEqual(deinitStderr, "tail note\nsubcheck-macos: review ended on an error that gave no reason\n")
            tempBridge = nil
        }

        // Verify isolated deinit closes an active idle session when caller drops bridge without quit()
        do {
            var leakedBridge: SessionBridge? = SessionBridge(
                selector: [],
                player: PlayerPort(onReport: { _ in }),
                settings: settings,
                quitWait: .seconds(1),
                onStdout: { _ in },
                onStderr: { _ in },
                onFinished: { _ in }
            )
            leakedBridge?.start()
            try await waitUntil("leakedBridge opened") { leakedBridge?.canStartScan == true }
            leakedBridge = nil
        }
    }

    // The details move, to their top, as what they show changes, whatever names it in the list.
    func testDetailsMoveAsTheyComeToShowSomethingElse() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let cleanFile = "\(seeded.cleanDir)/typos.mkv"
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        XCTAssertEqual(bridge.detailsMoves, 0)
        bridge.start()
        try await waitUntil("findings loaded") { bridge.findings.rows.count == 2 }
        XCTAssertEqual(bridge.detailsMoves, 1)

        // A row expanded, and its first member, whose finding it shows; then another member.
        bridge.toggle()
        try await waitUntil("expanded") { bridge.findings.rows.count == 4 }
        bridge.move(by: 1)
        try await waitUntil("on the first member") { bridge.selected == 1 }
        XCTAssertEqual(bridge.detailsMoves, 1)
        bridge.move(by: 1)
        try await waitUntil("on the second member") { bridge.selected == 2 }
        XCTAssertEqual(bridge.detailsMoves, 2)
        bridge.move(by: 1)
        try await waitUntil("on another row") { bridge.selected == 3 }
        XCTAssertEqual(bridge.detailsMoves, 3)

        // Review answers nothing from here on: the events below stand in for its answers.
        bridge.actionInterceptor = { _ in false }
        let cleanIndex = UInt64(
            try XCTUnwrap(bridge.sidebar.episodes.first { $0.path == cleanFile }).sourceIndex
        )
        var row = bridge.findings.rows[3].entry
        var summary = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 3,
            pending: 4,
            ofPaths: true,
            viewPaths: [seeded.cleanDir, seeded.mediaDir],
            answered: bridge.asked,
            finding: bridge.shownFinding
        )
        func moves(_ change: () -> Void) -> Int {
            let before = bridge.detailsMoves
            change()
            bridge.apply(
                .changed(
                    rows: Splice(at: 3, removed: 1, inserted: [row]),
                    summary: summary,
                    detail: nil,
                    files: nil,
                    logs: nil,
                    folders: nil
                )
            )
            return bridge.detailsMoves - before
        }

        XCTAssertEqual(moves { row.key = .row([900, 901, 902]) }, 0, "another episode's joins the row")
        XCTAssertEqual(moves { row.key = .row([903, 901, 902]) }, 0, "checked again")
        XCTAssertEqual(moves { summary.finding += 1 }, 1, "another finding under the same key")

        // A wording is not scrolled away from: the finding that came meanwhile moves the details
        // once it is done, and one wording after another of the same finding never does.
        XCTAssertEqual(moves { summary.edit = Editing(entry: row.key, wording: "a wording") }, 0, "edit")
        XCTAssertEqual(moves { summary.edit = nil }, 0, "edit of the same finding ended")
        XCTAssertEqual(moves { summary.edit = Editing(entry: row.key, wording: "a wording") }, 0, "edit again")
        XCTAssertEqual(moves { summary.finding += 1 }, 0, "another finding during the edit")
        XCTAssertEqual(moves { summary.edit = nil }, 1, "that edit ended")

        // A log takes the finding's place, keeps it whatever comes to be behind it, and gives it
        // back, by review's answer alone and by a change.
        func click() {
            bridge.selectEpisode(path: cleanFile)
            summary.fileSelected = cleanIndex
            summary.answered = bridge.asked
        }
        XCTAssertEqual(moves(click), 1, "log")
        XCTAssertTrue(bridge.showingEpisode)
        XCTAssertEqual(moves { summary.finding += 1 }, 0, "another finding behind the log")
        let shown = bridge.detailsMoves
        bridge.select(index: 3)
        XCTAssertTrue(bridge.showingEpisode)
        XCTAssertEqual(bridge.detailsMoves, shown)
        bridge.apply(.answered(answered: bridge.asked))
        XCTAssertFalse(bridge.showingEpisode)
        XCTAssertEqual(bridge.detailsMoves, shown + 1)
        XCTAssertEqual(moves(click), 1, "log again")
        XCTAssertEqual(moves { summary.fileSelected = nil }, 1, "back by a change")
        XCTAssertFalse(bridge.showingEpisode)

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    private struct EpisodeSwitchStart {
        let e01Path: String
        let e02Path: String
        let e01SourceIndex: UInt64
        let e02SourceIndex: UInt64
        let e01Log: [String]
        let e02Detail: DetailNow
        let baseCount: UInt64
    }

    private func makeUngroupedDetail(file: String, label: String) -> DetailNow {
        DetailNow(
            detail: Detail(
                file: file,
                label: label,
                group: nil,
                atMs: 1_000,
                track: nil,
                more: 0,
                note: nil,
                checking: nil,
                truncated: nil,
                state: .pending,
                edited: false,
                mark: nil,
                original: "We should of left before it got dark.",
                wording: "We should have left before it got dark.",
                originalChanged: Span(start: 10, end: 12),
                wordingChanged: Span(start: 10, end: 14),
                reason: "Typo",
                kind: .line(before: [], after: [])
            )
        )
    }

    private func currentSidebarLabels(_ bridge: SessionBridge) -> [String] {
        bridge.sidebar.episodes.filter(\.isCurrent).map(\.label)
    }

    private func startUngroupedEpisodeSwitch(
        bridge: SessionBridge,
        mediaDir: String,
        onAction: @escaping @MainActor (String) -> Void
    ) async throws -> EpisodeSwitchStart {
        let e01Path = "\(mediaDir)/typos - E01.mkv"
        let e02Path = "\(mediaDir)/typos - E02.mkv"

        bridge.start()
        try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }
        bridge.selectEpisode(path: e01Path)
        try await waitUntil("E01 episode log shown") { bridge.episodeName == "E01" }
        bridge.toggle()
        try await waitUntil("expanded to 4 rows") { bridge.findings.rows.count == 4 }
        bridge.move(by: 1)
        try await waitUntil("positioned on E01 ungrouped member") {
            bridge.selected == 1
                && bridge.episodeName == "E01"
                && bridge.currentEpisodePath() == e01Path
                && !bridge.episodeLog.isEmpty
        }

        let e01Item = try XCTUnwrap(bridge.sidebar.episodes.first { $0.path == e01Path })
        let e02Item = try XCTUnwrap(bridge.sidebar.episodes.first { $0.path == e02Path })
        let e01Log = bridge.episodeLog

        bridge.actionInterceptor = { action in
            onAction(formatAction(action))
            return false
        }
        let baseCount = bridge.asked

        return EpisodeSwitchStart(
            e01Path: e01Path,
            e02Path: e02Path,
            e01SourceIndex: UInt64(e01Item.sourceIndex),
            e02SourceIndex: UInt64(e02Item.sourceIndex),
            e01Log: e01Log,
            e02Detail: makeUngroupedDetail(file: e02Path, label: "E02"),
            baseCount: baseCount
        )
    }

    func testClickingAnotherEpisodeWithFindingsHoldsPreviousLogBetweenAnswers() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        var recorded: [String] = []
        let start = try await startUngroupedEpisodeSwitch(
            bridge: bridge,
            mediaDir: seeded.mediaDir,
            onAction: { recorded.append($0) }
        )

        bridge.selectEpisode(path: start.e02Path)
        XCTAssertEqual(Array(recorded.suffix(2)), ["SelectFile \(start.e02Path)", "ShowFileFindings"])

        // Answer 1 (SelectFile E02): fileSelected & logs are E02's while detail is still E01; E01 holds.
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 1,
                    pending: 4,
                    fileSelected: start.e02SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 1
                ),
                detail: nil,
                files: nil,
                logs: LogsNow(logs: FileLogs(log: ["E02's log"], applyLog: [])),
                folders: nil
            )
        )
        XCTAssertFalse(bridge.showingEpisode)
        XCTAssertEqual(bridge.episodeName, "E01")
        XCTAssertEqual(bridge.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.detail.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.currentEpisodePath(), start.e01Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E01"])

        // Unrelated update before ShowFileFindings settles keeps E01 held.
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 1,
                    pending: 4,
                    fileSelected: start.e02SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 1
                ),
                detail: nil,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(bridge.episodeName, "E01")
        XCTAssertEqual(bridge.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.detail.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.currentEpisodePath(), start.e01Path)

        // Answer 2 (ShowFileFindings): detail moves to E02, showing E02's log and highlight.
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 2,
                    pending: 4,
                    fileSelected: start.e02SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 2
                ),
                detail: start.e02Detail,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertFalse(bridge.showingEpisode)
        XCTAssertEqual(bridge.episodeName, "E02")
        XCTAssertEqual(bridge.episodeLog, ["E02's log"])
        XCTAssertEqual(bridge.detail.episodeLog, ["E02's log"])
        XCTAssertEqual(bridge.currentEpisodePath(), start.e02Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E02"])

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testFilteredOutEpisodeClickClearsHeldLogAtSecondAnswer() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)

        // Subcase 1: ShowFileFindings leaves detail on E01 with Refusal.noFindingsShown.
        do {
            var exitStatus: Int32?
            let bridge = SessionBridge(
                selector: [seeded.cleanDir, seeded.mediaDir],
                player: PlayerPort(onReport: { _ in }),
                settings: settings,
                quitWait: .seconds(1),
                onStdout: { _ in },
                onStderr: { _ in },
                onFinished: { exitStatus = $0 }
            )
            var recorded: [String] = []
            let start = try await startUngroupedEpisodeSwitch(
                bridge: bridge,
                mediaDir: seeded.mediaDir,
                onAction: { recorded.append($0) }
            )

            bridge.selectEpisode(path: start.e02Path)
            bridge.apply(
                .changed(
                    rows: nil,
                    summary: makeTestSummary(
                        hasReview: true,
                        title: "media",
                        selected: 1,
                        pending: 4,
                        fileSelected: start.e02SourceIndex,
                        ofPaths: true,
                        viewPaths: [seeded.cleanDir, seeded.mediaDir],
                        answered: start.baseCount + 1
                    ),
                    detail: nil,
                    files: nil,
                    logs: LogsNow(logs: FileLogs(log: ["E02's log"], applyLog: [])),
                    folders: nil
                )
            )
            XCTAssertEqual(bridge.episodeName, "E01")
            XCTAssertEqual(bridge.episodeLog, start.e01Log)

            bridge.apply(
                .changed(
                    rows: nil,
                    summary: makeTestSummary(
                        hasReview: true,
                        title: "media",
                        selected: 1,
                        status: .refused(why: .noFindingsShown(label: "E02")),
                        pending: 4,
                        fileSelected: start.e02SourceIndex,
                        ofPaths: true,
                        viewPaths: [seeded.cleanDir, seeded.mediaDir],
                        answered: start.baseCount + 2
                    ),
                    detail: nil,
                    files: nil,
                    logs: nil,
                    folders: nil
                )
            )
            XCTAssertEqual(bridge.episodeName, "")
            XCTAssertEqual(bridge.episodeLog, [])
            XCTAssertEqual(bridge.detail.episodeLog, [])
            XCTAssertEqual(bridge.currentEpisodePath(), start.e01Path)
            XCTAssertEqual(currentSidebarLabels(bridge), ["E01"])
            XCTAssertEqual(bridge.statusLine, "No findings of E02 are shown")

            bridge.actionInterceptor = nil
            bridge.quit()
            try await waitUntil("subcase 1 quit") { exitStatus != nil }
            XCTAssertEqual(exitStatus, 0)
        }

        // Subcase 2: ShowFileFindings finishes with Event.answered alone while holding E02 on a
        // grouped row shared with E01 (detail.file is E01).
        do {
            let e01Path = "\(seeded.mediaDir)/typos - E01.mkv"
            let e02Path = "\(seeded.mediaDir)/typos - E02.mkv"
            let e03Path = "\(seeded.mediaDir)/typos - E03.mkv"

            var exitStatus: Int32?
            let bridge = SessionBridge(
                selector: [seeded.cleanDir, seeded.mediaDir],
                player: PlayerPort(onReport: { _ in }),
                settings: settings,
                quitWait: .seconds(1),
                onStdout: { _ in },
                onStderr: { _ in },
                onFinished: { exitStatus = $0 }
            )
            bridge.start()
            try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }
            bridge.selectEpisode(path: e02Path)
            try await waitUntil("E02 shown on grouped row") {
                bridge.episodeName == "E02" && bridge.currentEpisodePath() == e02Path && !bridge.episodeLog.isEmpty
            }

            bridge.actionInterceptor = { _ in false }
            let e02SourceIndex = UInt64(try XCTUnwrap(bridge.sidebar.episodes.first { $0.path == e02Path }).sourceIndex)
            let e03SourceIndex = UInt64(bridge.sidebar.episodes.count)
            let e03File = FileView(
                path: e03Path,
                label: "E03",
                stage: .done(findings: 1),
                applying: nil,
                lines: 1,
                timingOnly: false
            )
            let count = bridge.asked
            bridge.apply(
                .changed(
                    rows: nil,
                    summary: makeTestSummary(
                        hasReview: true,
                        title: "media",
                        selected: 0,
                        pending: 4,
                        fileSelected: e02SourceIndex,
                        ofPaths: true,
                        viewPaths: [seeded.cleanDir, seeded.mediaDir],
                        answered: count
                    ),
                    detail: nil,
                    files: FilesSplice(at: e03SourceIndex, removed: 0, inserted: [e03File]),
                    logs: nil,
                    folders: nil
                )
            )
            XCTAssertEqual(bridge.sidebar.episodes.count, 4)
            let e02Log = bridge.episodeLog
            XCTAssertFalse(e02Log.isEmpty)
            XCTAssertEqual(bridge.currentEpisodePath(), e02Path)

            bridge.selectEpisode(path: e03Path)
            bridge.apply(
                .changed(
                    rows: nil,
                    summary: makeTestSummary(
                        hasReview: true,
                        title: "media",
                        selected: 0,
                        pending: 4,
                        fileSelected: e03SourceIndex,
                        ofPaths: true,
                        viewPaths: [seeded.cleanDir, seeded.mediaDir],
                        answered: count + 1
                    ),
                    detail: nil,
                    files: nil,
                    logs: LogsNow(logs: FileLogs(log: ["E03's log"], applyLog: [])),
                    folders: nil
                )
            )
            XCTAssertEqual(bridge.episodeName, "E02")
            XCTAssertEqual(bridge.episodeLog, e02Log)
            XCTAssertEqual(bridge.detail.episodeLog, e02Log)
            XCTAssertEqual(bridge.currentEpisodePath(), e02Path)
            XCTAssertEqual(currentSidebarLabels(bridge), ["E02"])

            bridge.apply(.answered(answered: count + 2))
            XCTAssertEqual(bridge.episodeName, "")
            XCTAssertEqual(bridge.episodeLog, [])
            XCTAssertEqual(bridge.detail.episodeLog, [])
            XCTAssertEqual(bridge.currentEpisodePath(), e01Path)
            XCTAssertEqual(currentSidebarLabels(bridge), ["E01"])

            bridge.actionInterceptor = nil
            bridge.quit()
            try await waitUntil("subcase 2 quit") { exitStatus != nil }
            XCTAssertEqual(exitStatus, 0)
        }
    }

    func testRapidEpisodeClicksAdvanceHeldLogAcrossIntermediateShows() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let e03Path = "\(seeded.mediaDir)/typos - E03.mkv"

        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        var recorded: [String] = []
        let start = try await startUngroupedEpisodeSwitch(
            bridge: bridge,
            mediaDir: seeded.mediaDir,
            onAction: { recorded.append($0) }
        )
        let e03SourceIndex = UInt64(bridge.sidebar.episodes.count)
        let e03File = FileView(
            path: e03Path,
            label: "E03",
            stage: .done(findings: 1),
            applying: nil,
            lines: 1,
            timingOnly: false
        )
        let e03Detail = makeUngroupedDetail(file: e03Path, label: "E03")

        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 1,
                    pending: 4,
                    fileSelected: start.e01SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount
                ),
                detail: nil,
                files: FilesSplice(at: e03SourceIndex, removed: 0, inserted: [e03File]),
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(bridge.sidebar.episodes.count, 4)

        bridge.selectEpisode(path: start.e02Path)
        bridge.selectEpisode(path: e03Path)
        XCTAssertEqual(
            Array(recorded.suffix(4)),
            [
                "SelectFile \(start.e02Path)",
                "ShowFileFindings",
                "SelectFile \(e03Path)",
                "ShowFileFindings",
            ]
        )

        // Answer 1 (SelectFile B): holds A (E01).
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 1,
                    pending: 4,
                    fileSelected: start.e02SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 1
                ),
                detail: nil,
                files: nil,
                logs: LogsNow(logs: FileLogs(log: ["E02's log"], applyLog: ["E02 apply"])),
                folders: nil
            )
        )
        XCTAssertEqual(bridge.episodeName, "E01")
        XCTAssertEqual(bridge.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.detail.episodeLog, start.e01Log)
        XCTAssertEqual(bridge.currentEpisodePath(), start.e01Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E01"])

        // Answer 2 (ShowFileFindings for B): detail moves to B, so B shows (not stale A).
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 2,
                    pending: 4,
                    fileSelected: start.e02SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 2
                ),
                detail: start.e02Detail,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(bridge.episodeName, "E02")
        XCTAssertEqual(bridge.episodeLog, ["E02's log", "", "E02 apply"])
        XCTAssertEqual(bridge.detail.episodeLog, ["E02's log", "", "E02 apply"])
        XCTAssertEqual(bridge.currentEpisodePath(), start.e02Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E02"])

        // Answer 3 (SelectFile C): holds B (E02) until C's ShowFileFindings.
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 2,
                    pending: 4,
                    fileSelected: e03SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 3
                ),
                detail: nil,
                files: nil,
                logs: LogsNow(logs: FileLogs(log: ["E03's log"], applyLog: [])),
                folders: nil
            )
        )
        XCTAssertEqual(bridge.episodeName, "E02")
        XCTAssertEqual(bridge.episodeLog, ["E02's log", "", "E02 apply"])
        XCTAssertEqual(bridge.detail.episodeLog, ["E02's log", "", "E02 apply"])
        XCTAssertEqual(bridge.currentEpisodePath(), start.e02Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E02"])

        // Answer 4 (ShowFileFindings for C): detail moves to C, showing C.
        bridge.apply(
            .changed(
                rows: nil,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: 2,
                    pending: 4,
                    fileSelected: e03SourceIndex,
                    ofPaths: true,
                    viewPaths: [seeded.cleanDir, seeded.mediaDir],
                    answered: start.baseCount + 4
                ),
                detail: e03Detail,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
        XCTAssertEqual(bridge.episodeName, "E03")
        XCTAssertEqual(bridge.episodeLog, ["E03's log"])
        XCTAssertEqual(bridge.detail.episodeLog, ["E03's log"])
        XCTAssertEqual(bridge.currentEpisodePath(), e03Path)
        XCTAssertEqual(currentSidebarLabels(bridge), ["E03"])

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("rapid clicks quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    // Review's answer as a row menu's tests stand it in: the count of actions taken, the selected
    // row, and a save under way, a question or a change to the rows where the case has one.
    private func applyRowMenuAnswer(
        _ bridge: SessionBridge,
        answered: UInt64,
        selected: UInt64,
        mediaDir: String,
        saving: Bool = false,
        question: Question? = nil,
        rows: Splice? = nil
    ) {
        bridge.apply(
            .changed(
                rows: rows,
                summary: makeTestSummary(
                    hasReview: true,
                    title: "media",
                    selected: selected,
                    pending: 4,
                    saving: saving,
                    question: question,
                    fileSelected: 0,
                    ofPaths: true,
                    viewPaths: [mediaDir],
                    answered: answered
                ),
                detail: nil,
                files: nil,
                logs: nil,
                folders: nil
            )
        )
    }

    // A row menu's action goes at once only when review has answered everything and has the row
    // selected; else it waits for the answer to its own Select, and is dropped when review kept
    // the selection elsewhere, a question opened, the row went, or another action came first.
    func testRowMenuActionWaitsForItsSelectAndIsDroppedUnlessTheRowIsSelected() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }
        bridge.toggle()
        try await waitUntil("expanded to 4 rows") { bridge.findings.rows.count == 4 }
        XCTAssertEqual(bridge.selected, 0)

        var sent: [String] = []
        bridge.actionInterceptor = { action in
            sent.append(formatAction(action))
            return false
        }
        let keys = bridge.findings.rows.map(\.key)
        let mediaDir = seeded.mediaDir
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 0, mediaDir: mediaDir)

        // Everything answered and the row selected: the action goes at once, with no Select.
        bridge.performOnRow(key: keys[0]) { bridge.accept() }
        XCTAssertEqual(sent, ["Accept"])

        // Another row: only its Select goes, and the action waits for that Select's answer, which
        // the answer to the Accept before it is not.
        sent.removeAll()
        bridge.performOnRow(key: keys[1]) { bridge.accept() }
        XCTAssertEqual(sent, ["Select"])
        var selectAt = bridge.asked
        applyRowMenuAnswer(bridge, answered: selectAt - 1, selected: 0, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select"])
        applyRowMenuAnswer(bridge, answered: selectAt, selected: 1, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select", "Accept"])

        // The row selected as last heard, but with that Accept unanswered: a Select goes all the
        // same, and its answer may come alone.
        sent.removeAll()
        bridge.performOnRow(key: keys[1]) { bridge.reject() }
        XCTAssertEqual(sent, ["Select"])
        bridge.apply(.answered(answered: bridge.asked))
        XCTAssertEqual(sent, ["Select", "Reject"])

        // Review refused the Select and kept its selection: the action is dropped, for good.
        sent.removeAll()
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 1, mediaDir: mediaDir)
        bridge.performOnRow(key: keys[2]) { bridge.clear() }
        XCTAssertEqual(sent, ["Select"])
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 1, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select"])
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 2, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select"])

        // A question opens before the Select is answered: the Select only lets it go, so the
        // action is dropped wherever the selection lands. With a question known, nothing is asked.
        sent.removeAll()
        bridge.performOnRow(key: keys[3]) { bridge.accept() }
        XCTAssertEqual(sent, ["Select"])
        selectAt = bridge.asked
        applyRowMenuAnswer(
            bridge,
            answered: selectAt - 1,
            selected: 2,
            mediaDir: mediaDir,
            question: .recheck(label: "E01", backend: "fake")
        )
        bridge.performOnRow(key: keys[2]) { bridge.accept() }
        applyRowMenuAnswer(bridge, answered: selectAt, selected: 3, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select"])

        // The row goes from the list before the Select is answered; and a row the list no longer
        // holds asks nothing.
        sent.removeAll()
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 2, mediaDir: mediaDir)
        bridge.performOnRow(key: keys[3]) { bridge.clear() }
        XCTAssertEqual(sent, ["Select"])
        applyRowMenuAnswer(
            bridge,
            answered: bridge.asked,
            selected: 2,
            mediaDir: mediaDir,
            rows: Splice(at: 3, removed: 1, inserted: [])
        )
        XCTAssertEqual(bridge.findings.rows.count, 3)
        bridge.performOnRow(key: keys[3]) { bridge.clear() }
        XCTAssertEqual(sent, ["Select"])

        // Another action of the person's before the Select is answered drops the parked one.
        sent.removeAll()
        bridge.performOnRow(key: keys[1]) { bridge.play() }
        selectAt = bridge.asked
        bridge.move(by: 1)
        applyRowMenuAnswer(bridge, answered: selectAt, selected: 1, mediaDir: mediaDir)
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 2, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select", "Move 1"])

        // One of the bridge's own does not.
        sent.removeAll()
        bridge.performOnRow(key: keys[0]) { bridge.play() }
        selectAt = bridge.asked
        bridge.setFollowing(false)
        applyRowMenuAnswer(bridge, answered: selectAt, selected: 0, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Select", "SetFollowing off", "Play"])

        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 0, mediaDir: mediaDir)
        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("row menu quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    // A decision is answered before it is saved, and the selection moves on after: a row menu's
    // action on the row still selected then waits for its own Select, or it would decide the next.
    func testRowMenuActionWaitsWhileADecisionIsBeingSaved() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }

        var sent: [String] = []
        bridge.actionInterceptor = { action in
            sent.append(formatAction(action))
            return false
        }
        let keys = bridge.findings.rows.map(\.key)
        let mediaDir = seeded.mediaDir
        bridge.accept()
        let acceptAt = bridge.asked
        applyRowMenuAnswer(bridge, answered: acceptAt, selected: 0, mediaDir: mediaDir, saving: true)
        bridge.performOnRow(key: keys[0]) { bridge.reject() }
        XCTAssertEqual(sent, ["Accept", "Select"])
        applyRowMenuAnswer(bridge, answered: acceptAt, selected: 1, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Accept", "Select"])
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 0, mediaDir: mediaDir)
        XCTAssertEqual(sent, ["Accept", "Select", "Reject"])

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("row menu quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    // Quitting drops a parked row menu action, and the menu asks nothing while the window is
    // quitting or once review has ended.
    func testQuitDropsParkedRowMenuActionAndRowMenuAsksNothingAfter() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }
        XCTAssertEqual(bridge.selected, 0)

        // Only the quit's Interrupt reaches review.
        var sent: [String] = []
        bridge.actionInterceptor = { action in
            sent.append(formatAction(action))
            if case .interrupt = action {
                return true
            }
            return false
        }
        let keys = bridge.findings.rows.map(\.key)
        applyRowMenuAnswer(bridge, answered: bridge.asked, selected: 0, mediaDir: seeded.mediaDir)

        var ran = 0
        bridge.performOnRow(key: keys[1]) { ran += 1 }
        let selectAt = bridge.asked
        bridge.quit()
        XCTAssertEqual(sent, ["Select", "Interrupt"])
        applyRowMenuAnswer(bridge, answered: selectAt, selected: 1, mediaDir: seeded.mediaDir)
        bridge.performOnRow(key: keys[1]) { ran += 1 }
        XCTAssertEqual(sent, ["Select", "Interrupt"])
        XCTAssertEqual(ran, 0)

        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
        bridge.performOnRow(key: keys[0]) { ran += 1 }
        XCTAssertEqual(ran, 0)
    }
}
