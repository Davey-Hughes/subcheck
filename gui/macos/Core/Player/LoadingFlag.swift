import Foundation
import Observation

/// Hysteresis flag controlling the video loading spinner so short waits never flash and brief gaps never blink.
@MainActor
@Observable
public final class LoadingFlag {
    /// Whether the loading indicator should currently be displayed.
    public private(set) var isShowing = false

    private let showAfter: Duration
    private let hideAfter: Duration
    private let clock: any Clock<Duration>
    private var waiting = false
    private var generation: UInt64 = 0
    private var pendingTask: Task<Void, Never>?

    public init(
        showAfter: Duration = .milliseconds(500),
        hideAfter: Duration = .milliseconds(100),
        clock: any Clock<Duration> = ContinuousClock()
    ) {
        self.showAfter = showAfter
        self.hideAfter = hideAfter
        self.clock = clock
    }

    isolated deinit {
        pendingTask?.cancel()
    }

    /// Updates whether an operation is currently waiting for the video player.
    public func setWaiting(_ waiting: Bool) {
        guard waiting != self.waiting else {
            return
        }
        self.waiting = waiting
        pendingTask?.cancel()
        pendingTask = nil
        generation &+= 1

        guard waiting != isShowing else {
            return
        }

        let target = waiting
        let delay = waiting ? showAfter : hideAfter
        let token = generation
        let clock = self.clock

        pendingTask = Task { [weak self] in
            do {
                try await Self.sleep(clock: clock, duration: delay)
            } catch {
                return
            }
            guard let self, !Task.isCancelled, self.generation == token else {
                return
            }
            self.pendingTask = nil
            self.isShowing = target
        }
    }

    private static func sleep<C: Clock>(
        clock: C,
        duration: Duration
    ) async throws where C.Duration == Duration {
        try await clock.sleep(for: duration)
    }
}
