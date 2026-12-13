import XCTest
import SubcheckCore

final class LoadingFlagTests: XCTestCase {
    @MainActor
    func testShowsAfter500msDelay() async {
        let clock = ManualClock()
        let flag = LoadingFlag(showAfter: .milliseconds(500), hideAfter: .milliseconds(100), clock: clock)

        XCTAssertFalse(flag.isShowing)
        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(499))
        XCTAssertFalse(flag.isShowing)

        await clock.advance(by: .milliseconds(1))
        XCTAssertTrue(flag.isShowing)

        // Idempotent repeat does not change state
        flag.setWaiting(true)
        await clock.advance(by: .milliseconds(200))
        XCTAssertTrue(flag.isShowing)
    }

    @MainActor
    func testBriefDropUnder100msStaysShowingWithoutFlicker() async {
        let clock = ManualClock()
        let flag = LoadingFlag(showAfter: .milliseconds(500), hideAfter: .milliseconds(100), clock: clock)

        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(500))
        XCTAssertTrue(flag.isShowing)

        flag.setWaiting(false)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(99))
        XCTAssertTrue(flag.isShowing)

        flag.setWaiting(true)
        await clock.advance(by: .milliseconds(300))
        XCTAssertTrue(flag.isShowing)
    }

    @MainActor
    func testDropAtOrAbove100msHidesAndSubsequentLoadWaitsFull500ms() async {
        let clock = ManualClock()
        let flag = LoadingFlag(showAfter: .milliseconds(500), hideAfter: .milliseconds(100), clock: clock)

        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(500))
        XCTAssertTrue(flag.isShowing)

        flag.setWaiting(false)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(99))
        XCTAssertTrue(flag.isShowing)

        await clock.advance(by: .milliseconds(1))
        XCTAssertFalse(flag.isShowing)

        // Next load waits its own full 500ms
        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(499))
        XCTAssertFalse(flag.isShowing)
        await clock.advance(by: .milliseconds(1))
        XCTAssertTrue(flag.isShowing)
    }

    @MainActor
    func testCancellationBefore500msNeverShowsAndResetsTimer() async {
        let clock = ManualClock()
        let flag = LoadingFlag(showAfter: .milliseconds(500), hideAfter: .milliseconds(100), clock: clock)

        // Immediate cancel before timer starts
        flag.setWaiting(true)
        flag.setWaiting(false)
        await clock.advance(by: .milliseconds(600))
        XCTAssertFalse(flag.isShowing)

        // Quick load finishes before 500ms
        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(400))
        flag.setWaiting(false)
        await clock.advance(by: .milliseconds(400))
        XCTAssertFalse(flag.isShowing)

        // Restart immediately after cancel: waits full 500ms from restart, not 100ms
        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(200))
        XCTAssertFalse(flag.isShowing)
        flag.setWaiting(false)
        flag.setWaiting(true)
        await clock.waitUntilScheduled()
        await clock.advance(by: .milliseconds(499))
        XCTAssertFalse(flag.isShowing)
        await clock.advance(by: .milliseconds(1))
        XCTAssertTrue(flag.isShowing)
    }

    @MainActor
    func testDefaultContinuousClockInitializerWorks() async throws {
        let flag = LoadingFlag(showAfter: .milliseconds(20), hideAfter: .milliseconds(10))
        flag.setWaiting(true)
        let showDeadline = ContinuousClock.now + .seconds(2)
        while !flag.isShowing && ContinuousClock.now < showDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(flag.isShowing)
        flag.setWaiting(false)
        let hideDeadline = ContinuousClock.now + .seconds(2)
        while flag.isShowing && ContinuousClock.now < hideDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertFalse(flag.isShowing)
    }
}

private final class ManualClock: Clock, @unchecked Sendable {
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
    private var scheduledSignal: CheckedContinuation<Void, Never>?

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

    func waitUntilScheduled() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let alreadyHasWaiter = lock.withLock { () -> Bool in
                if !waiters.isEmpty {
                    return true
                }
                scheduledSignal = continuation
                return false
            }
            if alreadyHasWaiter {
                continuation.resume()
            }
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

    private func drainExecutors() async {
        for _ in 0..<8 {
            await Task.yield()
            await Task.detached { await Task.yield() }.value
        }
    }

    private func registerWaiter(
        id: UUID,
        deadline: Instant,
        continuation: CheckedContinuation<Void, any Error>
    ) {
        let signal: CheckedContinuation<Void, Never>? = lock.withLock {
            if Task.isCancelled {
                continuation.resume(throwing: CancellationError())
                return nil
            }
            if deadline.offset <= currentOffset {
                continuation.resume()
                return nil
            }
            waiters.append(Waiter(id: id, deadline: deadline, continuation: continuation))
            let pendingSignal = scheduledSignal
            scheduledSignal = nil
            return pendingSignal
        }
        signal?.resume()
    }

    private func cancelWaiter(id: UUID) {
        let cancelled: CheckedContinuation<Void, any Error>? = lock.withLock {
            guard let idx = waiters.firstIndex(where: { $0.id == id }) else { return nil }
            return waiters.remove(at: idx).continuation
        }
        cancelled?.resume(throwing: CancellationError())
    }
}
