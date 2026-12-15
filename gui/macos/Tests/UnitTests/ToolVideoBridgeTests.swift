import XCTest
@testable import SubcheckCore

final class ToolVideoBridgeTests: XCTestCase {
    @MainActor
    private final class Rig {
        let playerClock: ManualClock
        let loadingClock: ManualClock
        let mpv: FakeMpvBackend
        let player: PlayerPort
        let bridge: ToolVideoBridge
        var reports: [PlayerReport] = []
        var shown: [String] = []

        init(
            settle: Duration = .milliseconds(100),
            answer: Duration = .seconds(2),
            ready: Duration = .seconds(10),
            readyImmediately: Bool = true
        ) {
            let playerClock = ManualClock()
            let loadingClock = ManualClock()
            let mpv = FakeMpvBackend()
            let player = PlayerPort(
                settle: settle,
                answer: answer,
                ready: ready,
                clock: playerClock,
                onShows: nil,
                onReport: { _ in }
            )
            self.playerClock = playerClock
            self.loadingClock = loadingClock
            self.mpv = mpv
            self.player = player
            self.bridge = ToolVideoBridge(player: player, loadingClock: loadingClock)

            let bridgeOnReport = player.onReport
            player.onReport = { [weak self] report in
                self?.reports.append(report)
                bridgeOnReport(report)
            }
            let bridgeOnShows = player.onShows
            player.onShows = { [weak self] file in
                self?.shown.append(file)
                bridgeOnShows?(file)
            }
            player.attach(mpv)
            if readyImmediately {
                mpv.simulateReady()
            }
        }

        func answerWhere(paused: Bool, timePos: Double) {
            XCTAssertEqual(mpv.last, "get pause")
            mpv.answerLast(value: .bool(paused))
            XCTAssertEqual(mpv.last, "get time-pos")
            mpv.answerLast(value: .double(timePos))
        }

        func drainMainActor() async {
            await loadingClock.advance(by: .zero)
        }
    }

    private static let sampleChoices = [
        ToolVideoAudioChoice(aid: 1, label: "Eng"),
        ToolVideoAudioChoice(aid: 2, label: "Jpn"),
    ]

    private static func request(
        file: String,
        atMs: Int64 = 1_000,
        exactFrame: Bool = true,
        sid: UInt64? = 1,
        aid: UInt64? = nil,
        play: Bool = false,
        forcePause: Bool = true,
        title: String = "ep01.mkv",
        audioChoices: [ToolVideoAudioChoice] = []
    ) -> ToolVideoRequest {
        ToolVideoRequest(
            file: file,
            atMs: atMs,
            exactFrame: exactFrame,
            sid: sid,
            aid: aid,
            play: play,
            forcePause: forcePause,
            title: title,
            audioChoices: audioChoices
        )
    }

    @MainActor
    func testInitialStateAndNoOpPlaybackWhenNoFile() {
        var existingReports: [PlayerReport] = []
        var existingShown: [String] = []
        let mpv = FakeMpvBackend()
        let player = PlayerPort(
            clock: ManualClock(),
            onShows: { existingShown.append($0) },
            onReport: { existingReports.append($0) }
        )
        player.attach(mpv)
        mpv.simulateReady()

        // Default ContinuousClock initializer and chaining of pre-existing callbacks both work.
        let bridge = ToolVideoBridge(player: player)

        XCTAssertIdentical(bridge.player, player)
        XCTAssertFalse(bridge.showing)
        XCTAssertTrue(bridge.paused)
        XCTAssertTrue(bridge.showsPlay)
        XCTAssertFalse(bridge.hasFile)
        XCTAssertFalse(bridge.videoLoading)
        XCTAssertEqual(bridge.titleText, "")
        XCTAssertEqual(bridge.errorText, "")
        XCTAssertEqual(bridge.clockText, "")
        XCTAssertNil(bridge.currentAid)
        XCTAssertTrue(bridge.audioChoices.isEmpty)

        bridge.togglePlayPause()
        bridge.seek(by: 5)
        bridge.stepFrame(1)
        bridge.stepFrame(0)
        bridge.selectAudioTrack(2)
        bridge.openPreview(Self.request(file: "", title: "ignored"))

        XCTAssertTrue(mpv.requests.isEmpty)
        XCTAssertFalse(bridge.hasFile)
        XCTAssertEqual(bridge.titleText, "")
        XCTAssertNil(bridge.currentAid)
        XCTAssertEqual(bridge.errorText, "")
        XCTAssertTrue(existingReports.isEmpty)
        XCTAssertTrue(existingShown.isEmpty)

        // Chained pre-existing player callbacks still receive opens after bridge initialization.
        bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        mpv.answerOpening()
        mpv.answerLast()
        player.mpvPlaybackRestart()
        XCTAssertEqual(existingShown, ["/a.mkv"])
        XCTAssertEqual(existingReports, [.opened(paused: true)])
        XCTAssertTrue(bridge.showing)
    }

