import Foundation
import Observation
import os
import XCTest
@testable import SubcheckCore

final class PlayerPortTests: XCTestCase {
    private static let testOptions = [
        FileOption(name: "hr-seek", value: "yes"),
        FileOption(name: "rebase-start-time", value: "no"),
    ]

    private static let customOptions = [
        FileOption(name: "title", value: "t"),
        FileOption(name: "osd-level", value: "1"),
    ]

    private static let firstWithNoFile = ["get path", "set pause yes"]
    private static let firstWithAFile = ["get path", "get pause", "set pause yes"]

    // MARK: - Test Rig & Formatting

    @MainActor
    private final class Rig {
        let clock: TestClock
        let port: PlayerPort
        let mpv: FakeMpvBackend
        var reports: [String] = []
        var shown: [String] = []

        init(
            settle: Duration = .seconds(1),
            answer: Duration = .seconds(2),
            ready: Duration = .seconds(10)
        ) {
            let clock = TestClock()
            self.clock = clock
            self.mpv = FakeMpvBackend()
            var reportCapture: [String] = []
            var shownCapture: [String] = []
            self.port = PlayerPort(
                settle: settle,
                answer: answer,
                ready: ready,
                clock: clock,
                onShows: { file in shownCapture.append(file) },
                onReport: { report in reportCapture.append(PlayerPortTests.describe(report)) }
            )
            // Rebind callbacks to self now that self is initialized.
            _ = (reportCapture, shownCapture)
            self.port.onShows = { [weak self] file in
                self?.shown.append(file)
            }
            self.port.onReport = { [weak self] report in
                self?.reports.append(PlayerPortTests.describe(report))
            }
            clock.armed = { [weak port] in port?.armedTimers ?? 0 }
            self.port.attach(mpv)
        }

        func loaded(file: String = "/m/a.mkv") {
            mpv.simulateReady()
            port.run(PlayerPortTests.openCmd(file, at: 0, sid: nil))
            mpv.answerOpening()
            mpv.answerLast()
            port.mpvPlaybackRestart()
            reports.removeAll()
        }
    }

    private static func openCmd(
        _ file: String,
        at startUs: Int64,
        sid: UInt64?,
        aid: UInt64? = nil,
        how: How = .load,
        options: [FileOption] = testOptions,
        play: Bool = false,
        forcePause: Bool = false
    ) -> PlayerCommand {
        .open(
            moment: Moment(file: file, startUs: startUs, sid: sid, aid: aid),
            how: how,
            options: options,
            play: play,
            forcePause: forcePause
        )
    }

    private static func seekCmd(_ by: Int32) -> PlayerCommand {
        .playback(.seek(by))
    }

    private static func loadOf(
        _ file: String,
        start: String,
        sid: String? = nil,
        aid: String? = nil,
        options: String = "hr-seek=yes,rebase-start-time=no",
        paused: Bool = true
    ) -> String {
        let sidPart = sid.map { ",sid=\($0)" } ?? ""
        let aidPart = aid.map { ",aid=\($0)" } ?? ""
        let pausePart = paused ? "yes" : "no"
        return "loadfile \(file) replace -1 start=\(start)\(sidPart)\(aidPart),sub-visibility=yes,\(options),pause=\(pausePart)"
    }

    private static func describe(_ error: PlayerError) -> String {
        switch error {
        case .notOpen: "not open"
        case .noFile: "no file"
        case .stillOpening: "still opening"
        case let .couldNotOpen(file): "could not open \(file)"
        case .noAnswer: "no answer"
        case .hungUp: "hung up"
        case .noVideo: "no video"
        case let .mpv(text): "mpv: \(text)"
        case let .failed(text): text
        }
    }

    private static func describe(_ report: PlayerReport) -> String {
        switch report {
        case let .opened(paused):
            "opened \(paused ? "paused" : "playing")"
        case let .openFailed(error):
            "open failed: \(describe(error))"
        case let .played(state):
            "played \(state.paused ? "paused" : "playing") \(state.atMs)"
        case let .playFailed(error):
            "play failed: \(describe(error))"
        case let .closed(error):
            if let error { "closed: \(describe(error))" } else { "closed" }
        case let .failed(error):
            "failed: \(describe(error))"
        }
    }

    // MARK: - Required Matrix Tests

