import Foundation
import Observation

/// Serialized player state machine bridging review's `PlayerCommand` stream to an `MpvBackend`.
@MainActor
@Observable
public final class PlayerPort: MpvBackendDelegate {
    private enum Landing {
        case onRestart
        case onPosition
    }

    @MainActor
    private final class PortTimer {
        private let clock: any Clock<Duration>
        private var generation: UInt64 = 0
        private var task: Task<Void, Never>?

        init(clock: any Clock<Duration>) {
            self.clock = clock
        }

        func start(after duration: Duration, action: @escaping @MainActor () -> Void) {
            cancel()
            generation &+= 1
            let token = generation
            let clock = self.clock
            let delay = max(duration, .zero)
            task = Task { [weak self] in
                do {
                    try await Self.sleep(clock: clock, duration: delay)
                } catch {
                    return
                }
                guard let self, !Task.isCancelled, self.generation == token else {
                    return
                }
                self.task = nil
                action()
            }
        }

        var isArmed: Bool { task != nil }

        func cancel() {
            generation &+= 1
            task?.cancel()
            task = nil
        }

        private static func sleep<C: Clock>(
            clock: C,
            duration: Duration
        ) async throws where C.Duration == Duration {
            try await clock.sleep(for: duration)
        }
    }

    /// How many timers wait on the clock, for a test's clock to know which sleeps to expect.
    internal var armedTimers: Int {
        [notShownTimer, unansweredTimer, settleTimer, endLimitTimer].filter(\.isArmed).count
    }

    private static let unavailableError = "property unavailable"

    /// Whether an `Open` is under way: queued, waiting for video readiness, running, or late.
    public private(set) var isOpening = false
    /// Last reported playback clock (`H:MM:SS.mmm`), held across replacements while opening, or empty.
    public private(set) var clockText = ""
    /// Current pause state reported by `libmpv` or pinned at open landing.
    public private(set) var isPaused = false
    /// Whether `libmpv` currently has a configured video output (`vo-configured`).
    public private(set) var isShowingVideo = false

    @ObservationIgnored public var onShows: ((String) -> Void)?
    @ObservationIgnored public var onReport: (PlayerReport) -> Void

    private var predictedLanding: Bool?

    @ObservationIgnored private let settleDuration: Duration
    @ObservationIgnored private let answerDuration: Duration
    @ObservationIgnored private let readyDuration: Duration

    @ObservationIgnored private weak var backend: (any MpvBackend)?
    @ObservationIgnored private var isReady = false
    @ObservationIgnored private var waiting: PlayerCommand?
    @ObservationIgnored private let notShownTimer: PortTimer
    @ObservationIgnored private var flipPlay = false
    @ObservationIgnored private var queue: [PlayerCommand] = []
    @ObservationIgnored private var busy: PlayerCommand?
    @ObservationIgnored private var asked: UInt64 = 0
    @ObservationIgnored private var nextID: UInt64 = 1
    @ObservationIgnored private let unansweredTimer: PortTimer
    @ObservationIgnored private var onAnswer: ((MpvValue?) -> Void)?
    @ObservationIgnored private var onRefused: ((String) -> Void)?
    @ObservationIgnored private let settleTimer: PortTimer
    @ObservationIgnored private var settling = false
    @ObservationIgnored private var landing: Landing = .onRestart
    @ObservationIgnored private var loading = false
    @ObservationIgnored private var loadingFile = ""
    @ObservationIgnored private var onLanded: (() -> Void)?
    @ObservationIgnored private var late: String?
    @ObservationIgnored private var resumes: Bool?
    @ObservationIgnored private var lateResumes = false
    @ObservationIgnored private var pathAsked: UInt64 = 0
    @ObservationIgnored private var fileHeld = false
    @ObservationIgnored private let endLimitTimer: PortTimer
    @ObservationIgnored private var onEnd: ((Bool) -> Void)?
    @ObservationIgnored private var positionMissing = true

