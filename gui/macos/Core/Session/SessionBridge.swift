import Foundation
import Observation
import os

/// Progress state for an active or completed background scan/apply job.
public enum JobProgress: Equatable, Sendable {
    case none
    case indeterminate
    case determinate(Double)

    public var isIndeterminate: Bool {
        if case .indeterminate = self {
            return true
        }
        return false
    }

    public var value: Double {
        if case let .determinate(fraction) = self {
            return fraction
        }
        return 0.0
    }

    public var fractionCompleted: Double? {
        if case let .determinate(fraction) = self {
            return fraction
        }
        return nil
    }
}

/// Active confirmation question displayed as a sheet, preserving `id` across live `Question.quit` progress updates.
public struct ActiveQuestion: Equatable, Identifiable, Sendable {
    public let id: Int
    public let presentation: QuestionPresentation

    public var kind: QuestionPresentation.Kind { presentation.kind }
    public var title: String { presentation.title }
    public var heading: String { presentation.heading }
    public var body: String { presentation.body }
    public var acceptLabel: String { presentation.acceptLabel }
    public var cancelLabel: String { presentation.cancelLabel }
    public var canPreview: Bool { presentation.canPreview }
}

/// Active ASS line-break preservation offer for the currently visible finding.
public struct LineBreakPreviewState: Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let sourceRows: [String]
    public let resultRows: [String]
    public let events: UInt64
    public let tracks: UInt64
    public let coverage: String
}

/// Owns the Rust `Session`, background event pump thread, timers, view models, and `PlayerPort` coordination.
@MainActor
@Observable
public final class SessionBridge {
    @MainActor
    private final class BridgeTimer {
        private let clock: any Clock<Duration>
        private var generation: UInt64 = 0
        private var task: Task<Void, Never>?

        init(clock: any Clock<Duration>) {
            self.clock = clock
        }