    @MainActor
    func testPreReadyCoalescesOpenAndFoldsFlipPlay() async {
        // 1. Two Open commands + Playback.pause before mpvReady():
        //    only newest Open runs with folded.play = newer.play || (older.play != flipPlay),
        //    landsPlaying() tracks expected state, seeks while pre-ready report .playFailed(.stillOpening).
        do {
            let r = Rig()
            XCTAssertFalse(r.port.isOpening)
            XCTAssertNil(r.port.landsPlaying())

            // Pre-ready seek/pause with no waiting Open report .noFile
            r.port.run(Self.seekCmd(5))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.reports, ["play failed: no file", "play failed: no file"])
            r.reports.removeAll()

            // First Open (play: false)
            r.port.run(Self.openCmd("/m/a.mkv", at: 1_000_000, sid: 1, play: false))
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), false)

            // Playback.pause flips flipPlay -> true; seek/steps report .stillOpening
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(Self.seekCmd(5))
            r.port.run(.playback(.nextFrame))
            r.port.run(.playback(.previousFrame))
            XCTAssertEqual(
                r.reports,
                [
                    "play failed: still opening",
                    "play failed: still opening",
                    "play failed: still opening",
                ]
            )
            r.reports.removeAll()

            // Second Open (play: false) folds older.play(false) != flipPlay(true) -> true
            r.port.run(Self.openCmd("/m/b.mkv", at: 2_004_500, sid: 2, options: Self.customOptions, play: false))
            XCTAssertEqual(r.mpv.requests.count, 0)
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), true)

            r.mpv.simulateReady()
            XCTAssertEqual(r.mpv.answerOpening(), Self.firstWithNoFile)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/b.mkv", start: "0:00:02.004500", sid: "2", options: "title=t,osd-level=1", paused: false)
            )
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened playing"])
            XCTAssertFalse(r.port.isOpening)
            XCTAssertNil(r.port.landsPlaying())
        }

        // 2. Two Spaces undo each other before a newer Open
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false))
            r.port.run(.playback(.pause))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        // 3. Waiting Open that says play: true -> Space flips to paused; newer Open keeps older's play: true
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: true))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/a.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: true))
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: false))
        }

        // 4. Newer Open with play: true still plays even if older had flipped or not
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: true))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.port.run(Self.openCmd("/m/c.mkv", at: 0, sid: nil, play: true))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/c.mkv", start: "0:00:00.000000", paused: false))
        }

        // 5. Close drops waiting Open and forgets flipPlay; Close with nothing waiting reports .notOpen
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            r.port.run(.playback(.pause))
            r.port.run(.close)
            XCTAssertFalse(r.port.isOpening)
            XCTAssertNil(r.port.landsPlaying())
            r.port.run(.close)
            XCTAssertEqual(r.reports, ["closed", "closed: not open"])
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
        }

        // 6. Ready timeout and release both forget flipPlay
        do {
            let r = Rig(ready: .milliseconds(300))
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            r.port.run(.playback(.pause))
            await r.clock.advance(by: .milliseconds(300))
            XCTAssertEqual(r.reports, ["open failed: no video"])
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
        }

        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            r.port.run(.playback(.pause))
            r.port.release()
            XCTAssertFalse(r.port.isOpening)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
            XCTAssertEqual(r.reports, [])
        }
        // 7. Negative and multi-hour startUs clamps/formats cleanly
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/neg.mkv", at: -500, sid: nil))
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/neg.mkv", start: "0:00:00.000000"))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()

            r.port.run(Self.openCmd("/m/long.mkv", at: 3_723_004_005, sid: nil))
            r.mpv.answerOpening(path: "/m/neg.mkv")
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/long.mkv", start: "1:02:03.004005"))
        }
    }

    @MainActor
    func testSeekFastPathAndFallbackToLoad() async {
        // 1. How.seek on same path sends sid + sub-visibility=yes + seek H:MM:SS.uuuuuu absolute+exact
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: 3, how: .seek))
            XCTAssertEqual(r.mpv.answerOpening(path: "/m/a.mkv", paused: true), Self.firstWithAFile)
            XCTAssertEqual(r.mpv.last, "set sid 3")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "seek 0:00:05.000000 absolute+exact")
            r.mpv.answerLast()
            let countBeforeRestart = r.mpv.requests.count
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertEqual(r.mpv.requests.count, countBeforeRestart)
            XCTAssertEqual(r.shown, ["/m/a.mkv"])
            XCTAssertEqual(r.mpv.pauseRefreshCount, 1)
            XCTAssertTrue(r.port.isPaused)
        }

        // 2. Playing mpv sought in same file unpauses only after seek lands; refused unpause stays paused
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: nil, how: .seek))
            XCTAssertEqual(r.mpv.answerOpening(path: "/m/a.mkv", paused: false), Self.firstWithAFile)
            XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "seek 0:00:05.000000 absolute+exact")
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.mpv.last, "set pause no")
            XCTAssertEqual(r.reports, [])
            r.mpv.answerLast()
            XCTAssertEqual(r.reports, ["opened playing"])
            XCTAssertFalse(r.port.isPaused)

            // Play flag forces unpause even when mpv was paused; refused unpause reports paused
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/a.mkv", at: 1_000_000, sid: nil, how: .seek, play: true))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: true)
            r.mpv.answerLast() // sub-visibility
            r.mpv.answerLast() // seek
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.mpv.last, "set pause no")
            r.mpv.answerLast(error: "unknown error")
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertTrue(r.port.isPaused)
        }

        // 3. Refused seek falls back to loadfile ... hr-seek=yes,rebase-start-time=no,pause=yes|no
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: 3, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: false)
            XCTAssertEqual(r.mpv.last, "set sid 3")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "seek 0:00:05.000000 absolute+exact")
            r.mpv.answerLast(error: FakeMpvBackend.refusedError)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/a.mkv", start: "0:00:05.000000", sid: "3", paused: false)
            )
            r.mpv.answerLast()
            r.port.mpvEndFile(.stopped)
            XCTAssertEqual(r.reports, [])
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened playing"])
        }

        // 4. Refused sid or sub-visibility also falls back to loadfile (paused when mpv paused)
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: 3, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: true)
            XCTAssertEqual(r.mpv.last, "set sid 3")
            r.mpv.answerLast(error: FakeMpvBackend.refusedError)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/a.mkv", start: "0:00:05.000000", sid: "3", paused: true)
            )
            r.mpv.answerLast()
            r.port.mpvEndFile(.error)
            XCTAssertEqual(r.reports, ["open failed: could not open /m/a.mkv"])
        }

        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: true)
            XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
            r.mpv.answerLast(error: FakeMpvBackend.refusedError)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/a.mkv", start: "0:00:00.000000", paused: true)
            )
        }

        // 5. Different path, unavailable path, refused path, or How.load on same path -> loads directly
        do {
            let r = Rig()
            r.mpv.simulateReady()
            let cases: [(How, String?)] = [
                (.seek, "/m/b.mkv"),
                (.load, "/m/a.mkv"),
                (.seek, nil),
            ]
            for (how, openPath) in cases {
                r.reports.removeAll()
                r.port.run(Self.openCmd("/m/a.mkv", at: 62_504_500, sid: 2, how: how))
                r.mpv.answerOpening(path: openPath, paused: true)
                XCTAssertEqual(
                    r.mpv.last,
                    Self.loadOf("/m/a.mkv", start: "0:01:02.504500", sid: "2", paused: true)
                )
                r.mpv.answerLast()
                r.port.mpvPlaybackRestart()
                XCTAssertEqual(r.reports, ["opened paused"])
            }

            // Refused read of path counts as no file open -> skips get pause and loads
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, how: .seek))
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.answerLast(error: "unknown error")
            XCTAssertEqual(r.mpv.last, "set pause yes")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/a.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])

            // Failed read of pause or non-bool pause counts as paused
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            XCTAssertEqual(r.mpv.last, "get pause")
            r.mpv.answerLast(error: "unknown error")
            r.mpv.answerLast() // set pause yes
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])

            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/c.mkv", at: 0, sid: nil))
            r.mpv.answerLast(value: .string("/m/b.mkv"))
            r.mpv.answerLast(value: nil)
            r.mpv.answerLast() // set pause yes
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/c.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        // 6. Refused `set pause yes` fails Open rather than falling back to loadfile
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, how: .seek))
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            r.mpv.answerLast(value: .bool(true))
            XCTAssertEqual(r.mpv.last, "set pause yes")
            r.mpv.answerLast(error: "unknown error")
            XCTAssertEqual(r.reports, ["open failed: mpv: unknown error"])
            XCTAssertEqual(r.mpv.requests.count, 3)
        }
    }

    @MainActor
    func testLateLoadTrackingAndPauseDuringLateLoad() async {
        // 1. 1s settle expiry during loadfile reports .opened(paused: !resume) while keeping isOpening == true;
        //    Playback.pause cycles pause and updates lateResumes; Playback.seek reports .stillOpening;
        //    subsequent mpvPlaybackRestart() clears isOpening, calls refreshPauseObserve(), and fires onShows;
        //    EndReason.stopped is ignored while EndReason.error reports .failed(.couldNotOpen).
        do {
            let r = Rig(settle: .seconds(1))
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false))
            r.mpv.answerOpening()
            r.mpv.answerLast() // loadfile answered

            await r.clock.advance(by: .milliseconds(999))
            XCTAssertEqual(r.reports, [])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.shown, [])

            await r.clock.advance(by: .milliseconds(1))
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), false)
            XCTAssertEqual(r.shown, [])

            // EndReason.stopped (replaced file) is ignored during late load
            r.port.mpvEndFile(.stopped)
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.reports, ["opened paused"])

            // Playback.pause while still opening (time-pos unavailable, path present) cycles pause and updates lateResumes
            r.reports.removeAll()
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            XCTAssertEqual(r.mpv.last, "get time-pos")
            r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            XCTAssertEqual(r.mpv.last, "cycle pause")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "get pause")
            r.mpv.answerLast(value: .bool(false))
            XCTAssertEqual(r.reports, ["opened playing"])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), true)

            // Playback.seek while opening reports .playFailed(.stillOpening)
            r.port.run(Self.seekCmd(5))
            XCTAssertEqual(r.mpv.last, "get time-pos")
            r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            XCTAssertEqual(r.reports, ["opened playing", "play failed: still opening"])

            // Playback.pause when time-pos is now available reports .played and still updates lateResumes
            r.reports.removeAll()
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.answerLast(value: .double(1.0)) // get time-pos
            r.mpv.answerLast() // cycle pause
            r.mpv.answerLast(value: .bool(true)) // get pause
            r.mpv.answerLast(value: .double(1.0)) // get time-pos
            XCTAssertEqual(r.reports, ["played paused 1000"])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), false)

            // Refused cycle pause does not update lateResumes
            r.reports.removeAll()
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.mpv.answerLast(value: .double(1.0)) // get time-pos
            r.mpv.answerLast(error: FakeMpvBackend.refusedError) // cycle pause refused
            XCTAssertEqual(r.reports, ["play failed: mpv: \(FakeMpvBackend.refusedError)"])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(r.port.landsPlaying(), false)

            // Subsequent mpvPlaybackRestart() clears isOpening, calls refreshPauseObserve(), updates isPaused, emits onShows
            let refreshesBefore = r.mpv.pauseRefreshCount
            r.port.mpvPlaybackRestart()
            XCTAssertFalse(r.port.isOpening)
            XCTAssertNil(r.port.landsPlaying())
            XCTAssertEqual(r.mpv.pauseRefreshCount, refreshesBefore + 1)
            XCTAssertTrue(r.port.isPaused)
            XCTAssertEqual(r.shown, ["/m/a.mkv"])

            // Late error after restart is ignored
            r.reports.removeAll()
            r.port.mpvEndFile(.error)
            XCTAssertEqual(r.reports, [])
        }

        // 2. EndReason.error during late load reports .failed(.couldNotOpen) and clears isOpening synchronously during callback
        do {
            let r = Rig(settle: .milliseconds(100))
            var openingAtReport: Bool?
            r.port.onReport = { report in
                openingAtReport = r.port.isOpening
                r.reports.append(Self.describe(report))
            }
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/c.mkv", at: 0, sid: nil))
            r.mpv.answerOpening()
            r.mpv.answerLast()
            await r.clock.advance(by: .milliseconds(100))
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertTrue(r.port.isOpening)

            r.port.mpvEndFile(.stopped)
            XCTAssertTrue(r.port.isOpening)

            r.port.mpvEndFile(.error)
            XCTAssertEqual(r.reports, ["opened paused", "failed: could not open /m/c.mkv"])
            XCTAssertEqual(openingAtReport, false)
            XCTAssertFalse(r.port.isOpening)
            XCTAssertNil(r.port.landsPlaying())

            // Subsequent error is ignored
            r.port.mpvEndFile(.error)
            XCTAssertEqual(r.reports.count, 2)
        }

        // 3. EndReason.eof during late load clears isOpening with no report; new loadfile or Close abandons late
        do {
            let r = Rig(settle: .milliseconds(100))
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/d.mkv", at: 0, sid: nil))
            r.mpv.answerOpening()
            r.mpv.answerLast()
            await r.clock.advance(by: .milliseconds(100))
            XCTAssertTrue(r.port.isOpening)
            r.port.mpvEndFile(.eof)
            XCTAssertFalse(r.port.isOpening)
            XCTAssertEqual(r.reports, ["opened paused"])

            // New Open's loadfile replaces late load before its answer
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/e.mkv", at: 0, sid: nil))
            r.mpv.answerOpening()
            r.mpv.answerLast()
            await r.clock.advance(by: .milliseconds(100))
            r.port.run(Self.openCmd("/m/f.mkv", at: 0, sid: nil))
            r.mpv.answerOpening(path: "/m/e.mkv")
            XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /m/f.mkv"))
            r.port.mpvEndFile(.error) // belongs to /m/f.mkv? Wait: /m/f.mkv loadfile hasn't answered yet -> ignored!
            XCTAssertEqual(r.reports, ["opened paused"])
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()

            // Close clears late immediately even before stop answers
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/g.mkv", at: 0, sid: nil))
            r.mpv.answerOpening(path: "/m/f.mkv")
            r.mpv.answerLast()
            await r.clock.advance(by: .milliseconds(100))
            XCTAssertTrue(r.port.isOpening)
            r.port.run(.close)
            XCTAssertFalse(r.port.isOpening)
            r.mpv.answerLast(value: .string("/m/g.mkv"))
            XCTAssertEqual(r.mpv.last, "stop")
            r.port.mpvEndFile(.error)
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        // 4. Reload after seek refusal ignores restart before loadfile answer, and EndReason.eof while settling ends open
        do {
            let r = Rig(settle: .milliseconds(100))
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            r.mpv.answerOpening()
            r.mpv.answerLast()
            await r.clock.advance(by: .milliseconds(100))
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv")
            r.mpv.answerLast() // sub-visibility
            r.mpv.answerLast(error: FakeMpvBackend.refusedError) // seek refused -> loadfile
            XCTAssertTrue(r.mpv.last.hasPrefix("loadfile /m/a.mkv"))
            r.port.mpvPlaybackRestart() // pre-answer restart belongs to earlier late load
            XCTAssertEqual(r.reports, ["opened paused"])
            r.mpv.answerLast() // loadfile answered
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused", "opened paused"])

            // EndReason.eof while settling ends the Open and emits onShows
            r.reports.removeAll()
            r.shown.removeAll()
            r.port.run(Self.openCmd("/m/h.mkv", at: 0, sid: nil))
            r.mpv.answerOpening(path: "/m/a.mkv")
            r.mpv.answerLast()
            r.port.mpvEndFile(.stopped)
            XCTAssertTrue(r.port.isOpening)
            r.port.mpvEndFile(.eof)
            XCTAssertFalse(r.port.isOpening)
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertEqual(r.shown, ["/m/h.mkv"])
        }
    }

    @MainActor
    func testFrameStepLandsOnTimePosAndBackStepOnRestart() async {
        // 1. frame-step lands on mpvTimePosChanged (ignoring restart and nil time-pos);
        //    frame-back-step lands on mpvPlaybackRestart (ignoring time-pos);
        //    seek lands on mpvPlaybackRestart (ignoring pre-answer restart and time-pos).
        let r = Rig(settle: .milliseconds(300))
        r.loaded()

        // frame-step
        r.port.run(.playback(.nextFrame))
        XCTAssertEqual(r.mpv.last, "get time-pos")
        r.mpv.answerLast(value: .double(1.0))
        XCTAssertEqual(r.mpv.last, "frame-step")
        r.mpv.answerLast()
        r.port.mpvPlaybackRestart() // ignored for frame-step
        r.port.mpvTimePosChanged(nil) // missing time-pos is no landing
        XCTAssertEqual(r.mpv.last, "frame-step")
        r.port.mpvTimePosChanged(2.5)
        XCTAssertEqual(r.port.clockText, "0:00:02.500")
        XCTAssertEqual(r.mpv.last, "get pause")
        r.mpv.answerLast(value: .bool(false))
        r.mpv.answerLast(value: .double(2.5))
        XCTAssertEqual(r.reports, ["played playing 2500"])

        // frame-back-step
        r.reports.removeAll()
        r.port.run(.playback(.previousFrame))
        r.mpv.answerLast(value: .double(2.5))
        XCTAssertEqual(r.mpv.last, "frame-back-step")
        r.mpv.answerLast()
        r.port.mpvTimePosChanged(2.4) // ignored for frame-back-step
        XCTAssertEqual(r.mpv.last, "frame-back-step")
        r.port.mpvPlaybackRestart()
        XCTAssertEqual(r.mpv.last, "get pause")
        r.mpv.answerLast(value: .bool(true))
        r.mpv.answerLast(value: .double(2.4166))
        XCTAssertEqual(r.reports, ["played paused 2417"])

        // relative seek ignores restart before answer and time-pos after answer
        r.reports.removeAll()
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(value: .double(10.0))
        XCTAssertEqual(r.mpv.last, "seek 5 relative+exact")
        r.port.mpvPlaybackRestart() // before answer -> ignored
        r.port.mpvTimePosChanged(10.0)
        XCTAssertEqual(r.mpv.last, "seek 5 relative+exact")
        r.mpv.answerLast()
        r.port.mpvTimePosChanged(12.0) // ignored for seek
        XCTAssertEqual(r.mpv.last, "seek 5 relative+exact")
        r.port.mpvPlaybackRestart()
        r.mpv.answerLast(value: .bool(true))
        r.mpv.answerLast(value: .double(15.0004))
        XCTAssertEqual(r.reports, ["played paused 15000"])

        // Move settle timeout fallback if mpv says nothing
        r.reports.removeAll()
        r.port.run(Self.seekCmd(-1))
        r.mpv.answerLast(value: .double(15.0))
        XCTAssertEqual(r.mpv.last, "seek -1 relative+exact")
        r.mpv.answerLast()
        await r.clock.advance(by: .milliseconds(299))
        XCTAssertEqual(r.mpv.last, "seek -1 relative+exact")
        await r.clock.advance(by: .milliseconds(1))
        XCTAssertEqual(r.mpv.last, "get pause")
        r.mpv.answerLast(value: .bool(false))
        r.mpv.answerLast(value: .double(14.0))
        XCTAssertEqual(r.reports, ["played playing 14000"])

        // Pause/vo-configured/held clock tracking
        r.port.mpvVoConfiguredChanged(true)
        XCTAssertTrue(r.port.isShowingVideo)
        r.port.mpvPauseChanged(false)
        XCTAssertFalse(r.port.isPaused)
        r.port.mpvTimePosChanged(65.125)
        XCTAssertEqual(r.port.clockText, "0:01:05.125")

        // Held clock survives time-pos=nil during an opening, then clears on openFailed
        r.port.run(Self.openCmd("/m/missing.mkv", at: 0, sid: nil))
        r.port.mpvTimePosChanged(nil)
        XCTAssertEqual(r.port.clockText, "0:01:05.125")
        r.mpv.answerOpening(path: "/m/a.mkv")
        r.mpv.answerLast()
        r.port.mpvEndFile(.error)
        XCTAssertEqual(r.port.clockText, "")

        // Close clears clockText and vo-configured false updates isShowingVideo
        r.port.mpvTimePosChanged(12.0)
        XCTAssertEqual(r.port.clockText, "0:00:12.000")
        r.port.run(.close)
        r.mpv.answerLast(value: .string("/m/a.mkv"))
        r.mpv.answerLast() // stop
        XCTAssertEqual(r.port.clockText, "")
        r.port.mpvVoConfiguredChanged(false)
        XCTAssertFalse(r.port.isShowingVideo)
    }

    @MainActor
    func testTimeouts() async {
        // 1. 2s answer timeout -> .playFailed(.noAnswer), .openFailed(.noAnswer), .closed(.noAnswer);
        //    stale reply after timeout is ignored and next queued command runs.
        do {
            let r = Rig(settle: .seconds(10), answer: .seconds(2))
            r.loaded()

            r.port.run(Self.seekCmd(5))
            let staleID = r.mpv.lastReplyID
            r.port.run(.close)

            await r.clock.advance(by: .milliseconds(1999))
            XCTAssertEqual(r.reports, [])
            await r.clock.advance(by: .milliseconds(1))
            XCTAssertEqual(r.reports, ["play failed: no answer"])
            XCTAssertEqual(r.mpv.last, "get path")

            // Stale answer for timed-out seek does not disturb close
            r.mpv.delegate?.mpvAnswered(replyID: staleID, error: nil, value: .double(1.0))
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            XCTAssertEqual(r.mpv.last, "stop")
            r.mpv.answerLast()
            XCTAssertEqual(r.reports, ["play failed: no answer", "closed"])

            // Open answer timeout -> .openFailed(.noAnswer)
            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            await r.clock.advance(by: .seconds(2))
            XCTAssertEqual(r.reports, ["open failed: no answer"])

            // Close answer timeout -> .closed(.noAnswer)
            r.reports.removeAll()
            r.port.run(.close)
            await r.clock.advance(by: .seconds(2))
            XCTAssertEqual(r.reports, ["closed: no answer"])
        }

        // 2. 10s ready timeout -> .openFailed(.noVideo); newer Open resets the 10s timer
        do {
            let r = Rig(ready: .seconds(10))
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            await r.clock.advance(by: .seconds(4))
            XCTAssertEqual(r.reports, [])

            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            await r.clock.advance(by: .seconds(9))
            XCTAssertEqual(r.reports, [])
            XCTAssertTrue(r.port.isOpening)

            await r.clock.advance(by: .seconds(1))
            XCTAssertEqual(r.reports, ["open failed: no video"])
            XCTAssertFalse(r.port.isOpening)

            // Subsequent ready fires no orphaned Open
            r.mpv.simulateReady()
            XCTAssertEqual(r.mpv.requests.count, 0)
        }

        // 3. Default ContinuousClock initializer works with short real durations
        do {
            var reports: [PlayerReport] = []
            let port = PlayerPort(
                settle: .milliseconds(20),
                answer: .milliseconds(20),
                ready: .milliseconds(20),
                onReport: { reports.append($0) }
            )
            let mpv = FakeMpvBackend()
            port.attach(mpv)
            port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
            let deadline = ContinuousClock.now + .seconds(2)
            while reports.isEmpty && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertEqual(reports, [.openFailed(error: .noVideo)])
        }
    }

    @MainActor
    func testWhenFileEndsAndDetachRequeue() async {
        // 1. whenFileEnds resolves immediately with true when no backend or not ready
        do {
            let unattached = PlayerPort(onReport: { _ in })
            var endedResults: [Bool] = []
            unattached.whenFileEnds(within: .seconds(10)) { endedResults.append($0) }
            XCTAssertEqual(endedResults, [true])

            let r = Rig()
            r.port.release()
            r.port.whenFileEnds(within: .seconds(10)) { endedResults.append($0) }
            XCTAssertEqual(endedResults, [true, true])
            XCTAssertEqual(r.mpv.requests.count, 0)
        }

        // 2. whenFileEnds resolves immediately after path answers property unavailable
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.release()
            XCTAssertEqual(r.mpv.stopCount, 1)
            var endedResults: [Bool] = []
            r.port.whenFileEnds(within: .seconds(10)) { endedResults.append($0) }
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.serve()
            XCTAssertEqual(endedResults, [true])
        }

        // 3. whenFileEnds ignores mpvEndFile before path answer, resolves on mpvEndFile after path answer
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.release()
            var endedResults: [Bool] = []
            r.port.whenFileEnds(within: .seconds(10)) { endedResults.append($0) }
            r.port.mpvEndFile(.stopped) // earlier file's end before path answered
            XCTAssertEqual(endedResults, [])
            r.mpv.answerLast(value: .string("/m/a.mkv"))
            XCTAssertEqual(endedResults, [])
            r.port.mpvEndFile(.stopped)
            XCTAssertEqual(endedResults, [true])
            r.port.mpvEndFile(.error) // second end ignored
            XCTAssertEqual(endedResults, [true])
        }

        // 4. whenFileEnds returns false on timeout, drops late read answer, and re-queries on subsequent call
        do {
            let r = Rig()
            r.mpv.holds = .stuck
            r.mpv.simulateReady()
            r.port.release()
            var endedResults: [Bool] = []
            r.port.whenFileEnds(within: .milliseconds(300)) { endedResults.append($0) }
            r.mpv.serve() // answers get path with /m/a.mkv, stuck
            await r.clock.advance(by: .milliseconds(300))
            XCTAssertEqual(endedResults, [false])

            // Second wait re-reads path and finishes once share answers
            r.port.whenFileEnds(within: .seconds(10)) { endedResults.append($0) }
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.serve()
            XCTAssertEqual(endedResults, [false])
            r.mpv.shareAnswers()
            XCTAssertEqual(endedResults, [false, true])
        }

        // 5. whenFileEnds drops read answered after timeout and waits on non-unavailable read errors
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.release()
            var endedResults: [Bool] = []
            r.port.whenFileEnds(within: .milliseconds(300)) { endedResults.append($0) }
            let pathReplyID = r.mpv.lastReplyID
            await r.clock.advance(by: .milliseconds(300))
            XCTAssertEqual(endedResults, [false])
            r.mpv.delegate?.mpvAnswered(replyID: pathReplyID, error: FakeMpvBackend.unavailableError, value: nil)
            XCTAssertEqual(endedResults, [false])

            let q = Rig()
            q.mpv.simulateReady()
            q.port.release()
            var qResults: [Bool] = []
            q.port.whenFileEnds(within: .seconds(10)) { qResults.append($0) }
            q.mpv.answerLast(error: "error accessing property")
            XCTAssertEqual(qResults, [])
            q.port.mpvEndFile(.stopped)
            XCTAssertEqual(qResults, [true])
        }

        // 6. detach/attach requeues Open and fails queued Playback; detach ignores non-attached backend
        do {
            let r = Rig(settle: .milliseconds(300), answer: .milliseconds(300))
            r.loaded()

            let openingChanges = OSAllocatedUnfairLock(initialState: 0)
            withObservationTracking {
                _ = r.port.isOpening
            } onChange: {
                openingChanges.withLock { $0 += 1 }
            }

            let unrelated = FakeMpvBackend()
            r.port.detach(unrelated) // ignored

            r.port.run(Self.seekCmd(5))
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            r.mpv.answerLast(value: .double(1.0))
            XCTAssertEqual(r.mpv.last, "seek 5 relative+exact")
            XCTAssertEqual(openingChanges.withLock { $0 }, 1) // became true

            withObservationTracking {
                _ = r.port.isOpening
            } onChange: {
                openingChanges.withLock { $0 += 1 }
            }

            // Attaching same backend is a no-op
            r.port.attach(r.mpv)
            XCTAssertEqual(r.reports, [])

            // Attaching a new backend fails busy seek with .noFile and requeues Open to waiting
            let other = FakeMpvBackend()
            r.port.attach(other)
            XCTAssertEqual(r.reports, ["play failed: no file"])
            XCTAssertTrue(r.port.isOpening)
            XCTAssertEqual(openingChanges.withLock { $0 }, 1) // stayed opening continuously

            // Old backend answers/restarts/timeouts do nothing
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            await r.clock.advance(by: .milliseconds(400))
            XCTAssertEqual(r.reports, ["play failed: no file"])
            XCTAssertEqual(other.requests.count, 0)

            // New backend becomes ready and runs requeued Open
            other.simulateReady()
            XCTAssertEqual(other.answerOpening(), Self.firstWithNoFile)
            XCTAssertEqual(other.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000"))

            // Queued Space behind Open is failed as .stillOpening on attach (not kept as flipPlay)
            let spaced = Rig()
            spaced.loaded()
            spaced.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil))
            spaced.port.run(.playback(.pause))
            let another = FakeMpvBackend()
            spaced.port.attach(another)
            XCTAssertEqual(spaced.reports, ["play failed: still opening"])
            another.simulateReady()
            another.answerOpening()
            XCTAssertEqual(another.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))

            // Detaching current backend during settling cancels settle timer and fails command
            let det = Rig(settle: .milliseconds(300), answer: .milliseconds(300))
            det.loaded()
            det.port.run(Self.seekCmd(5))
            det.mpv.answerLast(value: .double(1.0))
            det.mpv.answerLast() // settling now
            let sentBeforeDetach = det.mpv.requests.count
            det.port.detach(det.mpv)
            await det.clock.advance(by: .milliseconds(400))
            det.port.mpvPlaybackRestart()
            det.port.mpvTimePosChanged(5.0)
            XCTAssertEqual(det.mpv.requests.count, sentBeforeDetach)
            XCTAssertEqual(det.reports, ["play failed: no file"])
        }

        // 7. Attaching an already-ready backend promotes waiting Open immediately
        do {
            let port = PlayerPort(clock: TestClock(), onReport: { _ in })
            port.run(Self.openCmd("/m/ready.mkv", at: 0, sid: nil))
            port.run(.playback(.pause))
            let readyBackend = FakeMpvBackend()
            readyBackend.isReady = true
            port.attach(readyBackend)
            XCTAssertEqual(readyBackend.answerOpening(), Self.firstWithNoFile)
            XCTAssertEqual(readyBackend.last, Self.loadOf("/m/ready.mkv", start: "0:00:00.000000", paused: false))
        }
    }

    @MainActor
    func testLandsPlayingPredictionAndObservation() async {
        let r = Rig(settle: .milliseconds(100))
        let landingChanges = OSAllocatedUnfairLock(initialState: 0)

        r.loaded()
        XCTAssertNil(r.port.landsPlaying())

        // Busy Open reading mpv=playing, queued Space + Open + Close behind it
        withObservationTracking {
            _ = r.port.landsPlaying()
        } onChange: {
            landingChanges.withLock { $0 += 1 }
        }
        r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false))
        XCTAssertEqual(r.port.landsPlaying(), false)
        XCTAssertEqual(landingChanges.withLock { $0 }, 1)

        withObservationTracking {
            _ = r.port.landsPlaying()
        } onChange: {
            landingChanges.withLock { $0 += 1 }
        }
        r.mpv.answerLast(value: .string("/m/a.mkv"))
        XCTAssertEqual(r.mpv.last, "get pause")
        r.mpv.answerLast(value: .bool(false)) // mpv playing -> resumes = true
        XCTAssertEqual(r.port.landsPlaying(), true)
        XCTAssertEqual(landingChanges.withLock { $0 }, 2)

        r.port.run(.playback(.pause))
        XCTAssertEqual(r.port.landsPlaying(), false)
        r.port.run(Self.seekCmd(5))
        XCTAssertEqual(r.port.landsPlaying(), false)
        r.port.run(Self.openCmd("/m/c.mkv", at: 0, sid: nil, play: false))
        XCTAssertEqual(r.port.landsPlaying(), false)
        r.port.run(.close)
        XCTAssertNil(r.port.landsPlaying())

        // Run through until closed
        r.mpv.answerLast() // set pause yes
        r.mpv.answerLast() // loadfile b
        r.port.mpvPlaybackRestart()
        // Now pause runs
        r.mpv.answerLast(value: .double(0.0)) // get time-pos
        r.mpv.answerLast() // cycle pause
        r.mpv.answerLast(value: .bool(true)) // get pause
        r.mpv.answerLast(value: .double(0.0)) // get time-pos
        // Now seek(5) runs
        r.mpv.answerLast(value: .double(0.0)) // get time-pos
        r.mpv.answerLast() // seek 5 relative+exact
        r.port.mpvPlaybackRestart()
        r.mpv.answerLast(value: .bool(true)) // get pause
        r.mpv.answerLast(value: .int(5)) // get time-pos (int payload)
        // Now open c runs
        r.mpv.answerOpening(path: "/m/b.mkv", paused: true)
        r.mpv.answerLast() // loadfile c
        r.port.mpvPlaybackRestart()
        // Now close runs
        r.mpv.answerLast(value: .string("/m/c.mkv"))
        r.mpv.answerLast() // stop
        XCTAssertEqual(
            r.reports,
            ["opened playing", "played paused 0", "played paused 5000", "opened paused", "closed"]
        )
        XCTAssertFalse(r.port.isOpening)
        XCTAssertNil(r.port.landsPlaying())
    }

    @MainActor
    func testSerializationAndMpvErrors() async {
        let r = Rig()
        r.loaded()

        // Commands serialize strictly one at a time
        r.port.run(Self.seekCmd(5))
        r.port.run(.close)
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast()
        XCTAssertEqual(r.mpv.last, "seek 5 relative+exact")
        r.port.mpvPlaybackRestart()
        r.mpv.answerLast(value: .bool(false))
        r.mpv.answerLast(value: .double(6.0))
        XCTAssertEqual(r.mpv.last, "get path")
        r.mpv.answerLast(value: .string("/m/a.mkv"))
        XCTAssertEqual(r.mpv.last, "stop")
        r.mpv.answerLast()
        XCTAssertEqual(r.reports, ["played playing 6000", "closed"])

        // Ready playback with no file open reports .noFile
        r.reports.removeAll()
        r.port.run(.close)
        r.mpv.answerLast(value: .string("/m/a.mkv"))
        r.mpv.answerLast()
        r.reports.removeAll()
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // time-pos unavailable
        XCTAssertEqual(r.mpv.last, "get path")
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // path unavailable -> noFile
        XCTAssertEqual(r.reports, ["play failed: no file"])

        // Error reporting matrix across open, playback, and close
        r.reports.removeAll()
        r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // path unavailable
        r.mpv.answerLast(error: "unknown error") // set pause yes error
        r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil))
        r.mpv.answerOpening()
        r.mpv.answerLast(error: "loading failed") // loadfile error
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(error: "unknown error") // get time-pos error
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
        r.mpv.answerLast(error: "unknown error") // get path error
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast(error: FakeMpvBackend.refusedError) // seek error
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast()
        r.port.mpvPlaybackRestart()
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // where: get pause error
        r.port.run(Self.seekCmd(5))
        r.mpv.answerLast(value: .double(1.0))
        r.mpv.answerLast()
        r.port.mpvPlaybackRestart()
        r.mpv.answerLast(value: .bool(true))
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // where: get time-pos error
        r.port.run(.close)
        r.mpv.answerLast(error: FakeMpvBackend.unavailableError) // path unavailable -> not open
        r.mpv.answerLast() // stop
        r.port.run(.close)
        r.mpv.answerLast(value: .string("/m/a.mkv"))
        r.mpv.answerLast(error: "unknown error") // stop error

        XCTAssertEqual(
            r.reports,
            [
                "open failed: mpv: unknown error",
                "open failed: mpv: loading failed",
                "play failed: mpv: unknown error",
                "play failed: mpv: unknown error",
                "play failed: mpv: error running command",
                "play failed: mpv: property unavailable",
                "play failed: mpv: property unavailable",
                "closed: not open",
                "closed: mpv: unknown error",
            ]
        )
    }

    @MainActor
    func testAidOnLoadSeekAndSetAudio() async {
        // 1. Load with aid (with and without sid) and toolPreviewOpen round-trip
        do {
            let preview = toolPreviewOpen(
                file: "/m/tool.mkv",
                atMs: 12_500,
                exactFrame: true,
                sid: 3,
                aid: 2,
                play: true,
                forcePause: true,
                sameFile: true
            )
            XCTAssertEqual(
                preview,
                .open(
                    moment: Moment(file: "/m/tool.mkv", startUs: 12_500_000, sid: 3, aid: 2),
                    how: .seek,
                    options: Self.testOptions,
                    play: false,
                    forcePause: true
                )
            )

            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: 3, aid: 2))
            r.mpv.answerOpening()
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/a.mkv", start: "0:00:05.000000", sid: "3", aid: "2")
            )
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])

            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/b.mkv", at: 1_000_000, sid: nil, aid: 2))
            r.mpv.answerOpening(path: "/m/a.mkv")
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/b.mkv", start: "0:00:01.000000", aid: "2")
            )
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        // 2. Seek sends set aid before sub-visibility and falls back to loadfile with aid on refusal
        do {
            let r = Rig()
            r.mpv.simulateReady()
            r.port.run(Self.openCmd("/m/a.mkv", at: 5_000_000, sid: 3, aid: 2, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: true)
            XCTAssertEqual(r.mpv.last, "set sid 3")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "set aid 2")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "set sub-visibility yes")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "seek 0:00:05.000000 absolute+exact")
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])

            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/a.mkv", at: 6_000_000, sid: 3, aid: 2, how: .seek))
            r.mpv.answerOpening(path: "/m/a.mkv", paused: false)
            XCTAssertEqual(r.mpv.last, "set sid 3")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "set aid 2")
            r.mpv.answerLast(error: FakeMpvBackend.refusedError)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/a.mkv", start: "0:00:06.000000", sid: "3", aid: "2", paused: false)
            )
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened playing"])
        }

        // 3. Playback.setAudio switches aid in place, preserves pause state, and surfaces errors
        do {
            let r = Rig()
            r.port.run(.playback(.setAudio(aid: 2)))
            XCTAssertEqual(r.reports, ["play failed: no file"])

            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/wait.mkv", at: 0, sid: nil))
            r.port.run(.playback(.setAudio(aid: 2)))
            XCTAssertEqual(r.reports, ["play failed: still opening"])

            r.reports.removeAll()
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            r.reports.removeAll()

            // setAudio while late opening (time-pos unavailable, path present) fails with .stillOpening
            r.port.run(Self.openCmd("/m/late.mkv", at: 0, sid: nil))
            r.mpv.answerOpening(path: "/m/wait.mkv")
            r.mpv.answerLast() // loadfile answered, now settling
            await r.clock.advance(by: .seconds(1)) // settle expires -> late open
            XCTAssertEqual(r.reports, ["opened paused"])
            r.reports.removeAll()
            r.port.run(.playback(.setAudio(aid: 2)))
            XCTAssertEqual(r.mpv.last, "get time-pos")
            r.mpv.answerLast(error: FakeMpvBackend.unavailableError)
            XCTAssertEqual(r.mpv.last, "get path")
            r.mpv.answerLast(value: .string("/m/late.mkv"))
            XCTAssertEqual(r.reports, ["play failed: still opening"])
            r.port.mpvPlaybackRestart()
            r.reports.removeAll()

            r.port.run(.playback(.setAudio(aid: 2)))
            XCTAssertEqual(r.mpv.last, "get time-pos")
            r.mpv.answerLast(value: .double(12.5))
            XCTAssertEqual(r.mpv.last, "set aid 2")
            r.mpv.answerLast()
            XCTAssertEqual(r.mpv.last, "get pause")
            r.mpv.answerLast(value: .bool(false))
            XCTAssertEqual(r.mpv.last, "get time-pos")
            r.mpv.answerLast(value: .double(12.5))
            XCTAssertEqual(r.reports, ["played playing 12500"])

            r.reports.removeAll()
            r.port.run(.playback(.setAudio(aid: 9)))
            r.mpv.answerLast(value: .double(12.5))
            XCTAssertEqual(r.mpv.last, "set aid 9")
            r.mpv.answerLast(error: FakeMpvBackend.refusedError)
            XCTAssertEqual(r.reports, ["play failed: mpv: \(FakeMpvBackend.refusedError)"])
        }
    }

    @MainActor
    func testForcePauseRules() async {
        // 1. Landing paused behind a playing mpv (both load and seek), even when play is true
        do {
            let r = Rig()
            r.loaded()

            r.port.run(Self.openCmd("/m/b.mkv", at: 2_000_000, sid: 1, play: true, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.answerOpening(path: "/m/a.mkv", paused: false)
            XCTAssertEqual(r.port.landsPlaying(), false)
            XCTAssertEqual(
                r.mpv.last,
                Self.loadOf("/m/b.mkv", start: "0:00:02.000000", sid: "1", paused: true)
            )
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertTrue(r.port.isPaused)

            r.reports.removeAll()
            r.port.run(Self.openCmd("/m/b.mkv", at: 4_000_000, sid: 1, how: .seek, play: true, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.answerOpening(path: "/m/b.mkv", paused: false)
            r.mpv.answerLast() // sid
            r.mpv.answerLast() // sub-visibility
            r.mpv.answerLast() // seek
            let requestsBeforeRestart = r.mpv.requests.count
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.mpv.requests.count, requestsBeforeRestart)
            XCTAssertEqual(r.reports, ["opened paused"])
            XCTAssertTrue(r.port.isPaused)
        }

        // 2. Queued forcePause open behind a playing busy open predicts paused and lands paused
        do {
            let r = Rig()
            r.loaded()
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: true))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(Self.openCmd("/m/c.mkv", at: 0, sid: nil, play: false, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)

            r.mpv.answerOpening(path: "/m/a.mkv", paused: false)
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            r.mpv.answerOpening(path: "/m/b.mkv", paused: false)
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/c.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened playing", "opened paused"])
        }

        // 3. Replacing a waiting play open (or flipped Space) with forcePause clears olderPlays and flipPlay
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: true))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened paused"])
        }

        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
        }

        // 4. Explicit Space while waiting overrides forced pause to play (and two Spaces undo it)
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/a.mkv", start: "0:00:00.000000", paused: false))
            r.mpv.answerLast()
            r.port.mpvPlaybackRestart()
            XCTAssertEqual(r.reports, ["opened playing"])
        }

        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false, forcePause: true))
            r.port.run(.playback(.pause))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/a.mkv", start: "0:00:00.000000", paused: true))
        }

        // 5. Replacing a waiting forcePause open preserves Space flipPlay (and stays paused without Space)
        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: false, forcePause: true))
            r.port.run(.playback(.pause))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false, forcePause: false))
            XCTAssertEqual(r.port.landsPlaying(), true)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: false))
        }

        do {
            let r = Rig()
            r.port.run(Self.openCmd("/m/a.mkv", at: 0, sid: nil, play: true, forcePause: true))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.port.run(Self.openCmd("/m/b.mkv", at: 0, sid: nil, play: false, forcePause: false))
            XCTAssertEqual(r.port.landsPlaying(), false)
            r.mpv.simulateReady()
            r.mpv.answerOpening()
            XCTAssertEqual(r.mpv.last, Self.loadOf("/m/b.mkv", start: "0:00:00.000000", paused: true))
        }
    }
}