    public init(
        settle: Duration = .seconds(1),
        answer: Duration = .seconds(2),
        ready: Duration = .seconds(10),
        clock: any Clock<Duration> = ContinuousClock(),
        onShows: ((String) -> Void)? = nil,
        onReport: @escaping (PlayerReport) -> Void
    ) {
        self.settleDuration = settle
        self.answerDuration = answer
        self.readyDuration = ready
        self.onShows = onShows
        self.onReport = onReport
        self.notShownTimer = PortTimer(clock: clock)
        self.unansweredTimer = PortTimer(clock: clock)
        self.settleTimer = PortTimer(clock: clock)
        self.endLimitTimer = PortTimer(clock: clock)
    }

    isolated deinit {
        notShownTimer.cancel()
        unansweredTimer.cancel()
        settleTimer.cancel()
        endLimitTimer.cancel()
    }

    /// Attaches a new backend, failing any queued `Playback` and requeuing any pending `Open`/`Close`.
    public func attach(_ backend: MpvBackend) {
        if backend === self.backend {
            return
        }
        replaceBackend(backend)
    }

    /// Detaches `backend` only if it is currently attached.
    public func detach(_ backend: MpvBackend) {
        if backend === self.backend {
            replaceBackend(nil)
        }
    }

    /// Enqueues or coalesces a `PlayerCommand` from review.
    public func run(_ command: PlayerCommand) {
        take(command)
        noteOpening()
    }

    /// Ends the review session: drops queued work, stops playback if ready, and suppresses further reports.
    public func release() {
        waiting = nil
        flipPlay = false
        notShownTimer.cancel()
        queue.removeAll()
        drop()
        late = nil
        if let backend, isReady {
            backend.stop()
        }
        noteOpening()
    }

    /// Waits for `libmpv` to finish any open file after `release()`, timing out with `false` on hung mounts.
    public func whenFileEnds(within: Duration, completion: @escaping (Bool) -> Void) {
        endLimitTimer.cancel()
        pathAsked = 0
        fileHeld = false
        onEnd = completion
        guard let backend, isReady else {
            saidEnded(true)
            return
        }
        endLimitTimer.start(after: within) { [weak self] in
            self?.saidEnded(false)
        }
        pathAsked = allocateID()
        backend.getProperty("path", replyID: pathAsked)
    }

    /// Predicts whether the currently pending `Open` chain will leave playback running (`nil` when none).
    public func landsPlaying() -> Bool? {
        predictedLanding
    }

    // MARK: - MpvBackendDelegate

    public func mpvReady() {
        isReady = true
        notShownTimer.cancel()
        if case let .open(moment, how, options, play, forcePause)? = waiting {
            waiting = nil
            let flipped = flipPlay
            flipPlay = false
            // Explicit Space on a forced-pause waiting open clears forcePause so the user wins.
            let finalForcePause = flipped && forcePause ? false : forcePause
            let finalPlay = if flipped {
                forcePause ? true : !play
            } else {
                play
            }
            queue.append(.open(moment: moment, how: how, options: options, play: finalPlay, forcePause: finalForcePause))
        }
        next()
        noteOpening()
    }

    public func mpvAnswered(replyID: UInt64, error: String?, value: MpvValue?) {
        if replyID != 0 && replyID == pathAsked {
            pathAsked = 0
            if error == Self.unavailableError {
                saidEnded(true)
            } else {
                fileHeld = true
            }
            return
        }
        guard replyID != 0, replyID == asked else {
            return
        }
        asked = 0
        unansweredTimer.cancel()
        let answer = onAnswer
        let refused = onRefused
        onAnswer = nil
        onRefused = nil
        if let error, !error.isEmpty {
            if let refused {
                refused(error)
            } else {
                fail(.mpv(error))
            }
        } else {
            answer?(value)
        }
    }

    public func mpvPlaybackRestart() {
        if let lateFile = late {
            let busyIsPause = busy.map(Self.isPause) ?? false
            showLandingPause(lateResumes == busyIsPause)
            onShows?(lateFile)
        } else if settling && loading {
            showLandingPause(!(resumes ?? false))
        }
        stopWaitingForLate()
        if landing == .onRestart {
            landed()
        }
    }