        isolated deinit {
            cancel()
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

    private final class Relay: Sendable {
        private let endEvent = OSAllocatedUnfairLock<Event?>(initialState: nil)

        func recordIfEnded(_ event: Event) {
            if case .ended = event {
                endEvent.withLock { $0 = event }
            }
        }

        func takeEnd() -> Event? {
            endEvent.withLock { slot in
                defer { slot = nil }
                return slot
            }
        }
    }

    private final class PumpHandle: @unchecked Sendable {
        private let finished = DispatchSemaphore(value: 0)
        private let thread: Thread

        init(session: Session, relay: Relay, bridge: SessionBridge) {
            let semaphore = finished
            let thread = Thread { [weak bridge] in
                defer { semaphore.signal() }
                while let event = session.nextEvent() {
                    relay.recordIfEnded(event)
                    DispatchQueue.main.async { [weak bridge] in
                        MainActor.assumeIsolated {
                            bridge?.apply(event)
                        }
                    }
                }
            }
            thread.name = "subcheck.session-pump"
            thread.qualityOfService = .userInteractive
            self.thread = thread
        }

        func start() {
            thread.start()
        }

        func join() {
            finished.wait()
        }
    }

    private struct ViewChange {
        let at: UInt64
        let path: String?
        let toVideoRow: Bool
    }

    private struct BeforeClick {
        let lastClick: UInt64
        let viewChange: ViewChange?
        var moved: Bool = false
    }

    private struct QuietView {
        let path: String
        var logs: FileLogs
    }

    private struct HeldEpisode {
        let path: String
        let logs: FileLogs
    }

    private enum DetailsOf: Equatable {
        // The finding of this number (`Summary.finding`), its episode's log under it.
        case finding(UInt64)
        // The log alone of the episode at this path, whatever finding is behind it.
        case log(path: String)
    }

    // A row menu's action, parked until review has answered the Select sent ahead of it (`at`).
    private struct PendingRowAction {
        let at: UInt64
        let key: EntryKey
        let action: () -> Void
    }

    private static let noReason = "review ended on an error that gave no reason"

    private static let emptySummary = Summary(
        hasReview: false,
        title: "",
        selected: nil,
        status: nil,
        pending: 0,
        accepted: 0,
        rejected: 0,
        applyFiles: 0,
        applyAlready: 0,
        busy: false,
        stamping: false,
        openFollows: false,
        saving: false,
        videoOpen: false,
        videoRow: nil,
        held: false,
        wakeMs: nil,
        filter: .all,
        pane: .findings,
        edit: nil,
        canPreviewLineBreak: false,
        lineBreakPreview: nil,
        question: nil,
        job: nil,
        waiting: nil,
        fileSelected: nil,
        spent: Spent(calls: 0, unreported: 0, inputTokens: 0, outputTokens: 0, priced: 0, costUsd: 0.0),
        ofPaths: false,
        viewPaths: [],
        lastFind: nil,
        answered: 0
    )

    public let findings = FindingsModel()
    public let sidebar = SidebarModels()
    public let detail = DetailViewModel()
    public let sample = DetailViewModel()
    public let player: PlayerPort
    public let settings: AppSettings

    public private(set) var fatalText: String = ""
    public private(set) var activeQuestion: ActiveQuestion?
    public private(set) var questionId: Int = 0
    public private(set) var videoLabel: String = ""
    public private(set) var following: Bool
    /// Goes up each time the details come to show something else, and go to their top: another
    /// finding, or an episode's log in a finding's place or the finding back in the log's. The same
    /// finding checked again, joined in its row by another episode's, or shown for its row and then
    /// for its member, leaves it. A finding that comes to show while a wording is being written,
    /// whose field is to stay in view, is counted once the edit ends.
    public private(set) var detailsMoves = 0
    public var findNoMatch: Bool = false

    @ObservationIgnored private let selector: [String]
    @ObservationIgnored private let quitWaitDuration: Duration
    @ObservationIgnored private let onStdout: (String) -> Void
    @ObservationIgnored private let onStderr: (String) -> Void
    @ObservationIgnored private let onFinished: (Int32) -> Void

    @ObservationIgnored private let loading = LoadingFlag(
        showAfter: .milliseconds(500),
        hideAfter: .milliseconds(100)
    )
    @ObservationIgnored private let quitWaitTimer: BridgeTimer
    @ObservationIgnored private let wakeTimer: BridgeTimer

    @ObservationIgnored private var session: Session?
    @ObservationIgnored private var relay: Relay?
    @ObservationIgnored private var pump: PumpHandle?

    private var summary: Summary = emptySummary
    private var logs: FileLogs?
    private var selectedEntry: EntryKey?
    @ObservationIgnored private var detailsOf: DetailsOf?
    private var quiet: QuietView?
    private var heldEpisode: HeldEpisode?
    private var episodeSwitchUntil: UInt64?
    private var viewChange: ViewChange?
    private var lastClick: UInt64 = 0
    private var beforeClick: BeforeClick?
    private var openFollows = false
    private var heldForOpen = false
    private var videoClosed = false
    private var opened = false
    private var quitting = false
    private var done = false
    private var launchNote = ""

    @ObservationIgnored private var lastFindSeq: UInt64 = 0
    @ObservationIgnored private var quitAskAt: UInt64?
    @ObservationIgnored private var stopQuitAt: UInt64?
    @ObservationIgnored private var wokeFor: Int64?
    @ObservationIgnored private var pendingRowAction: PendingRowAction?

    @ObservationIgnored internal private(set) var asked: UInt64 = 0
    @ObservationIgnored internal var actionInterceptor: ((Action) -> Bool)?

    public init(
        selector: [String],
        player: PlayerPort,
        settings: AppSettings,
        quitWait: Duration = .seconds(10),
        onStdout: @escaping (String) -> Void,
        onStderr: @escaping (String) -> Void,
        onFinished: @escaping (Int32) -> Void
    ) {
        self.selector = selector
        self.player = player
        self.settings = settings
        self.quitWaitDuration = quitWait
        self.onStdout = onStdout
        self.onStderr = onStderr
        self.onFinished = onFinished
        self.following = settings.videoFollows
        sidebar.setNoFindingsLast(settings.noFindingsLast)

        let clock = ContinuousClock()
        self.quitWaitTimer = BridgeTimer(clock: clock)
        self.wakeTimer = BridgeTimer(clock: clock)

        let existingOnReport = player.onReport
        player.onReport = { [weak self] report in
            existingOnReport(report)
            self?.report(report)
        }
        let existingOnShows = player.onShows
        player.onShows = { [weak self] file in
            existingOnShows?(file)
            guard let self, !self.videoClosed else {
                return
            }
            self.nameVideo(self.sidebar.fileLabel(of: file) ?? "")
        }

        sample.apply(detail: DetailNow(detail: Self.sampleFinding()), logs: nil)
        observePlayerOpening()
        observeSettings()
    }

    isolated deinit {
        if let end = letGo() {
            say(end)
        }
    }

    // MARK: - Lifecycle

    /// Opens the session, launches the dedicated blocking event pump thread, and sends initial follow setting.
    public func start() {
        guard session == nil else {
            return
        }
        let openedSession = Session.open(selector: selector, karaoke: false)
        session = openedSession
        wokeFor = nil
        let newRelay = Relay()
        relay = newRelay
        let newPump = PumpHandle(session: openedSession, relay: newRelay, bridge: self)
        pump = newPump
        newPump.start()
        send(.setFollowing(on: followsSetting()))
    }

    /// Stores a startup warning (such as login shell import notes) appended to fatal dialogs.
    public func setLaunchNote(_ note: String) {
        launchNote = note
    }

    /// Updates `settings.videoFollows` and sends `Action.setFollowing` to an active session.
    public func setFollowing(_ on: Bool) {
        if settings.videoFollows != on {
            settings.videoFollows = on
        }
        guard on != following else {
            return
        }
        following = on
        if session != nil {
            send(.setFollowing(on: on))
        }
    }

    // MARK: - Observed State

    public var hasReview: Bool {
        opened && summary.hasReview
    }

    public var title: String {
        if !opened {
            return "subcheck"
        }
        return summary.hasReview ? summary.title : "Subcheck"
    }

    public var counts: String {
        guard hasReview else {
            return ""
        }
        return Words.reviewCounts(
            pending: summary.pending,
            accepted: summary.accepted,
            rejected: summary.rejected
        )
    }

    public var toolbarSubtitle: String {
        guard opened else {
            return ""
        }
        if !hasReview {
            return jobRunning ? jobText : ""
        }
        return JobWords.toolbarSummary(job: summary.job, waiting: summary.waiting, counts: counts)
    }

    public var heading: String {
        hasReview ? sidebar.listHeading : ""
    }

    public var statusLine: String {
        if quitting {
            return "Quitting: waiting for review to end"
        }
        if !opened {
            return "Opening…"
        }
        return summary.status.map(StatusWords.describe) ?? ""
    }

    public var emptyWords: String {
        guard hasReview, findings.rows.isEmpty else {
            return ""
        }
        return summary.pending + summary.accepted + summary.rejected == 0
            ? "No findings in this run"
            : "No findings under this filter"
    }

    public var selected: Int? {
        summary.selected.map(Int.init)
    }

    /// The number of the finding the details are of (`Summary.finding`), also while an episode's log
    /// is in its place.
    public var shownFinding: UInt64 {
        summary.finding
    }

    public var editing: Bool {
        summary.edit != nil
    }

    public var editText: String {
        summary.edit?.wording ?? ""
    }

    public var showingEpisode: Bool {
        showsQuietEpisode()
    }

    public var episodeName: String {
        if showsQuietEpisode(), let quiet {
            return sidebar.fileLabel(of: quiet.path) ?? ""
        }
        if showsHeldEpisode(), let heldEpisode {
            return sidebar.fileLabel(of: heldEpisode.path) ?? ""
        }
        return liveEpisodeName()
    }

    public var episodeLog: [String] {
        guard !episodeName.isEmpty else {
            return []
        }
        let activeLogs: FileLogs? = if showsQuietEpisode() {
            quiet?.logs
        } else if showsHeldEpisode() {
            heldEpisode?.logs
        } else {
            logs
        }
        guard let activeLogs else {
            return []
        }
        var lines = activeLogs.log
        if !activeLogs.applyLog.isEmpty {
            lines.append("")
            lines.append(contentsOf: activeLogs.applyLog)
        }
        return lines
    }

    public var videoLoading: Bool {
        loading.isShowing
    }

    public var videoWaits: Bool {
        waitingForVideo()
    }

    public var opensPlaying: Bool {
        guard waitingForVideo() else {
            return false
        }
        let held = summary.stamping ? summary.held : (openFollows && heldForOpen)
        return held || (player.landsPlaying() ?? false)
    }

    public var videoPaused: Bool {
        !player.isShowingVideo || player.isPaused
    }

    public var showsPlay: Bool {
        videoWaits ? (videoPaused && !opensPlaying) : videoPaused
    }

    public var canPlayPause: Bool {
        hasReview && (!showsQuietEpisode() || summary.videoOpen)
    }

    public var canAccept: Bool {
        hasReview && !quitting && !showsQuietEpisode() && detail.shown
    }

    public var canDecide: Bool {
        canAccept && !editing
    }

    public var canEdit: Bool {
        guard let row = selected, let entry = findings.entry(at: row) else {
            return false
        }
        return entry.editable
    }

    public var canPreviewLineBreak: Bool {
        summary.canPreviewLineBreak && lineBreakFindingVisible()
    }

    public var canCopy: Bool {
        guard let row = selected else {
            return false
        }
        return canCopyAt(row)
    }

    public func canCopyAt(_ index: Int) -> Bool {
        findings.entry(at: index)?.check == .llm
    }

    public var canExpand: Bool {
        guard let row = selected, let entry = findings.entry(at: row) else {
            return false
        }
        return entry.isMember || entry.total > 1
    }

    public var expanded: Bool {
        guard let row = selected, let entry = findings.entry(at: row) else {
            return false
        }
        return entry.isMember || entry.expanded
    }

    public var canStartScan: Bool {
        !quitting && opened && !editing && !summary.busy && fatalText.isEmpty
    }

    public var canRecheck: Bool {
        hasReview && !quitting && !editing && !jobApplying && !jobPreparing && !jobCancelling
            && !activeEpisodePath().isEmpty
    }

    public var canApply: Bool {
        hasReview && !quitting && !editing && !summary.busy && summary.accepted > 0
    }

    public var canOpenApply: Bool {
        !quitting && opened && !editing && !summary.busy && fatalText.isEmpty
    }

    public var applyFixesCount: UInt64 {
        hasReview ? summary.accepted : 0
    }

    public var applyFilesCount: UInt64 {
        hasReview ? summary.applyFiles : 0
    }

    public var applyAlreadyCount: UInt64 {
        hasReview ? summary.applyAlready : 0
    }

    public var jobRunning: Bool {
        summary.busy
    }

    public var jobApplying: Bool {
        switch summary.job {
        case .preparingApply?, .applying?:
            true
        default:
            false
        }
    }

    public var jobMutatingApply: Bool {
        switch summary.job {
        case let .preparingApply(kind, _)?, let .applying(kind, _, _, _, _, _)?:
            kind == .apply
        default:
            false
        }
    }

    public var jobPreparing: Bool {
        switch summary.job {
        case .preparingScan?, .preparingApply?:
            true
        default:
            false
        }
    }

    public var jobCancelling: Bool {
        Self.computeJobProgress(summary.job, busy: summary.busy).cancelling
    }

    public var jobProgress: JobProgress {
        Self.computeJobProgress(summary.job, busy: summary.busy).progress
    }

    public var jobText: String {
        summary.job.map { JobWords.jobSummary($0, waiting: summary.waiting) } ?? ""
    }

    public var applyCommands: [String] {
        Self.extractApplyExport(summary.job).commands
    }

    public var applyCheckHint: String {
        Self.extractApplyExport(summary.job).checkHint
    }

    public var lineBreakPreview: LineBreakPreviewState? {
        guard lineBreakFindingVisible(), let preview = summary.lineBreakPreview else {
            return nil
        }
        let events = Words.counted(preview.events, one: "event", many: "events")
        let tracks = Words.counted(preview.tracks, one: "track", many: "tracks")
        return LineBreakPreviewState(
            id: preview.id,
            sourceRows: preview.sourceRows,
            resultRows: preview.resultRows,
            events: preview.events,
            tracks: preview.tracks,
            coverage: "\(events) across \(tracks)"
        )
    }

    public var spentLines: [String] {
        JobWords.spentLines(summary.spent)
    }

    public var switchLabel: String {
        summary.ofPaths ? "Show Newest Check" : "Show Folders"
    }

    // MARK: - Actions

    public func select(index: Int) {
        guard let key = findings.key(at: index) else {
            return
        }
        send(.select(key: key))
        leaveQuietEpisode()
    }

    /// Runs `action`, which acts on review's selection (accept, reject, edit, clear, play), for the row `key` names.
    ///
    /// Review decides the finding it has selected, whichever row the menu was opened on, so the
    /// action runs only once review is known to have that row selected: at once when it has
    /// answered everything asked, is saving nothing and its selection is the row, else after its
    /// answer to a Select sent here, and then only if the selection did land on the row. While a
    /// decision is being saved it is already answered, but the selection moves on only once the
    /// save is done, ahead of any action sent meanwhile. Review refuses a Select for
    /// a row its list no longer shows, and with a question open takes one only as letting the
    /// question go: either way the action is dropped rather than run on another finding. It is
    /// dropped too when the person does anything else before that answer comes.
    public func performOnRow(key: EntryKey, action: @escaping () -> Void) {
        pendingRowAction = nil
        guard session != nil, !quitting, quitAskAt == nil, summary.question == nil,
              let index = findings.index(of: key)
        else {
            return
        }
        if summary.answered >= asked, !summary.saving, selected == index, !showsQuietEpisode() {
            action()
            return
        }
        send(.select(key: key))
        leaveQuietEpisode()
        pendingRowAction = PendingRowAction(at: asked, key: key, action: action)
    }

    public func move(by offset: Int) {
        send(.move(by: Int32(clamping: offset)))
        leaveQuietEpisode()
    }

    public func toggle() {
        send(.toggle)
    }

    public func toggleRow(index: Int) {
        guard let key = findings.key(at: index) else {
            return
        }
        send(.toggleEntry(key: key))
        leaveQuietEpisode()
    }

    public func find(query: String, back: Bool) {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return
        }
        send(.find(query: trimmed, back: back))
    }