private final class TestClock: Clock, @unchecked Sendable {
    struct Instant: InstantProtocol {
        var offset: Duration

        func advanced(by duration: Duration) -> Instant {
            Instant(offset: offset + duration)
        }

        func duration(to other: Instant) -> Duration {
            other.offset - offset
        }

        static func < (lhs: Instant, rhs: Instant) -> Bool {
            lhs.offset < rhs.offset
        }
    }

    private struct Waiter {
        let id: UUID
        let deadline: Instant
        let continuation: CheckedContinuation<Void, any Error>
    }

    private let lock = NSLock()
    private var currentOffset: Duration = .zero
    private var waiters: [Waiter] = []
    /// How many sleepers the port's timers account for.
    var armed: @MainActor @Sendable () -> Int = { 0 }

    var now: Instant {
        lock.withLock { Instant(offset: currentOffset) }
    }

    var minimumResolution: Duration { .milliseconds(1) }

    func sleep(until deadline: Instant, tolerance: Duration?) async throws {
        try Task.checkCancellation()
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
                registerWaiter(id: id, deadline: deadline, continuation: continuation)
            }
        } onCancel: {
            cancelWaiter(id: id)
        }
    }

    @MainActor
    func advance(by duration: Duration) async {
        await drainExecutors()
        let target = lock.withLock { currentOffset + duration }
        while true {
            let nextReady: Waiter? = lock.withLock {
                let due = waiters.enumerated().filter { $0.element.deadline.offset <= target }
                guard let earliest = due.min(by: { $0.element.deadline < $1.element.deadline }) else {
                    currentOffset = target
                    return nil
                }
                currentOffset = max(currentOffset, earliest.element.deadline.offset)
                return waiters.remove(at: earliest.offset)
            }
            guard let nextReady else { break }
            nextReady.continuation.resume()
            await drainExecutors()
        }
        await drainExecutors()
    }

    @MainActor
    private func drainExecutors() async {
        for _ in 0..<8 {
            await Task.yield()
            await Task.detached { await Task.yield() }.value
        }
        // A timer's sleep registers from another thread, which a busy machine can hold up past any
        // number of yields; time moved on before it came would put its deadline too late.
        let limit = ContinuousClock.now + .seconds(5)
        while lock.withLock({ waiters.count }) != armed(), ContinuousClock.now < limit {
            await Task.yield()
        }
    }

    private func registerWaiter(
        id: UUID,
        deadline: Instant,
        continuation: CheckedContinuation<Void, any Error>
    ) {
        lock.withLock {
            if Task.isCancelled {
                continuation.resume(throwing: CancellationError())
                return
            }
            if deadline.offset <= currentOffset {
                continuation.resume()
                return
            }
            waiters.append(Waiter(id: id, deadline: deadline, continuation: continuation))
        }
    }

    private func cancelWaiter(id: UUID) {
        let cancelled: CheckedContinuation<Void, any Error>? = lock.withLock {
            guard let idx = waiters.firstIndex(where: { $0.id == id }) else { return nil }
            return waiters.remove(at: idx).continuation
        }
        cancelled?.resume(throwing: CancellationError())
    }
}
