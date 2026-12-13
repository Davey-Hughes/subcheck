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
    endWindow(
        waitForFileEnd: waitForFileEnd,
        grace: grace,
        total: total,
        status: status,
        keepSettings: keepSettings,
        hideWindows: hideWindows,
        exitNormal: exitNormal,
        exitHard: exitHard,
        clock: ContinuousClock()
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
    func run<C: Clock>(clock: C) where C.Duration == Duration {
        let deadline = clock.now.advanced(by: total)
        waitForFileEnd(grace) { ended in
            if ended {
                exitNormal(status)
                return
            }
            keepSettings()
            hideWindows()
            let now = clock.now
            let remaining = now < deadline ? now.duration(to: deadline) : .zero
            waitForFileEnd(remaining) { endedAfterHide in
                if endedAfterHide {
                    exitNormal(status)
                } else {
                    exitHard(status)
                }
            }
        }
    }

    run(clock: clock)
}