    public func setFilter(_ filter: Filter) {
        send(.setFilter(filter: filter))
    }

    public func cycleFilter() {
        send(.setFilter(filter: sidebar.nextFilter))
    }

    public func nextEpisode() {
        send(.nextFile)
        leaveQuietEpisode()
    }

    public func previousEpisode() {
        send(.previousFile)
        leaveQuietEpisode()
    }

    public func accept() {
        send(.accept)
    }

    public func reject() {
        send(.reject)
    }

    public func clear() {
        send(.clear)
    }

    public func undo() {
        send(.undo)
        leaveQuietEpisode()
    }

    public func edit() {
        guard session != nil else {
            return
        }
        send(.edit)
    }

    public func reword(_ wording: String) {
        send(.reword(wording: wording))
    }

    public func cancelEdit() {
        send(.cancelEdit)
    }

    public func previewLineBreak() {
        guard canPreviewLineBreak else {
            return
        }
        send(.previewLineBreak)
    }

    public func useLineBreak(_ previewID: UInt64? = nil) {
        if let id = matchingLineBreakPreviewID(previewID) {
            send(.useLineBreak(preview: id))
        }
    }

    public func cancelLineBreak(_ previewID: UInt64? = nil) {
        if let id = matchingLineBreakPreviewID(previewID) {
            send(.cancelLineBreak(preview: id))
        }
    }

