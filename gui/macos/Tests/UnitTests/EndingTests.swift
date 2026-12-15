import XCTest
import SubcheckCore

final class EndingTests: XCTestCase {
    @MainActor
    func testEndsWithin200msCallsExitNormalWithoutHiding() {
        var events: [String] = []
        var requestedDurations: [Duration] = []

        endWindow(
            waitForFileEnd: { duration, completion in
                requestedDurations.append(duration)
                completion(true)
            },
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 0,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") }
        )

        XCTAssertEqual(requestedDurations, [.milliseconds(200)])
        XCTAssertEqual(events, ["exitNormal(0)"])
    }

    @MainActor
    func testStallsPast200msThenFinishesBefore2sKeepsHidesThenExitsNormal() async {
        let clock = StepClock()
        var events: [String] = []
        var requestedDurations: [Duration] = []
        var pendingCompletion: ((Bool) -> Void)?

        endWindow(
            waitForFileEnd: { duration, completion in
                requestedDurations.append(duration)
                pendingCompletion = completion
            },
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 3,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        XCTAssertEqual(requestedDurations, [.milliseconds(200)])
        XCTAssertEqual(events, [])

        clock.advance(by: .milliseconds(250))
        pendingCompletion?(false)

        XCTAssertEqual(events, ["keepSettings", "hideWindows"])
        XCTAssertEqual(requestedDurations, [.milliseconds(200), .milliseconds(1750)])

        clock.advance(by: .milliseconds(500))
        pendingCompletion?(true)

        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitNormal(3)"])
    }

    @MainActor
    func testStallsPast2sKeepsHidesThenExitsHard() {
        let clock = StepClock()
        var events: [String] = []
        var requestedDurations: [Duration] = []
        var pendingCompletion: ((Bool) -> Void)?

        endWindow(
            waitForFileEnd: { duration, completion in
                requestedDurations.append(duration)
                pendingCompletion = completion
            },
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 7,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        clock.advance(by: .milliseconds(250))
        pendingCompletion?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows"])
        XCTAssertEqual(requestedDurations.last, .milliseconds(1750))

        clock.advance(by: .milliseconds(1750))
        pendingCompletion?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitHard(7)"])
    }

    @MainActor
    func testRemainingDurationClampedToZeroWhenElapsedExceedsTotal() {
        let clock = StepClock()
        var events: [String] = []
        var requestedDurations: [Duration] = []
        var pendingCompletion: ((Bool) -> Void)?

        endWindow(
            waitForFileEnd: { duration, completion in
                requestedDurations.append(duration)
                pendingCompletion = completion
            },
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 1,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        clock.advance(by: .milliseconds(2500))
        pendingCompletion?(false)
        XCTAssertEqual(requestedDurations, [.milliseconds(200), .zero])

        pendingCompletion?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitHard(1)"])
    }

    @MainActor
    func testEndWindowsEmptyListExitsNormallyImmediately() {
        var events: [String] = []

        endWindows(
            waitForFileEnds: [],
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 5,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") }
        )

        XCTAssertEqual(events, ["exitNormal(5)"])
    }

    @MainActor
    func testEndWindowsAllFastExitsNormalWithoutHiding() {
        var events: [String] = []
        var durations0: [Duration] = []
        var durations1: [Duration] = []
        var pending0: ((Bool) -> Void)?
        var pending1: ((Bool) -> Void)?

        endWindows(
            waitForFileEnds: [
                { duration, completion in
                    durations0.append(duration)
                    pending0 = completion
                },
                { duration, completion in
                    durations1.append(duration)
                    pending1 = completion
                },
            ],
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 0,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") }
        )

        XCTAssertEqual(durations0, [.milliseconds(200)])
        XCTAssertEqual(durations1, [.milliseconds(200)])
        XCTAssertEqual(events, [])

        pending0?(true)
        XCTAssertEqual(events, [])
        pending1?(true)
        XCTAssertEqual(events, ["exitNormal(0)"])
    }

    @MainActor
    func testEndWindowsOneFastOneHungRecoversBeforeDeadline() {
        let clock = StepClock()
        var events: [String] = []
        var durations0: [Duration] = []
        var durations1: [Duration] = []
        var pending0: ((Bool) -> Void)?
        var pending1: ((Bool) -> Void)?

        endWindows(
            waitForFileEnds: [
                { duration, completion in
                    durations0.append(duration)
                    pending0 = completion
                },
                { duration, completion in
                    durations1.append(duration)
                    pending1 = completion
                },
            ],
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 3,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        pending0?(true)
        XCTAssertEqual(events, [])

        clock.advance(by: .milliseconds(250))
        pending1?(false)

        XCTAssertEqual(events, ["keepSettings", "hideWindows"])
        XCTAssertEqual(durations0, [.milliseconds(200)])
        XCTAssertEqual(durations1, [.milliseconds(200), .milliseconds(1750)])

        clock.advance(by: .milliseconds(500))
        pending1?(true)

        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitNormal(3)"])
    }

    @MainActor
    func testEndWindowsOneHungPastDeadlineExitsHard() {
        let clock = StepClock()
        var events: [String] = []
        var durations0: [Duration] = []
        var durations1: [Duration] = []
        var pending0: ((Bool) -> Void)?
        var pending1: ((Bool) -> Void)?

        endWindows(
            waitForFileEnds: [
                { duration, completion in
                    durations0.append(duration)
                    pending0 = completion
                },
                { duration, completion in
                    durations1.append(duration)
                    pending1 = completion
                },
            ],
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 7,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        pending0?(true)
        clock.advance(by: .milliseconds(250))
        pending1?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows"])
        XCTAssertEqual(durations0, [.milliseconds(200)])
        XCTAssertEqual(durations1, [.milliseconds(200), .milliseconds(1750)])

        clock.advance(by: .milliseconds(1750))
        pending1?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitHard(7)"])
    }

    @MainActor
    func testEndWindowsMultipleHungWaitsForAllRetriesBeforeExitingHard() {
        let clock = StepClock()
        var events: [String] = []
        var pending0: ((Bool) -> Void)?
        var pending1: ((Bool) -> Void)?

        endWindows(
            waitForFileEnds: [
                { _, completion in pending0 = completion },
                { _, completion in pending1 = completion },
            ],
            grace: .milliseconds(200),
            total: .seconds(2),
            status: 9,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") },
            clock: clock
        )

        clock.advance(by: .milliseconds(200))
        pending0?(false)
        XCTAssertEqual(events, [])
        pending1?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows"])

        clock.advance(by: .milliseconds(1800))
        pending0?(false)
        XCTAssertEqual(events, ["keepSettings", "hideWindows"])
        pending1?(true)
        XCTAssertEqual(events, ["keepSettings", "hideWindows", "exitHard(9)"])
    }

    @MainActor
    func testEndWindowsPlayersDeduplicatesDuplicatePlayerPorts() {
        let mpv = FakeMpvBackend()
        mpv.holds = .loaded
        let player = PlayerPort(onReport: { _ in })
        player.attach(mpv)
        mpv.simulateReady()
        player.release()

        var events: [String] = []
        endWindows(
            players: [player, player],
            grace: .seconds(10),
            total: .seconds(20),
            status: 4,
            keepSettings: { events.append("keepSettings") },
            hideWindows: { events.append("hideWindows") },
            exitNormal: { code in events.append("exitNormal(\(code))") },
            exitHard: { code in events.append("exitHard(\(code))") }
        )

        XCTAssertEqual(mpv.requests.map(\.text), ["get path"])
        XCTAssertEqual(events, [])

        mpv.serve()
        XCTAssertEqual(events, ["exitNormal(4)"])
    }
}

private final class StepClock: Clock, @unchecked Sendable {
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

    private var offset: Duration = .zero
    var now: Instant { Instant(offset: offset) }
    var minimumResolution: Duration { .milliseconds(1) }

    func advance(by duration: Duration) {
        offset += duration
    }

    func sleep(until deadline: Instant, tolerance: Duration?) async throws {
        // Not used by endWindow; waitForFileEnd manages waits.
    }
}