    public func mpvTimePosChanged(_ seconds: Double?) {
        if let seconds, seconds.isFinite {
            positionMissing = false
            setClock(Words.exactClock(ms: Self.milliseconds(from: seconds)))
            if landing == .onPosition {
                landed()
            }
        } else {
            positionMissing = true
            clearHeldClock()
        }
    }

    public func mpvPauseChanged(_ paused: Bool) {
        setPaused(paused)
    }

    public func mpvVoConfiguredChanged(_ configured: Bool) {
        setShowingVideo(configured)
        if !configured {
            clearHeldClock()
        }
    }

    public func mpvEndFile(_ reason: MpvEndReason) {
        if fileHeld {
            saidEnded(true)
        }
        if reason == .stopped {
            clearHeldClock()
            return
        }
        if settling && loading {
            if reason == .error {
                settleTimer.cancel()
                settling = false
                fail(.couldNotOpen(file: loadingFile))
            } else {
                landed()
            }
        } else if let lateFile = late {
            late = nil
            noteOpening()
            if reason == .error {
                clearHeldClock()
                onReport(.failed(error: .couldNotOpen(file: lateFile)))
            }
        }
        clearHeldClock()
    }

    // MARK: - State Machine Internals

    private func replaceBackend(_ newBackend: (any MpvBackend)?) {
        if let old = backend, old.delegate === self {
            old.delegate = nil
        }
        var again = queue
        queue.removeAll()
        if let currentBusy = busy {
            again.insert(currentBusy, at: 0)
        }
        drop()
        late = nil
        positionMissing = true
        setClock("")
        setPaused(false)
        setShowingVideo(false)
        backend = newBackend
        newBackend?.delegate = self
        isReady = false
        for command in again {
            if case .playback = command {
                onReport(.playFailed(error: waiting != nil ? .stillOpening : .noFile))
            } else {
                take(command)
            }
        }
        if newBackend?.isReady == true {
            mpvReady()
        } else {
            noteOpening()
        }
    }

    private func take(_ command: PlayerCommand) {
        if case .close = command {
            late = nil
        }
        if !isReady {
            switch command {
            case let .open(moment, how, options, play, forcePause):
                if case let .open(_, _, _, olderPlay, olderForcePause)? = waiting {
                    let flipped = flipPlay
                    flipPlay = false
                    if forcePause {
                        waiting = command
                    } else {
                        let olderPlays = (!olderForcePause && olderPlay) != flipped
                        waiting = .open(
                            moment: moment,
                            how: how,
                            options: options,
                            play: play || olderPlays,
                            forcePause: false
                        )
                    }
                } else {
                    waiting = command
                }
                notShownTimer.start(after: readyDuration) { [weak self] in
                    self?.notReady()
                }
            case let .playback(playback):
                if waiting != nil, case .pause = playback {
                    flipPlay.toggle()
                    return
                }
                onReport(.playFailed(error: waiting != nil ? .stillOpening : .noFile))
            case .close:
                let closed = waiting != nil
                waiting = nil
                flipPlay = false
                notShownTimer.cancel()
                noteOpening()
                onReport(.closed(error: closed ? nil : .notOpen))
            }
            return
        }
        queue.append(command)
        next()
    }

    private func stopWaitingForLate() {
        late = nil
        noteOpening()
    }

    private func noteOpening() {
        let openingNow = waiting != nil || late != nil || (busy?.isOpen ?? false) || queue.contains(where: \.isOpen)
        if openingNow != isOpening {
            isOpening = openingNow
        }
        noteLanding()
    }

    private func noteLanding() {
        let landingNow = computeLandsPlaying()
        if landingNow != predictedLanding {
            predictedLanding = landingNow
        }
    }

    private func computeLandsPlaying() -> Bool? {
        if let waiting, case let .open(_, _, _, play, forcePause) = waiting {
            return (!forcePause && play) != flipPlay
        }
        var plays: Bool?
        if let busy, case let .open(_, _, _, play, forcePause) = busy {
            plays = resumes ?? (!forcePause && (play || (late != nil && lateResumes)))
        } else if late != nil {
            let busyIsPause = busy.map(Self.isPause) ?? false
            plays = lateResumes != busyIsPause
        }
        for command in queue {
            switch command {
            case .close:
                plays = nil
            case let .open(_, _, _, play, forcePause):
                plays = forcePause ? false : (play || (plays ?? false))
            case .playback(.pause):
                if let current = plays {
                    plays = !current
                }
            case .playback:
                break
            }
        }
        return plays
    }