    private func matchingLineBreakPreviewID(_ previewID: UInt64?) -> UInt64? {
        guard let preview = lineBreakPreview else {
            return nil
        }
        if let previewID, previewID != preview.id {
            return nil
        }
        return preview.id
    }

    public func switchView() {
        send(.switchView)
    }

    public func openView(_ selector: [String]) {
        send(.openView(selector: selector))
    }

    public func openFolder(_ path: String) {
        guard !path.isEmpty else {
            return
        }
        send(.openFolder(folder: path))
    }

    public func startScan(_ request: ScanRequest) {
        let paths = request.paths.filter { !$0.isEmpty }
        guard !paths.isEmpty else {
            return
        }
        let trimmedLlm = request.llm?.trimmingCharacters(in: .whitespacesAndNewlines)
        let llm = (trimmedLlm?.isEmpty == false) ? trimmedLlm : nil
        let normalized = ScanRequest(
            paths: paths,
            llm: llm,
            langs: request.langs,
            force: request.force,
            asrEnabled: request.asrEnabled,
            asrOnly: request.asrOnly
        )
        send(.startScan(request: normalized))
    }

    public func runApply(_ request: ApplyRequest) {
        send(.runApply(request: request))
    }

    public func previewFixes(karaoke: Bool = false) {
        send(
            .runApply(
                request: ApplyRequest(
                    target: .current,
                    mode: .dryRun,
                    karaoke: karaoke
                )
            )
        )
    }

    public func recheckCurrent() {
        let path = activeEpisodePath()
        guard !path.isEmpty else {
            return
        }
        send(.recheckFile(path: path))
    }

    public func recheckPath(_ path: String) {
        guard !path.isEmpty else {
            return
        }
        send(.recheckFile(path: path))
    }

    public func cancelJob() {
        guard session != nil, !quitting else {
            return
        }
        send(.cancelJob)
    }

    public func play() {
        send(.play)
    }

    public func playRetimeCue(_ cueIndex: UInt64) {
        send(.playRetimeCue(cueIndex: cueIndex))
    }

    public func toggleRetimeSkip(_ cueIndex: UInt64) {
        send(.toggleRetimeSkip(cueIndex: cueIndex))
    }

    public func closePlayer() {
        send(.closePlayer)
    }

    public func playPause(mayOpen: Bool = true) {
        guard canPlayPause else {
            return
        }
        let greyed = showsQuietEpisode()
        send(.playPause(showsPlay: showsPlay, mayOpen: mayOpen && !greyed))
        if greyed && viewChange == nil {
            viewChange = ViewChange(at: asked, path: nil, toVideoRow: true)
        }
    }