    @MainActor
    func testOpenPreviewLoadsAndCoalescesSameFileBeforeAndAfterShows() {
        let r = Rig()

        // 1. First open on /a.mkv emits loadfile with exact-frame start, sid, aid, and pause=yes.
        r.bridge.openPreview(
            Self.request(
                file: "/a.mkv",
                atMs: 1_234,
                exactFrame: true,
                sid: 2,
                aid: 1,
                play: false,
                forcePause: true,
                title: "a.mkv · Track 2",
                audioChoices: Self.sampleChoices
            )
        )
        XCTAssertTrue(r.bridge.hasFile)
        XCTAssertEqual(r.bridge.titleText, "a.mkv · Track 2")
        XCTAssertEqual(r.bridge.audioChoices, Self.sampleChoices)
        XCTAssertEqual(Self.sampleChoices.map(\.id), [1, 2])
        XCTAssertEqual(r.bridge.currentAid, 1)
        XCTAssertEqual(r.mpv.answerOpening(), ["get path", "set pause yes"])
        XCTAssertEqual(
            r.mpv.last,
            "loadfile /a.mkv replace -1 start=0:00:01.234000,sid=2,aid=1,sub-visibility=yes,hr-seek=yes,rebase-start-time=no,pause=yes"
        )
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertEqual(r.bridge.errorText, "")
        XCTAssertEqual(r.shown, ["/a.mkv"])

        // 2. Second open on /a.mkv after shows coalesces to .seek with line-start offset (+4.5 ms) and play.
        r.bridge.openPreview(
            Self.request(
                file: "/a.mkv",
                atMs: 5_000,
                exactFrame: false,
                sid: 3,
                aid: 2,
                play: true,
                forcePause: false,
                title: "a.mkv · Track 0",
                audioChoices: Self.sampleChoices
            )
        )
        XCTAssertEqual(r.bridge.titleText, "a.mkv · Track 0")
        XCTAssertEqual(r.bridge.currentAid, 2)
        XCTAssertEqual(r.mpv.answerOpening(path: "/a.mkv", paused: true), ["get path", "get pause", "set pause yes"])
        XCTAssertEqual(r.mpv.last, "set sid 3")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "set aid 2")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "seek 0:00:05.004500 absolute+exact")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertEqual(r.mpv.last, "set pause no")
        r.mpv.answerLast()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertFalse(r.bridge.paused)

        r.player.mpvTimePosChanged(5.0)
        XCTAssertEqual(r.bridge.clockText, "0:00:05.000")

        // 3. Opening /b.mkv emits loadfile; sid/aid == 0 normalize to nil and forcePause overrides play.
        r.bridge.openPreview(
            Self.request(
                file: "/b.mkv",
                atMs: 1_000,
                exactFrame: true,
                sid: 0,
                aid: 0,
                play: true,
                forcePause: true,
                title: "b.mkv",
                audioChoices: []
            )
        )
        XCTAssertNil(r.bridge.currentAid)
        XCTAssertTrue(r.bridge.audioChoices.isEmpty)
        XCTAssertEqual(r.mpv.answerOpening(path: "/a.mkv", paused: false), ["get path", "get pause", "set pause yes"])
        XCTAssertEqual(
            r.mpv.last,
            "loadfile /b.mkv replace -1 start=0:00:01.000000,sub-visibility=yes,hr-seek=yes,rebase-start-time=no,pause=yes"
        )

        // Second open on /b.mkv BEFORE shows arrives coalesces to .seek once the first load lands.
        r.bridge.openPreview(
            Self.request(
                file: "/b.mkv",
                atMs: 3_000,
                exactFrame: true,
                sid: 1,
                aid: nil,
                play: false,
                forcePause: true,
                title: "b.mkv",
                audioChoices: []
            )
        )
        r.mpv.answerLast() // first loadfile answered
        r.player.mpvPlaybackRestart()
        XCTAssertEqual(r.mpv.answerOpening(path: "/b.mkv", paused: true), ["get path", "get pause", "set pause yes"])
        XCTAssertEqual(r.mpv.last, "set sid 1")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "seek 0:00:03.000000 absolute+exact")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)

        // 4. Stale onShows for an older file while a newer file is requested does not regress loadedFile.
        r.bridge.openPreview(Self.request(file: "/c.mkv", atMs: 1_000, sid: nil, title: "c.mkv"))
        r.mpv.answerOpening(path: "/b.mkv", paused: true)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /c.mkv "))
        r.bridge.openPreview(Self.request(file: "/d.mkv", atMs: 1_000, sid: nil, title: "d.mkv"))
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart() // delivers onShows("/c.mkv") while requestedFile == "/d.mkv"
        r.mpv.answerOpening(path: "/c.mkv", paused: true)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /d.mkv "))

        // Follow-up open on /d.mkv coalesces to .seek because stale onShows("/c.mkv") did not regress loadedFile.
        r.bridge.openPreview(Self.request(file: "/d.mkv", atMs: 2_000, sid: nil, title: "d.mkv"))
        r.mpv.answerLast() // /d.mkv loadfile answered
        r.player.mpvPlaybackRestart()
        XCTAssertEqual(r.mpv.answerOpening(path: "/d.mkv", paused: true), ["get path", "get pause", "set pause yes"])
        XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "seek 0:00:02.000000 absolute+exact")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
    }

    @MainActor
    func testPlaybackControlsAndAudioTrackSwitchingWithRollback() {
        let r = Rig()
        r.bridge.openPreview(
            Self.request(
                file: "/a.mkv",
                atMs: 1_000,
                sid: 1,
                aid: 1,
                play: false,
                forcePause: true,
                title: "a.mkv",
                audioChoices: Self.sampleChoices
            )
        )
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertEqual(r.bridge.currentAid, 1)
        XCTAssertTrue(r.bridge.paused)

        // togglePlayPause -> cycle pause.
        r.bridge.togglePlayPause()
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "cycle pause")
        r.mpv.answerLast()
        r.answerWhere(paused: false, timePos: 1.0)
        XCTAssertFalse(r.bridge.paused)
        XCTAssertFalse(r.bridge.showsPlay)

        // seek(by: -5) and seek(by: 1).
        r.bridge.seek(by: -5)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "seek -5 relative+exact")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.answerWhere(paused: false, timePos: 0.0)

        r.bridge.seek(by: 1)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(0.0))
        XCTAssertEqual(r.mpv.last, "seek 1 relative+exact")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.answerWhere(paused: false, timePos: 1.0)

        // stepFrame(1), stepFrame(-1), and stepFrame(0).
        r.bridge.stepFrame(1)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "frame-step")
        r.mpv.answerLast()
        r.player.mpvTimePosChanged(1.04)
        r.answerWhere(paused: true, timePos: 1.04)
        XCTAssertTrue(r.bridge.paused)

        r.bridge.stepFrame(-1)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.04))
        XCTAssertEqual(r.mpv.last, "frame-back-step")
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.answerWhere(paused: true, timePos: 1.0)

        let beforeNoOps = r.mpv.requests.count
        r.bridge.stepFrame(0)
        r.bridge.selectAudioTrack(0)
        r.bridge.selectAudioTrack(1)
        XCTAssertEqual(r.mpv.requests.count, beforeNoOps)
        XCTAssertEqual(r.bridge.currentAid, 1)

        // Successful selectAudioTrack(2) updates currentAid and sends set aid 2.
        r.bridge.selectAudioTrack(2)
        XCTAssertEqual(r.bridge.currentAid, 2)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "set aid 2")
        r.mpv.answerLast()
        r.answerWhere(paused: true, timePos: 1.0)
        XCTAssertEqual(r.bridge.currentAid, 2)
        XCTAssertEqual(r.bridge.errorText, "")

        // Redundant selectAudioTrack(2) is ignored.
        let beforeSameAid = r.mpv.requests.count
        r.bridge.selectAudioTrack(2)
        XCTAssertEqual(r.mpv.requests.count, beforeSameAid)

        // Reset back to aid 1 so sequential 2 -> 3 rollback to original 1 can be verified.
        r.bridge.selectAudioTrack(1)
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast()
        r.answerWhere(paused: true, timePos: 1.0)
        XCTAssertEqual(r.bridge.currentAid, 1)

        r.bridge.selectAudioTrack(2)
        r.bridge.selectAudioTrack(3)
        XCTAssertEqual(r.bridge.currentAid, 3)

        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "set aid 2")
        r.mpv.answerLast(error: "bad track")
        XCTAssertEqual(r.bridge.currentAid, 1)
        XCTAssertEqual(r.bridge.errorText, "The video refused: bad track")

        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "set aid 3")
        r.mpv.answerLast(error: "bad track")
        XCTAssertEqual(r.bridge.currentAid, 1)
        XCTAssertEqual(r.bridge.errorText, "The video refused: bad track")

        // Subsequent .played clears errorText and leaves rollbackAid cleared.
        r.bridge.seek(by: 1)
        XCTAssertEqual(r.bridge.errorText, "")
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.answerWhere(paused: true, timePos: 2.0)
        XCTAssertEqual(r.bridge.errorText, "")
        XCTAssertEqual(r.bridge.currentAid, 1)

        // Switching 1 -> 2 -> 1 before failure hits the previousAid == currentAid path safely.
        r.bridge.selectAudioTrack(2)
        r.bridge.selectAudioTrack(1)
        r.mpv.answerLast(value: .double(2.0))
        r.mpv.answerLast(error: "bad track")
        XCTAssertEqual(r.bridge.currentAid, 1)
        r.mpv.answerLast(value: .double(2.0))
        r.mpv.answerLast()
        r.answerWhere(paused: true, timePos: 2.0)
        XCTAssertEqual(r.bridge.errorText, "")

        // Switching from currentAid == nil -> 2 -> 3 and failing rolls back to nil rather than 2.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        r.mpv.answerLast() // sid
        r.mpv.answerLast() // sub-visibility
        r.mpv.answerLast() // seek
        r.player.mpvPlaybackRestart()
        XCTAssertNil(r.bridge.currentAid)

        r.bridge.selectAudioTrack(2)
        r.bridge.selectAudioTrack(3)
        XCTAssertEqual(r.bridge.currentAid, 3)
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast(error: "bad track")
        XCTAssertNil(r.bridge.currentAid)
        XCTAssertEqual(r.bridge.errorText, "The video refused: bad track")
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast(error: "bad track")
        XCTAssertNil(r.bridge.currentAid)
    }

    @MainActor
    func testClosePreviewClearsStateAndIgnoresLateCallbacks() {
        let r = Rig()

        func verifyClosedInvariants() {
            XCTAssertFalse(r.bridge.hasFile)
            XCTAssertFalse(r.bridge.showing)
            XCTAssertTrue(r.bridge.paused)
            XCTAssertTrue(r.bridge.showsPlay)
            XCTAssertTrue(r.bridge.audioChoices.isEmpty)
            XCTAssertNil(r.bridge.currentAid)
            XCTAssertEqual(r.bridge.errorText, "")
        }

        r.bridge.openPreview(
            Self.request(
                file: "/a.mkv",
                atMs: 1_000,
                sid: 1,
                aid: 2,
                title: "a.mkv",
                audioChoices: Self.sampleChoices
            )
        )
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertEqual(r.bridge.currentAid, 2)

        // closePreview() clears state immediately and sends stop.
        r.bridge.closePreview()
        verifyClosedInvariants()
        XCTAssertEqual(r.mpv.last, "get path")
        r.mpv.answerLast(value: .string("/a.mkv"))
        XCTAssertEqual(r.mpv.last, "stop")
        r.mpv.answerLast()
        verifyClosedInvariants()

        // Closing again when already closed still sends stop safely without surfacing .notOpen.
        r.bridge.closePreview()
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        XCTAssertEqual(r.mpv.last, "stop")
        r.mpv.answerLast()
        verifyClosedInvariants()

        // Next open on /a.mkv after closePreview uses .load rather than .seek.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil, play: true, forcePause: false))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /a.mkv replace -1 "))

        // 1. Late onShows and .opened after closePreview() are ignored.
        r.bridge.closePreview()
        verifyClosedInvariants()
        r.mpv.answerLast() // loadfile answered
        r.player.mpvPlaybackRestart()
        verifyClosedInvariants()
        r.mpv.answerLast(value: .string("/a.mkv"))
        XCTAssertEqual(r.mpv.last, "stop")
        r.mpv.answerLast()
        verifyClosedInvariants()

        // 2. Late .openFailed after closePreview() is ignored.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening()
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /a.mkv replace -1 "))
        r.bridge.closePreview()
        r.mpv.answerLast()
        r.player.mpvEndFile(.error)
        verifyClosedInvariants()
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        r.mpv.answerLast() // stop
        verifyClosedInvariants()

        // 3. Late .played after closePreview() is ignored.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.bridge.seek(by: 1)
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "seek 1 relative+exact")
        r.bridge.closePreview()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.answerWhere(paused: false, timePos: 2.0)
        verifyClosedInvariants()
        r.mpv.answerLast(value: .string("/a.mkv"))
        r.mpv.answerLast() // stop
        verifyClosedInvariants()

        // 4. Late .playFailed and late .failed after closePreview() are ignored.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.bridge.seek(by: 1)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.bridge.closePreview()
        r.mpv.answerLast(error: "seek failed")
        verifyClosedInvariants()
        r.mpv.answerLast(value: .string("/a.mkv"))
        r.mpv.answerLast() // stop
        verifyClosedInvariants()

        r.player.onReport(.failed(error: .couldNotOpen(file: "/a.mkv")))
        verifyClosedInvariants()

        // Next open on /a.mkv still uses .load rather than .seek; .closed while active does not clear showing.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /a.mkv replace -1 "))
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        r.player.onReport(.closed(error: nil))
        XCTAssertTrue(r.bridge.hasFile)
        XCTAssertTrue(r.bridge.showing)
    }

    @MainActor
    func testOpenFailureAndPlayFailureNoFileResetState() async {
        let r = Rig(settle: .milliseconds(100))

        // 1. .openFailed(.couldNotOpen) rolls back currentAid, clears hasFile, and forces .load on reopen.
        r.bridge.openPreview(
            Self.request(
                file: "/a.mkv",
                atMs: 1_000,
                sid: 1,
                aid: 1,
                audioChoices: Self.sampleChoices
            )
        )
        r.bridge.selectAudioTrack(2)
        XCTAssertEqual(r.bridge.currentAid, 2)
        r.mpv.answerOpening()
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /a.mkv replace -1 "))
        r.mpv.answerLast()
        r.player.mpvEndFile(.error)

        XCTAssertEqual(r.bridge.errorText, "The video could not open /a.mkv")
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertFalse(r.bridge.hasFile)
        XCTAssertEqual(r.bridge.currentAid, 1)

        // Drain queued setAudio(2) against empty mpv so late .playFailed(.noFile) is ignored cleanly.
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        XCTAssertEqual(r.mpv.last, "get path")
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        XCTAssertEqual(r.bridge.errorText, "The video could not open /a.mkv")

        // Reopen /a.mkv even when mpv still reports path=/a.mkv: must issue .load, not .seek.
        r.bridge.openPreview(Self.request(file: "/a.mkv", atMs: 1_000, sid: 1, aid: 1))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /a.mkv replace -1 "))
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)

        // 2. Late .failed(.couldNotOpen) after settle timeout resets state and forces .load on reopen.
        r.bridge.openPreview(Self.request(file: "/b.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        r.mpv.answerLast() // loadfile answered
        await r.playerClock.waitUntilScheduled()
        await r.playerClock.advance(by: .milliseconds(100))
        XCTAssertTrue(r.player.isOpening)
        r.player.mpvEndFile(.error)

        XCTAssertEqual(r.bridge.errorText, "The video could not open /b.mkv")
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertFalse(r.bridge.hasFile)

        r.bridge.openPreview(Self.request(file: "/b.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /b.mkv replace -1 "))
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)

        // 3. .openFailed while another open is still queued keeps hasFile == true until queued open settles.
        r.bridge.openPreview(Self.request(file: "/missing.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening(path: "/b.mkv", paused: true)
        r.bridge.openPreview(Self.request(file: "/c.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerLast()
        r.player.mpvEndFile(.error)
        XCTAssertEqual(r.bridge.errorText, "The video could not open /missing.mkv")
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.hasFile)
        r.mpv.answerOpening(path: "/b.mkv", paused: true)
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertEqual(r.bridge.errorText, "")

        // 4. .playFailed(.noFile) and .playFailed(.notOpen) reset showing and hasFile when !player.isOpening.
        r.bridge.seek(by: 1)
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        XCTAssertEqual(r.mpv.last, "get path")
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        XCTAssertEqual(r.bridge.errorText, "The video has no file open")
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertFalse(r.bridge.hasFile)

        r.bridge.openPreview(Self.request(file: "/c.mkv", atMs: 1_000, sid: 1, aid: nil))
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertTrue(r.bridge.hasFile)

        r.player.onReport(.playFailed(error: .notOpen))
        XCTAssertEqual(r.bridge.errorText, "No video is open")
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertFalse(r.bridge.hasFile)

        // While player.isOpening is true, .playFailed(.noFile) keeps hasFile == true.
        r.bridge.openPreview(Self.request(file: "/d.mkv", atMs: 1_000, sid: 1, aid: nil))
        XCTAssertTrue(r.player.isOpening)
        r.player.onReport(.playFailed(error: .noFile))
        XCTAssertEqual(r.bridge.errorText, "The video has no file open")
        XCTAssertTrue(r.bridge.hasFile)
    }

    @MainActor
    func testVoConfiguredTransitionsAndShowsPlayPrediction() async {
        // Pre-ready waiting open predicts showsPlay from play/forcePause and Space flipPlay.
        let preReady = Rig(readyImmediately: false)
        preReady.bridge.openPreview(Self.request(file: "/a.mkv", play: true, forcePause: false))
        XCTAssertTrue(preReady.player.isOpening)
        XCTAssertFalse(preReady.bridge.showsPlay)
        preReady.bridge.togglePlayPause()
        XCTAssertTrue(preReady.bridge.showsPlay)
        preReady.mpv.simulateReady()
        preReady.mpv.answerOpening()
        preReady.mpv.answerLast()
        preReady.player.mpvPlaybackRestart()
        XCTAssertTrue(preReady.bridge.paused)
        XCTAssertTrue(preReady.bridge.showsPlay)

        let r = Rig()

        // While opening with play: true -> showsPlay == false.
        r.bridge.openPreview(Self.request(file: "/a.mkv", play: true, forcePause: false))
        XCTAssertTrue(r.player.isOpening)
        XCTAssertFalse(r.bridge.showsPlay)

        // Replace/queue forcePause: true while opening -> showsPlay == true and stays true after landing paused.
        r.bridge.openPreview(Self.request(file: "/a.mkv", play: true, forcePause: true))
        XCTAssertTrue(r.bridge.showsPlay)
        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        r.mpv.answerOpening(path: "/a.mkv", paused: false)
        r.mpv.answerLast() // sid
        r.mpv.answerLast() // sub-visibility
        r.mpv.answerLast() // seek
        r.player.mpvPlaybackRestart()
        XCTAssertFalse(r.player.isOpening)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertTrue(r.bridge.showsPlay)

        // Real vo-configured true -> false -> true transitions drive showing.
        r.player.mpvVoConfiguredChanged(true)
        await r.drainMainActor()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertTrue(r.bridge.showsPlay)

        r.player.mpvPauseChanged(false)
        await r.drainMainActor()
        XCTAssertFalse(r.bridge.paused)
        XCTAssertFalse(r.bridge.showsPlay)

        r.player.mpvVoConfiguredChanged(false)
        await r.drainMainActor()
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.showsPlay)

        r.player.mpvVoConfiguredChanged(true)
        await r.drainMainActor()
        XCTAssertTrue(r.bridge.showing)
        XCTAssertFalse(r.bridge.showsPlay)

        // When !hasFile, vo-configured and pause changes do not restore showing or unpause.
        r.bridge.closePreview()
        r.mpv.answerLast(value: .string("/a.mkv"))
        r.mpv.answerLast()
        r.player.mpvVoConfiguredChanged(false)
        r.player.mpvPauseChanged(true)
        await r.drainMainActor()
        r.player.mpvVoConfiguredChanged(true)
        r.player.mpvPauseChanged(false)
        await r.drainMainActor()
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)

        // Fake backend emitting mpvPauseChanged without vo-configured preserves bridge-driven showing.
        let fakeRig = Rig()
        fakeRig.bridge.openPreview(Self.request(file: "/a.mkv", play: false, forcePause: true))
        fakeRig.mpv.answerOpening()
        fakeRig.mpv.answerLast()
        fakeRig.player.mpvPlaybackRestart()
        XCTAssertTrue(fakeRig.bridge.showing)
        XCTAssertTrue(fakeRig.bridge.paused)
        XCTAssertFalse(fakeRig.player.isShowingVideo)

        fakeRig.player.mpvPauseChanged(false)
        await fakeRig.drainMainActor()
        XCTAssertTrue(fakeRig.bridge.showing)
        XCTAssertFalse(fakeRig.bridge.paused)
        XCTAssertFalse(fakeRig.bridge.showsPlay)

        fakeRig.player.mpvPauseChanged(true)
        await fakeRig.drainMainActor()
        XCTAssertTrue(fakeRig.bridge.showing)
        XCTAssertTrue(fakeRig.bridge.paused)
        XCTAssertTrue(fakeRig.bridge.showsPlay)
    }

    @MainActor
    func testLoadingFlagHysteresisAndRelease() async {
        let r = Rig()

        // Long open shows videoLoading only after 500 ms and hides 100 ms after completion.
        r.bridge.openPreview(Self.request(file: "/a.mkv"))
        await r.loadingClock.waitUntilScheduled()
        await r.loadingClock.advance(by: .milliseconds(499))
        XCTAssertFalse(r.bridge.videoLoading)

        await r.loadingClock.advance(by: .milliseconds(1))
        XCTAssertTrue(r.bridge.videoLoading)

        r.mpv.answerOpening()
        r.mpv.answerLast()
        r.player.mpvPlaybackRestart()
        XCTAssertTrue(r.bridge.showing)

        await r.loadingClock.waitUntilScheduled()
        await r.loadingClock.advance(by: .milliseconds(99))
        XCTAssertTrue(r.bridge.videoLoading)

        await r.loadingClock.advance(by: .milliseconds(1))
        XCTAssertFalse(r.bridge.videoLoading)

        // release() while loading clears hasFile/showing, releases player, stops observation, and hides loading.
        r.bridge.openPreview(Self.request(file: "/b.mkv"))
        await r.loadingClock.waitUntilScheduled()
        await r.loadingClock.advance(by: .milliseconds(500))
        XCTAssertTrue(r.bridge.videoLoading)

        r.bridge.release()
        XCTAssertFalse(r.bridge.hasFile)
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertTrue(r.bridge.showsPlay)
        XCTAssertFalse(r.player.isOpening)
        XCTAssertEqual(r.mpv.stopCount, 1)

        await r.loadingClock.waitUntilScheduled()
        await r.loadingClock.advance(by: .milliseconds(100))
        XCTAssertFalse(r.bridge.videoLoading)

        // Observation is stopped after release().
        r.player.mpvVoConfiguredChanged(true)
        r.player.mpvPauseChanged(false)
        await r.drainMainActor()
        XCTAssertFalse(r.bridge.showing)
        XCTAssertTrue(r.bridge.paused)
        XCTAssertFalse(r.bridge.hasFile)

        // Initializing with an already-opening player starts loading, release() before 500 ms cancels it,
        // and releasing the last reference tears down cleanly via isolated deinit without retain cycles.
        weak var weakBridge: ToolVideoBridge?
        do {
            let loadingClock2 = ManualClock()
            let player2 = PlayerPort(clock: ManualClock(), onReport: { _ in })
            player2.run(
                toolPreviewOpen(
                    file: "/c.mkv",
                    atMs: 0,
                    exactFrame: true,
                    sid: nil,
                    aid: nil,
                    play: false,
                    forcePause: true,
                    sameFile: false
                )
            )
            let bridge2 = ToolVideoBridge(player: player2, loadingClock: loadingClock2)
            weakBridge = bridge2
            await loadingClock2.waitUntilScheduled()
            await loadingClock2.advance(by: .milliseconds(250))
            XCTAssertFalse(bridge2.videoLoading)
            bridge2.release()
            await loadingClock2.advance(by: .milliseconds(500))
            XCTAssertFalse(bridge2.videoLoading)
        }
        XCTAssertNil(weakBridge)
    }
}