    private func saidEnded(_ ended: Bool) {
        endLimitTimer.cancel()
        pathAsked = 0
        fileHeld = false
        if let completion = onEnd {
            onEnd = nil
            completion(ended)
        }
    }

    private func drop() {
        busy = nil
        asked = 0
        unansweredTimer.cancel()
        onAnswer = nil
        onRefused = nil
        onLanded = nil
        settleTimer.cancel()
        settling = false
    }

    private func next() {
        guard busy == nil, !queue.isEmpty, backend != nil else {
            return
        }
        let command = queue.removeFirst()
        busy = command
        switch command {
        case let .open(moment, how, options, play, forcePause):
            open(moment: moment, how: how, options: options, play: play, forcePause: forcePause)
        case let .playback(playback):
            runPlayback(playback)
        case .close:
            close()
        }
    }

    private func open(moment: Moment, how: How, options: [FileOption], play: Bool, forcePause: Bool) {
        resumes = nil
        let go: (Bool, Bool) -> Void = { [weak self] seek, playing in
            guard let self else { return }
            let resume = !forcePause && (playing || play)
            self.resumes = resume
            self.noteLanding()
            self.setProperty("pause", value: .bool(true)) { [weak self] _ in
                guard let self else { return }
                if seek {
                    self.seekTo(moment: moment, options: options, resume: resume)
                } else {
                    self.load(moment: moment, options: options, resume: resume)
                }
            }
        }
        read("path", then: { [weak self] pathValue in
            guard let self else { return }
            let seek = how == .seek && pathValue?.stringValue == moment.file
            self.read("pause", then: { pauseValue in
                let playing = pauseValue?.boolValue == false
                go(seek, playing)
            }, refused: { _ in
                go(seek, false)
            })
        }, refused: { _ in
            go(false, false)
        })
    }

    private func opened(resume: Bool) {
        let done: (Bool) -> Void = { [weak self] paused in
            guard let self else { return }
            self.showLandingPause(paused)
            self.finish(.opened(paused: paused))
        }
        if !resume {
            done(true)
            return
        }
        setProperty("pause", value: .bool(false), then: { _ in
            done(false)
        }, refused: { _ in
            done(true)
        })
    }

    private func showLandingPause(_ paused: Bool) {
        backend?.refreshPauseObserve()
        setPaused(paused)
    }

    private func load(moment: Moment, options: [FileOption], resume: Bool) {
        var parts = ["start=\(Self.mpvTimestamp(us: moment.startUs))"]
        if let sid = moment.sid {
            parts.append("sid=\(sid)")
        }
        if let aid = moment.aid {
            parts.append("aid=\(aid)")
        }
        parts.append("sub-visibility=yes")
        for option in options {
            parts.append("\(option.name)=\(option.value)")
        }
        parts.append("pause=\(resume ? "no" : "yes")")
        let optionString = parts.joined(separator: ",")
        loadingFile = moment.file
        late = nil
        land(
            ["loadfile", moment.file, "replace", "-1", optionString],
            on: .onRestart,
            loading: true
        ) { [weak self] in
            guard let self else { return }
            if self.late == nil {
                self.onShows?(moment.file)
            }
            self.finish(.opened(paused: !resume))
        }
    }

    private func seekTo(moment: Moment, options: [FileOption], resume: Bool) {
        let reload: (String) -> Void = { [weak self] _ in
            self?.load(moment: moment, options: options, resume: resume)
        }
        var settings: [(String, MpvValue)] = []
        if let sid = moment.sid {
            settings.append(("sid", .int(Int64(clamping: sid))))
        }
        if let aid = moment.aid {
            settings.append(("aid", .int(Int64(clamping: aid))))
        }
        settings.append(("sub-visibility", .bool(true)))
        setProperties(settings, then: { [weak self] in
            guard let self else { return }
            self.land(
                ["seek", Self.mpvTimestamp(us: moment.startUs), "absolute+exact"],
                on: .onRestart,
                loading: false,
                then: { [weak self] in
                    guard let self else { return }
                    if self.late == nil {
                        self.onShows?(moment.file)
                    }
                    self.opened(resume: resume)
                },
                refused: reload
            )
        }, refused: reload)
    }