    public func seek(seconds: Int) {
        playback(.seek(Int32(clamping: seconds)))
    }

    public func previousFrame() {
        playback(.previousFrame)
    }

    public func nextFrame() {
        playback(.nextFrame)
    }

    public func answerQuestion(_ yes: Bool) {
        if yes, case .quit? = summary.question {
            guard session != nil, !quitting else {
                return
            }
            quitting = true
            quitAskAt = nil
            send(.interrupt)
            if session != nil {
                stopQuitAt = asked
                startQuitWait()
            }
            return
        }
        send(.answer(yes: yes))
    }

    public func previewFromApplyQuestion() {
        send(.answer(yes: false))
        send(.apply(dryRun: true))
    }

    public func selectEpisode(path: String) {
        guard let item = sidebar.episodes.first(where: { $0.path == path }) else {
            return
        }
        if !sidebar.hasNoFindings(atSourceIndex: item.sourceIndex) {
            send(.selectFile(path: path))
            send(.showFileFindings)
            episodeSwitchUntil = asked
            leaveQuietEpisode()
            return
        }
        send(.selectFile(path: path))
        beforeClick = BeforeClick(lastClick: lastClick, viewChange: viewChange)
        lastClick = asked
        viewChange = ViewChange(at: asked, path: path, toVideoRow: false)
    }

    public func currentEpisodePath() -> String? {
        let path = activeEpisodePath()
        return path.isEmpty ? nil : path
    }

    public func currentReviewPaths() -> [String] {
        guard hasReview else {
            return []
        }
        return summary.viewPaths.isEmpty ? sidebar.allFilePaths : summary.viewPaths
    }

    public func quit() {
        if !fatalText.isEmpty {
            dismissFatal()
            return
        }
        guard session != nil, !quitting else {
            return
        }
        let askingQuit: Bool = if case .quit? = summary.question { true } else { false }
        if askingQuit || quitAskAt != nil {
            return
        }
        if summary.busy {
            send(.interrupt)
            if session != nil {
                quitAskAt = asked
                startQuitWait()
            }
            return
        }
        quitting = true
        updateQuestion(nil, forceNewId: false)
        send(.interrupt)
        if session != nil {
            startQuitWait()
        }
    }

    public func dismissFatal() {
        if !fatalText.isEmpty {
            finish(1)
        }
    }

    // MARK: - Event Application

    internal func apply(_ event: Event) {
        guard session != nil else {
            return
        }
        switch event {
        case let .changed(rows, summary, detail, files, logs, folders):
            changed(
                rows: rows,
                nextSummary: summary,
                detailNow: detail,
                filesSplice: files,
                logsNow: logs,
                folders: folders
            )
        case let .answered(count):
            answered(count)
        case let .player(command):
            handOver(command)
        case let .ended(fatal, outro):
            ended(fatal: fatal, outro: outro)
        }
    }

    private func changed(
        rows: Splice?,
        nextSummary: Summary,
        detailNow: DetailNow?,
        filesSplice: FilesSplice?,
        logsNow: LogsNow?,
        folders: [FolderView]?
    ) {
        // Capture the live episode before `sidebar`, `logs`, `summary`, and `detail` advance so
        // `SelectFile`'s intermediate answer can hold it while awaiting `ShowFileFindings`.
        var prev: HeldEpisode?
        if episodeSwitchUntil != nil, hasReview, !showsQuietEpisode(), let currentLogs = logs,
           !liveEpisodeName().isEmpty, let file = selectedFile() {
            prev = HeldEpisode(path: file, logs: currentLogs)
        }
        if let rows {
            let nextKey = Self.postSpliceSelectedKey(
                rows: findings.rows,
                splice: rows,
                selected: nextSummary.selected
            )
            guard findings.apply(rows, selectedKey: nextKey) else {
                fail("the list is out of step with review")
                return
            }
        }
        if let filesSplice {
            guard sidebar.applyFiles(filesSplice, noFindingsLast: settings.noFindingsLast) else {
                fail("the episodes are out of step with review")
                return
            }
        }
        if let folders {
            sidebar.applyFolders(folders)
        }
        if let detailNow {
            detail.apply(detail: detailNow, logs: nil)
        }
        if let logsNow {
            logs = logsNow.logs
        }

        let asking = summary.question != nil
        summary = nextSummary

        if rows == nil {
            let nextSelectedIndex = nextSummary.selected.map(Int.init)
            if findings.selectedIndex != nextSelectedIndex {
                findings.selectedIndex = nextSelectedIndex
            }
        }

        clearAnsweredQuitAsk()

        let hasQuitQuestion: Bool = if case .quit? = summary.question { true } else { false }
        var staleStopTick = false
        var reopenedQuitFromStop = false
        if quitting && hasQuitQuestion {
            if stopQuitAt == nil || summary.answered >= stopQuitAt! {
                reopenedQuitFromStop = stopQuitAt != nil
                quitting = false
                stopQuitAt = nil
                quitWaitTimer.cancel()
            } else {
                staleStopTick = true
            }
        }
        let shownQuestion: Question? = (!quitting || hasQuitQuestion) ? summary.question : nil
        if !staleStopTick {
            updateQuestion(shownQuestion, forceNewId: reopenedQuitFromStop)
        }

        openFollows = summary.openFollows
        if summary.stamping {
            heldForOpen = summary.held
        } else if !openFollows {
            heldForOpen = false
        }
        noteWait()

        sidebar.applySummary(summary)
        opened = true

        var findMatched = false
        if let lastFind = summary.lastFind, lastFind.seq > lastFindSeq {
            lastFindSeq = lastFind.seq
            findNoMatch = !lastFind.matched
            findMatched = lastFind.matched
        }

        let nextEntry = selected.flatMap { findings.key(at: $0) }
        let moved = nextEntry != selectedEntry
        selectedEntry = nextEntry

        _ = settleView(moved: moved || findMatched, asking: asking)
        if !hasReview || (episodeSwitchUntil.map { summary.answered >= $0 } ?? true) {
            episodeSwitchUntil = nil
            heldEpisode = nil
        } else if showsQuietEpisode() || !liveEpisodeName().isEmpty {
            heldEpisode = nil
        } else if !(heldEpisode != nil && showsHeldEpisode()) {
            if let prev, let label = sidebar.fileLabel(of: prev.path), detail.isOf(label) {
                heldEpisode = prev
            } else {
                heldEpisode = nil
            }
        }
        detail.setApplyingMutating(jobMutatingApply)
        syncDetailEpisodeAndLogs()
        settleDetails()
        markEpisode()
        setWake()
        settleRowAction()
    }

