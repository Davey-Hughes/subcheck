import Foundation

/// Coordinates graceful window teardown vs. hard process exit when `libmpv` stalls on hung network mounts.
@MainActor
public func endWindow(
    waitForFileEnd: @escaping (Duration, @escaping (Bool) -> Void) -> Void,
    grace: Duration,
    total: Duration,
    status: Int32,
    keepSettings: @escaping () -> Void,
    hideWindows: @escaping () -> Void,
    exitNormal: @escaping (Int32) -> Void,
    exitHard: @escaping (Int32) -> Void
) {
    endWindows(
        waitForFileEnds: [waitForFileEnd],
        grace: grace,
        total: total,
        status: status,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard
    )
}

/// Clock-injectable overload of `endWindow` for deterministic unit testing.
@MainActor
public func endWindow(
    waitForFileEnd: @escaping (Duration, @escaping (Bool) -> Void) -> Void,
    grace: Duration,
    total: Duration,
    status: Int32,
    keepSettings: @escaping () -> Void,
    hideWindows: @escaping () -> Void,
    exitNormal: @escaping (Int32) -> Void,
    exitHard: @escaping (Int32) -> Void,
    clock: any Clock<Duration>
) {
    endWindows(
        waitForFileEnds: [waitForFileEnd],
        grace: grace,
        total: total,
        status: status,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard,
        clock: clock
    )
}

/// Coordinates graceful teardown across multiple `PlayerPort` instances, deduplicated so duplicate entries do not overwrite `whenFileEnds`.
@MainActor
public func endWindows(
    players: [PlayerPort],
    grace: Duration,
    total: Duration,
    status: Int32,
    keepSettings: @escaping () -> Void,
    hideWindows: @escaping () -> Void,
    exitNormal: @escaping (Int32) -> Void,
    exitHard: @escaping (Int32) -> Void,
    clock: any Clock<Duration> = ContinuousClock()
) {
    var seen: Set<ObjectIdentifier> = []
    var waitForFileEnds: [(Duration, @escaping (Bool) -> Void) -> Void] = []
    waitForFileEnds.reserveCapacity(players.count)
    for player in players {
        if seen.insert(ObjectIdentifier(player)).inserted {
            waitForFileEnds.append { duration, done in
                MainActor.assumeIsolated {
                    player.whenFileEnds(within: duration, completion: done)
                }
            }
        }
    }
    endWindows(
        waitForFileEnds: waitForFileEnds,
        grace: grace,
        total: total,
        status: status,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard,
        clock: clock
    )
}

/// Coordinates graceful teardown across multiple asynchronous file-end waiters, hiding once and retrying hung waiters before `exitHard`.
/// Each waiter must invoke its completion closure on the main actor.
@MainActor
public func endWindows(
    waitForFileEnds: [(Duration, @escaping (Bool) -> Void) -> Void],
    grace: Duration,
    total: Duration,
    status: Int32,
    keepSettings: @escaping () -> Void,
    hideWindows: @escaping () -> Void,
    exitNormal: @escaping (Int32) -> Void,
    exitHard: @escaping (Int32) -> Void,
    clock: any Clock<Duration> = ContinuousClock()
) {
    runEndWindows(
        waitForFileEnds: waitForFileEnds,
        grace: grace,
        total: total,
        status: status,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard,
        clock: clock
    )
}

@MainActor
private func runEndWindows<C: Clock>(
    waitForFileEnds: [(Duration, @escaping (Bool) -> Void) -> Void],
    grace: Duration,
    total: Duration,
    status: Int32,
    keepSettings: @escaping () -> Void,
    hideWindows: @escaping () -> Void,
    exitNormal: @escaping (Int32) -> Void,
    exitHard: @escaping (Int32) -> Void,
    clock: C
) where C.Duration == Duration {
    guard !waitForFileEnds.isEmpty else {
        exitNormal(status)
        return
    }
    let state = EndWindowsState(
        clock: clock,
        total: total,
        status: status,
        waiters: waitForFileEnds,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard
    )
    state.start(grace: grace)
}

@MainActor
private final class EndWindowsState<C: Clock> where C.Duration == Duration {
    private let clock: C
    private let deadline: C.Instant
    private let status: Int32
    private let waiters: [(Duration, @escaping (Bool) -> Void) -> Void]
    private let keepSettings: () -> Void
    private let hideWindows: () -> Void
    private let exitNormal: (Int32) -> Void
    private let exitHard: (Int32) -> Void
    private var pending: Int
    private var unendedIndices: [Int] = []
    private var anyFailed = false

    init(
        clock: C,
        total: Duration,
        status: Int32,
        waiters: [(Duration, @escaping (Bool) -> Void) -> Void],
        keepSettings: @escaping () -> Void,
        hideWindows: @escaping () -> Void,
        exitNormal: @escaping (Int32) -> Void,
        exitHard: @escaping (Int32) -> Void
    ) {
        self.clock = clock
        self.deadline = clock.now.advanced(by: total)
        self.status = status
        self.waiters = waiters
        self.keepSettings = keepSettings
        self.hideWindows = hideWindows
        self.exitNormal = exitNormal
        self.exitHard = exitHard
        self.pending = waiters.count
    }

    func start(grace: Duration) {
        for index in waiters.indices {
            waiters[index](grace) { ended in
                MainActor.assumeIsolated {
                    self.finishGrace(index: index, ended: ended)
                }
            }
        }
    }

    private func finishGrace(index: Int, ended: Bool) {
        if !ended {
            unendedIndices.append(index)
        }
        pending -= 1
        guard pending == 0 else {
            return
        }
        if unendedIndices.isEmpty {
            exitNormal(status)
            return
        }
        keepSettings()
        hideWindows()
        // Re-query remaining time against the initial deadline so hung waiters share the leftover
        // quit budget after hiding rather than restarting the full timeout.
        let now = clock.now
        let remaining = now < deadline ? now.duration(to: deadline) : .zero
        let retryIndices = unendedIndices
        unendedIndices.removeAll()
        pending = retryIndices.count
        for retryIndex in retryIndices {
            waiters[retryIndex](remaining) { endedAfterHide in
                MainActor.assumeIsolated {
                    self.finishRetry(ended: endedAfterHide)
                }
            }
        }
    }

    private func finishRetry(ended: Bool) {
        if !ended {
            anyFailed = true
        }
        pending -= 1
        guard pending == 0 else {
            return
        }
        if anyFailed {
            exitHard(status)
        } else {
            exitNormal(status)
        }
    }
}