    private func runPlayback(_ playback: Playback) {
        read("time-pos", then: { [weak self] _ in
            guard let self else { return }
            switch playback {
            case .pause:
                self.ask(["cycle", "pause"]) { [weak self] _ in
                    self?.wherePlayback()
                }
            case let .seek(seconds):
                self.land(["seek", "\(seconds)", "relative+exact"], on: .onRestart, loading: false) { [weak self] in
                    self?.wherePlayback()
                }
            case .nextFrame:
                self.land(["frame-step"], on: .onPosition, loading: false) { [weak self] in
                    self?.wherePlayback()
                }
            case .previousFrame:
                self.land(["frame-back-step"], on: .onRestart, loading: false) { [weak self] in
                    self?.wherePlayback()
                }
            case let .setAudio(aid):
                self.setProperty("aid", value: .int(Int64(clamping: aid)), then: { [weak self] _ in
                    self?.wherePlayback()
                })
            }
        }, missing: { [weak self] in
            guard let self else { return }
            self.read("path", then: { [weak self] _ in
                guard let self else { return }
                if case .pause = playback {
                    self.ask(["cycle", "pause"]) { [weak self] _ in
                        guard let self else { return }
                        self.read("pause") { [weak self] pauseValue in
                            self?.finish(.opened(paused: pauseValue?.boolValue ?? false))
                        }
                    }
                    return
                }
                self.fail(.stillOpening)
            }, missing: { [weak self] in
                self?.fail(.noFile)
            })
        })
    }

    private func close() {
        let stop: (PlayerError?) -> Void = { [weak self] said in
            guard let self else { return }
            self.stopWaitingForLate()
            self.ask(["stop"]) { [weak self] _ in
                guard let self else { return }
                self.positionMissing = true
                self.setClock("")
                self.finish(.closed(error: said))
            }
        }
        read("path", then: { _ in
            stop(nil)
        }, refused: { _ in
            stop(.notOpen)
        })
    }

    private func allocateID() -> UInt64 {
        let id = nextID
        nextID &+= 1
        return id
    }

    private func request(then: @escaping (MpvValue?) -> Void, refused: ((String) -> Void)?) -> UInt64 {
        let id = allocateID()
        asked = id
        onAnswer = then
        onRefused = refused
        unansweredTimer.start(after: answerDuration) { [weak self] in
            self?.noAnswer()
        }
        return id
    }

    private func ask(_ args: [String], then: @escaping (MpvValue?) -> Void, refused: ((String) -> Void)? = nil) {
        backend?.command(args, replyID: request(then: then, refused: refused))
    }

    private func setProperty(
        _ name: String,
        value: MpvValue,
        then: @escaping (MpvValue?) -> Void,
        refused: ((String) -> Void)? = nil
    ) {
        backend?.setProperty(name, value: value, replyID: request(then: then, refused: refused))
    }

    private func setProperties(
        _ properties: [(String, MpvValue)],
        then: @escaping () -> Void,
        refused: ((String) -> Void)? = nil
    ) {
        guard let (name, value) = properties.first else {
            then()
            return
        }
        let rest = Array(properties.dropFirst())
        setProperty(name, value: value, then: { [weak self] _ in
            self?.setProperties(rest, then: then, refused: refused)
        }, refused: refused)
    }

    private func read(
        _ property: String,
        then: @escaping (MpvValue?) -> Void,
        missing: (() -> Void)? = nil,
        refused: ((String) -> Void)? = nil
    ) {
        let id = request(then: then, refused: { [weak self] error in
            guard let self else { return }
            if let missing, error == Self.unavailableError {
                missing()
            } else if let refused {
                refused(error)
            } else {
                self.fail(.mpv(error))
            }
        })
        backend?.getProperty(property, replyID: id)
    }