    private func answered(_ count: UInt64) {
        let asking = summary.question != nil
        summary.answered = count
        clearAnsweredQuitAsk()
        var clearedHeld = false
        if let until = episodeSwitchUntil, summary.answered >= until {
            episodeSwitchUntil = nil
            if heldEpisode != nil {
                heldEpisode = nil
                clearedHeld = true
            }
        }
        let settled = settleView(moved: false, asking: asking)
        if settled.changed || clearedHeld {
            syncDetailEpisodeAndLogs()
            settleDetails()
            markEpisode()
            if settled.changed {
                setWake()
            }
        }
        settleRowAction()
    }

    // Run as each event is applied: the parked row action goes ahead once review has answered its
    // Select with the selection on its row, and is dropped when a question opened meanwhile (the
    // Select only let it go, or the action would) or the selection is anywhere else.
    private func settleRowAction() {
        guard let pending = pendingRowAction else {
            return
        }
        if summary.question != nil {
            pendingRowAction = nil
            return
        }
        guard summary.answered >= pending.at else {
            return
        }
        pendingRowAction = nil
        if let index = findings.index(of: pending.key), selected == index {
            pending.action()
        }
    }

    private func clearAnsweredQuitAsk() {
        if let qAsk = quitAskAt, summary.answered >= qAsk {
            quitWaitTimer.cancel()
            quitAskAt = nil
        }
    }

    private func settleView(moved: Bool, asking: Bool) -> (changed: Bool, shown: Bool) {
        let file = selectedFile()
        let beforePath = quiet?.path
        func isDue() -> Bool {
            guard let vc = viewChange else {
                return false
            }
            return summary.answered >= vc.at && !summary.saving
        }

        var movedAside = false
        if isDue(), let vc = viewChange, vc.path != nil, asking {
            if let aside = beforeClick {
                beforeClick = nil
                lastClick = aside.lastClick
                viewChange = aside.viewChange
                movedAside = aside.moved
            } else {
                viewChange = nil
            }
        }

        var shown = false
        var due = isDue()
        if due, let vc = viewChange, vc.toVideoRow,
           !(summary.videoRow != nil && summary.videoRow == summary.selected) {
            viewChange = nil
            due = false
        }
        if due, let vc = viewChange {
            let path = vc.path
            viewChange = nil
            beforeClick = nil
            shown = showView(path: path, file: file)
        } else if moved && summary.answered >= lastClick {
            quiet = nil
        } else if moved && beforeClick != nil && summary.answered >= beforeClick!.lastClick {
            beforeClick!.moved = true
        }
        if movedAside {
            quiet = nil
            shown = false
        }
        if var activeQuiet = quiet, let logs, file == activeQuiet.path {
            activeQuiet.logs = logs
            quiet = activeQuiet
        }
        if let activeQuiet = quiet, viewChange == nil, file != activeQuiet.path {
            quiet = nil
        }
        return (shown || beforePath != quiet?.path, shown)
    }

    private func showView(path: String?, file: String?) -> Bool {
        quiet = nil
        if let path, let logs, file == path {
            quiet = QuietView(path: path, logs: logs)
        }
        return showsQuietEpisode()
    }

    private func syncDetailEpisodeAndLogs() {
        if showsQuietEpisode(), let quiet {
            let label = sidebar.fileLabel(of: quiet.path) ?? ""
            detail.showEpisodeAlone(label: label, logs: quiet.logs)
            return
        }
        detail.clearEpisodeAlone()
        let gatedLogs: FileLogs? = if episodeName.isEmpty {
            nil
        } else if showsHeldEpisode() {
            heldEpisode?.logs
        } else {
            logs
        }
        detail.apply(detail: nil, logs: LogsNow(logs: gatedLogs))
    }

    private func settleDetails() {
        let quietPath = showsQuietEpisode() ? quiet?.path : nil
        if quietPath == nil, editing {
            return
        }
        let now = quietPath.map(DetailsOf.log) ?? .finding(summary.finding)
        if now != detailsOf {
            detailsOf = now
            detailsMoves += 1
        }
    }

    private func activeEpisodePath() -> String {
        guard hasReview else {
            return ""
        }
        if showsQuietEpisode(), let quiet {
            return quiet.path
        }
        if showsHeldEpisode(), let heldEpisode {
            return heldEpisode.path
        }
        if !liveEpisodeName().isEmpty, let file = selectedFile() {
            return file
        }
        return detail.file
    }

    private func markEpisode() {
        let path = activeEpisodePath()
        sidebar.follow(path.isEmpty ? nil : path)
    }

    private func updateQuestion(_ question: Question?, forceNewId: Bool) {
        let next = question.map(JobWords.questionCopy)
        let kindChanged = next != nil && next?.kind != activeQuestion?.kind
        if kindChanged || (forceNewId && next != nil) {
            questionId += 1
        }
        if let next {
            activeQuestion = ActiveQuestion(id: questionId, presentation: next)
        } else {
            activeQuestion = nil
        }
    }

    private func showsQuietEpisode() -> Bool {
        guard let quiet, sidebar.fileLabel(of: quiet.path) != nil else {
            return false
        }
        return viewChange != nil || selectedFile() == quiet.path
    }

    private func showsHeldEpisode() -> Bool {
        guard !showsQuietEpisode(), let heldEpisode else {
            return false
        }
        guard let label = sidebar.fileLabel(of: heldEpisode.path) else {
            return false
        }
        return detail.isOf(label)
    }

    private func liveEpisodeName() -> String {
        guard let fileSelected = summary.fileSelected,
              logs != nil,
              let label = sidebar.fileLabel(atSourceIndex: Int(fileSelected)),
              detail.isOf(label)
        else {
            return ""
        }
        return label
    }

    private func lineBreakFindingVisible() -> Bool {
        !quitting && detail.shown && !editing && !showsQuietEpisode() && summary.answered >= lastClick
    }

    private func selectedFile() -> String? {
        guard let fileSelected = summary.fileSelected else {
            return nil
        }
        return sidebar.filePath(atSourceIndex: Int(fileSelected))
    }

    private func leaveQuietEpisode() {
        viewChange = ViewChange(at: asked, path: nil, toVideoRow: false)
        beforeClick = nil
    }

    private func handOver(_ command: PlayerCommand) {
        switch command {
        case .open:
            openFollows = false
            heldForOpen = false
            videoClosed = false
        case .close:
            videoClosed = true
            nameVideo("")
        case .playback:
            break
        }
        player.run(command)
        noteWait()
    }

    private func nameVideo(_ name: String) {
        if name != videoLabel {
            videoLabel = name
        }
    }

    private func setWake() {
        if let wakeMs = summary.wakeMs, wakeMs != wokeFor {
            let left = Self.msUntil(wakeMs)
            wakeTimer.start(after: .milliseconds(left)) { [weak self] in
                self?.wakeReview()
            }
        } else {
            wakeTimer.cancel()
        }
    }

    private func wakeReview() {
        guard let wakeMs = summary.wakeMs, !quitting, !showsQuietEpisode() else {
            return
        }
        let left = Self.msUntil(wakeMs)
        if left > 0 {
            wakeTimer.start(after: .milliseconds(left)) { [weak self] in
                self?.wakeReview()
            }
            return
        }
        wokeFor = wakeMs
        send(.wake)
    }

    private func waitingForVideo() -> Bool {
        (session != nil && (summary.stamping || openFollows)) || player.isOpening
    }

    private func noteWait() {
        loading.setWaiting(waitingForVideo())
    }

    private func startQuitWait() {
        quitWaitTimer.start(after: quitWaitDuration) { [weak self] in
            self?.giveUp()
        }
    }

    private func playback(_ playback: Playback) {
        send(.playback(playback: playback))
    }

    private func send(_ action: Action) {
        guard let session else {
            return
        }
        // Anything else the person asks for, a quit included, drops a parked row action: it was
        // meant for the list as it stood. The bridge's own two actions are not the person's.
        switch action {
        case .setFollowing, .wake:
            break
        default:
            pendingRowAction = nil
        }
        asked += 1
        if let actionInterceptor, !actionInterceptor(action) {
            return
        }
        session.send(action: action)
    }

    private func report(_ report: PlayerReport) {
        guard let session else {
            return
        }
        session.report(report: report)
    }

    private func ended(fatal: String?, outro: [String]) {
        _ = letGo()
        say(outro: outro)
        if let fatal {
            fail(fatal)
            return
        }
        if summary.hasReview {
            let line = Words.countsLine(
                title: summary.title,
                accepted: summary.accepted,
                rejected: summary.rejected,
                pending: summary.pending
            )
            onStdout("\(line)\n")
        }
        finish(0)
    }

    private func fail(_ why: String) {
        if let end = letGo() {
            say(end)
        }
        let said = why.isEmpty ? Self.noReason : why
        onStderr("subcheck-macos: \(said)\n")
        fatalText = launchNote.isEmpty ? said : "\(said)\n\n\(launchNote)"
    }

    private func giveUp() {
        if let end = letGo() {
            say(end)
        }
        let secondsText = Self.formatSeconds(quitWaitDuration)
        onStderr("subcheck-macos: review had not ended \(secondsText) s after quitting, so it was closed\n")
        finish(1)
    }

    private func letGo() -> Event? {
        quitWaitTimer.cancel()
        wakeTimer.cancel()
        wokeFor = nil
        quitAskAt = nil
        stopQuitAt = nil
        pendingRowAction = nil
        guard let activeSession = session else {
            noteWait()
            return nil
        }
        session = nil
        player.release()
        activeSession.close()
        pump?.join()
        pump = nil
        let end = relay?.takeEnd()
        relay = nil
        noteWait()
        return end
    }

    private func say(_ event: Event) {
        if case let .ended(_, outro) = event {
            say(outro: outro)
        }
    }

    private func say(outro: [String]) {
        for line in outro {
            onStderr("\(line)\n")
        }
    }

    private func finish(_ status: Int32) {
        guard !done else {
            return
        }
        done = true
        onFinished(status)
    }