    private func land(
        _ move: [String],
        on landing: Landing,
        loading: Bool,
        then: @escaping () -> Void,
        refused: ((String) -> Void)? = nil
    ) {
        ask(move, then: { [weak self] _ in
            guard let self else { return }
            self.landing = landing
            self.loading = loading
            self.onLanded = then
            self.settling = true
            self.settleTimer.start(after: self.settleDuration) { [weak self] in
                guard let self else { return }
                if self.loading {
                    self.late = self.loadingFile
                    self.lateResumes = self.resumes ?? false
                }
                self.landed()
            }
        }, refused: refused)
    }

    private func landed() {
        guard settling else { return }
        settleTimer.cancel()
        settling = false
        let callback = onLanded
        onLanded = nil
        callback?()
    }

    private func wherePlayback() {
        read("pause") { [weak self] pauseValue in
            guard let self else { return }
            let paused = pauseValue?.boolValue ?? false
            self.read("time-pos") { [weak self] timeValue in
                guard let self else { return }
                let seconds = timeValue?.doubleValue ?? 0.0
                self.finish(.played(state: PlayState(paused: paused, atMs: Self.milliseconds(from: seconds))))
            }
        }
    }

    private func noAnswer() {
        asked = 0
        onAnswer = nil
        onRefused = nil
        fail(.noAnswer)
    }

    private func notReady() {
        guard waiting != nil else { return }
        waiting = nil
        flipPlay = false
        noteOpening()
        clearHeldClock()
        onReport(.openFailed(error: .noVideo))
    }

    private func fail(_ why: PlayerError) {
        guard let currentBusy = busy else { return }
        switch currentBusy {
        case .open:
            finish(.openFailed(error: why))
        case .playback:
            finish(.playFailed(error: why))
        case .close:
            finish(.closed(error: why))
        }
    }

    private func finish(_ report: PlayerReport) {
        if late != nil, let currentBusy = busy, Self.isPause(currentBusy) {
            switch report {
            case let .opened(paused):
                lateResumes = !paused
            case let .played(state):
                lateResumes = !state.paused
            case .openFailed, .playFailed, .closed, .failed:
                break
            }
        }
        busy = nil
        noteOpening()
        switch report {
        case .openFailed, .failed:
            clearHeldClock()
        case .opened, .played, .playFailed, .closed:
            break
        }
        onReport(report)
        next()
        noteOpening()
    }

    private func setClock(_ value: String) {
        if clockText != value {
            clockText = value
        }
    }

    private func clearHeldClock() {
        if positionMissing && !isOpening {
            setClock("")
        }
    }

    private func setPaused(_ value: Bool) {
        if isPaused != value {
            isPaused = value
        }
    }

    private func setShowingVideo(_ value: Bool) {
        if isShowingVideo != value {
            isShowingVideo = value
        }
    }

    private static func isPause(_ command: PlayerCommand) -> Bool {
        if case .playback(.pause) = command {
            return true
        }
        return false
    }

    private static func milliseconds(from seconds: Double) -> Int64 {
        let scaled = seconds * 1000.0
        guard scaled.isFinite, scaled >= Double(Int64.min), scaled < Double(Int64.max) else {
            return 0
        }
        return Int64(scaled.rounded())
    }

    private static func mpvTimestamp(us: Int64) -> String {
        let clamped = max(us, 0)
        let hours = clamped / 3_600_000_000
        let minutes = (clamped / 60_000_000) % 60
        let seconds = (clamped / 1_000_000) % 60
        let micros = clamped % 1_000_000
        return "\(hours):\(padded(minutes, width: 2)):\(padded(seconds, width: 2)).\(padded(micros, width: 6))"
    }

    private static func padded(_ value: Int64, width: Int) -> String {
        let digits = String(value)
        if digits.count >= width {
            return digits
        }
        return String(repeating: "0", count: width - digits.count) + digits
    }
}

private extension PlayerCommand {
    var isOpen: Bool {
        if case .open = self {
            return true
        }
        return false
    }
}