    private func observePlayerOpening() {
        withObservationTracking {
            _ = player.isOpening
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.done else {
                    return
                }
                self.observePlayerOpening()
                self.noteWait()
            }
        }
    }

    private func observeSettings() {
        withObservationTracking {
            _ = settings.videoFollows
            _ = settings.noFindingsLast
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.done else {
                    return
                }
                self.observeSettings()
                self.syncSettings()
            }
        }
    }

    private func syncSettings() {
        sidebar.setNoFindingsLast(settings.noFindingsLast)
        let nextFollows = followsSetting()
        if nextFollows != following {
            following = nextFollows
            if session != nil {
                send(.setFollowing(on: nextFollows))
            }
        }
    }

    private func followsSetting() -> Bool {
        settings.videoFollows
    }

    /// Filters dropped URLs to existing directories and `.mkv` files, returning cleaned deduplicated paths in drop order.
    public nonisolated static func filterDroppableScanPaths(_ urls: [URL]) -> [String] {
        var seen = Set<String>()
        var result: [String] = []
        let fileManager = FileManager.default

        for url in urls {
            guard url.isFileURL else { continue }
            let rawPath = url.path
            guard !rawPath.isEmpty else { continue }

            let cleaned = cleanPath(rawPath)
            guard !cleaned.isEmpty, seen.insert(cleaned).inserted else { continue }

            var isDir: ObjCBool = false
            guard fileManager.fileExists(atPath: cleaned, isDirectory: &isDir) else { continue }

            if isDir.boolValue {
                result.append(cleaned)
                continue
            }

            let fileURL = URL(fileURLWithPath: cleaned)
            if fileURL.pathExtension.caseInsensitiveCompare("mkv") == .orderedSame,
               fileURL.lastPathComponent.caseInsensitiveCompare(".mkv") != .orderedSame {
                result.append(cleaned)
            }
        }

        return result
    }

    /// Returns the cleaned directory path to seed the scan folder picker for an existing directory or file.
    public nonisolated static func scanDirForPath(_ path: String) -> String? {
        guard !path.isEmpty else { return nil }
        let cleaned = cleanPath(path)
        guard !cleaned.isEmpty else { return nil }

        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: cleaned, isDirectory: &isDir) else {
            return nil
        }

        if isDir.boolValue {
            return cleaned
        }
        return cleanPath(URL(fileURLWithPath: cleaned).deletingLastPathComponent().path)
    }

    private nonisolated static func cleanPath(_ raw: String) -> String {
        URL(fileURLWithPath: raw).standardized.path
    }

    private static func msUntil(_ epochMs: Int64) -> Int64 {
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000.0)
        return max(0, epochMs - nowMs)
    }

    private static func formatSeconds(_ duration: Duration) -> String {
        let seconds = Double(duration.components.seconds) + Double(duration.components.attoseconds) / 1e18
        if seconds.truncatingRemainder(dividingBy: 1.0) == 0.0 {
            return String(Int64(seconds))
        }
        return String(format: "%g", seconds)
    }

    private static func postSpliceSelectedKey(
        rows: [FindingRowItem],
        splice: Splice,
        selected: UInt64?
    ) -> EntryKey? {
        guard let selected else {
            return nil
        }
        let held = UInt64(rows.count)
        guard splice.at <= held, splice.removed <= held - splice.at else {
            return nil
        }
        let index = Int(selected)
        let at = Int(splice.at)
        let removed = Int(splice.removed)
        let insertedCount = splice.inserted.count
        if index < at {
            return rows.indices.contains(index) ? rows[index].key : nil
        }
        if index < at + insertedCount {
            return splice.inserted[index - at].key
        }
        let oldIndex = index - insertedCount + removed
        return rows.indices.contains(oldIndex) ? rows[oldIndex].key : nil
    }

    private static func clampedRatio(_ numerator: UInt64, _ denominator: UInt64) -> Double {
        min(max(Double(numerator) / Double(denominator), 0.0), 1.0)
    }

    private static func computeJobProgress(
        _ job: Job?,
        busy: Bool
    ) -> (cancelling: Bool, progress: JobProgress) {
        guard let job else {
            return (false, busy ? .indeterminate : .none)
        }
        switch job {
        case let .preparingScan(_, cancelling), let .preparingApply(_, cancelling):
            return (cancelling, .indeterminate)
        case let .scanning(_, _, done, queued, _, _, underWay, _, cancelling):
            if queued == 1, underWay.count == 1,
               case let .asking(answered, chunks) = underWay[0].stage,
               chunks > 0 {
                return (cancelling, .determinate(clampedRatio(answered, chunks)))
            }
            if queued > 1 {
                return (cancelling, .determinate(clampedRatio(done, queued)))
            }
            return (cancelling, .indeterminate)
        case let .applying(_, done, queued, _, _, cancelling):
            if queued > 1 {
                return (cancelling, .determinate(clampedRatio(done, queued)))
            }
            return (cancelling, .indeterminate)
        case .scanDone, .scanCancelled, .scanFailed, .applyDone, .applyCancelled, .applyFailed:
            return (false, .none)
        }
    }

    private static func extractApplyExport(_ job: Job?) -> (commands: [String], checkHint: String) {
        guard let job else {
            return ([], "")
        }
        switch job {
        case let .applyDone(_, _, commands, checkHint), let .applyCancelled(_, _, commands, checkHint):
            guard !commands.isEmpty else {
                return ([], "")
            }
            return (commands, checkHint ?? "")
        default:
            return ([], "")
        }
    }

    private static func sampleFinding() -> Detail {
        Detail(
            file: "",
            label: "",
            group: nil,
            atMs: nil,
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
            reason: "",
            kind: .line(before: [], after: [])
        )
    }
}
