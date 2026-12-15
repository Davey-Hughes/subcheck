import Foundation
import Observation

/// One selectable audio track entry shown in the Tools Video Preview transport bar.
public struct ToolVideoAudioChoice: Identifiable, Equatable, Hashable, Sendable {
    public let aid: UInt64
    public let label: String

    public var id: UInt64 { aid }

    public init(aid: UInt64, label: String) {
        self.aid = aid
        self.label = label
    }
}

/// Immutable request describing a jump target for Tools Video Preview.
public struct ToolVideoRequest: Equatable, Hashable, Sendable {
    public let file: String
    public let atMs: Int64
    public let exactFrame: Bool
    public let sid: UInt64?
    public let aid: UInt64?
    public let play: Bool
    public let forcePause: Bool
    public let title: String
    public let audioChoices: [ToolVideoAudioChoice]

    public init(
        file: String,
        atMs: Int64,
        exactFrame: Bool,
        sid: UInt64?,
        aid: UInt64?,
        play: Bool,
        forcePause: Bool,
        title: String,
        audioChoices: [ToolVideoAudioChoice]
    ) {
        self.file = file
        self.atMs = atMs
        self.exactFrame = exactFrame
        self.sid = sid
        self.aid = aid
        self.play = play
        self.forcePause = forcePause
        self.title = title
        self.audioChoices = audioChoices
    }
}

/// Standalone video-preview bridge driving a dedicated `PlayerPort` for tool report windows without
/// touching Review's `SessionBridge` or player state.
@MainActor
@Observable
public final class ToolVideoBridge {
    private enum PendingAidRollback {
        case none
        // Distinguishes "no pending audio switch" from "restore currentAid back to nil".
        case restore(UInt64?)
    }

    public let player: PlayerPort

    public private(set) var showing = false
    public private(set) var paused = true
    public private(set) var titleText = ""
    public private(set) var errorText = ""
    public private(set) var audioChoices: [ToolVideoAudioChoice] = []
    public private(set) var currentAid: UInt64?
    public private(set) var hasFile = false

    /// Whether the play/pause button should currently offer Play rather than Pause.
    public var showsPlay: Bool {
        !hasFile || (player.isOpening ? !(player.landsPlaying() ?? false) : (!showing || paused))
    }

    /// Whether the debounced loading spinner should currently be shown.
    public var videoLoading: Bool {
        loading.isShowing
    }

    /// Formatted playback position reported by the dedicated tool `PlayerPort`.
    public var clockText: String {
        player.clockText
    }

    @ObservationIgnored private let loading: LoadingFlag
    @ObservationIgnored private var requestedFile = ""
    @ObservationIgnored private var loadedFile = ""
    @ObservationIgnored private var aidRollback: PendingAidRollback = .none
    @ObservationIgnored private var lastVoConfigured: Bool
    @ObservationIgnored private var lastPlayerPaused: Bool
    @ObservationIgnored private var released = false

    public init(
        player: PlayerPort,
        loadingClock: any Clock<Duration> = ContinuousClock()
    ) {
        self.player = player
        self.loading = LoadingFlag(
            showAfter: .milliseconds(500),
            hideAfter: .milliseconds(100),
            clock: loadingClock
        )
        self.lastVoConfigured = player.isShowingVideo
        self.lastPlayerPaused = player.isPaused

        let existingOnReport = player.onReport
        player.onReport = { [weak self] report in
            existingOnReport(report)
            self?.onReport(report)
        }
        let existingOnShows = player.onShows
        player.onShows = { [weak self] file in
            existingOnShows?(file)
            self?.onShows(file)
        }

        loading.setWaiting(player.isOpening)
        observePlayer()
    }

    isolated deinit {
        released = true
    }

    /// Opens or seeks to a preview moment without disturbing Review's player.
    public func openPreview(_ request: ToolVideoRequest) {
        guard !request.file.isEmpty else {
            return
        }
        let target = request.file
        let sameFile = !loadedFile.isEmpty && loadedFile == target
        requestedFile = target
        // Assume the target file is active so back-to-back opens on the same file before the first
        // `shows` arrives coalesce to `.seek`; failures and closes clear it back to `.load`.
        loadedFile = target

        if request.title != titleText {
            titleText = request.title
        }
        if request.audioChoices != audioChoices {
            audioChoices = request.audioChoices
        }
        aidRollback = .none
        let normalizedAid = Self.normalizedTrackID(request.aid)
        if normalizedAid != currentAid {
            currentAid = normalizedAid
        }
        setErrorText("")
        setHasFile(true)

        let normalizedSid = Self.normalizedTrackID(request.sid)
        player.run(
            toolPreviewOpen(
                file: target,
                atMs: request.atMs,
                exactFrame: request.exactFrame,
                sid: normalizedSid,
                aid: normalizedAid,
                play: request.play,
                forcePause: request.forcePause,
                sameFile: sameFile
            )
        )
        loading.setWaiting(player.isOpening)
    }

    /// Toggles pause/play on the active preview file.
    public func togglePlayPause() {
        guard hasFile else {
            return
        }
        sendPlayback(.pause)
    }

    /// Seeks relative to the current preview position by `seconds`.
    public func seek(by seconds: Int32) {
        guard hasFile else {
            return
        }
        sendPlayback(.seek(seconds))
    }

    /// Steps forward (`delta > 0`) or backward (`delta < 0`) by one frame.
    public func stepFrame(_ delta: Int) {
        guard hasFile, delta != 0 else {
            return
        }
        sendPlayback(delta > 0 ? .nextFrame : .previousFrame)
    }

    /// Switches `libmpv`'s `--aid` in place, retaining the prior track for rollback on refusal.
    public func selectAudioTrack(_ aid: UInt64) {
        guard hasFile, aid > 0, aid != currentAid else {
            return
        }
        if case .none = aidRollback {
            aidRollback = .restore(currentAid)
        }
        currentAid = aid
        sendPlayback(.setAudio(aid: aid))
    }

    /// Stops preview playback and clears preview-specific state so the next open reloads cleanly.
    public func closePreview() {
        requestedFile = ""
        aidRollback = .none
        setHasFile(false)
        setErrorText("")
        if !audioChoices.isEmpty {
            audioChoices = []
        }
        if currentAid != nil {
            currentAid = nil
        }
        resetDisplayState()
        player.run(.close)
        loading.setWaiting(player.isOpening)
    }

    /// Stops observation tracking, releases the underlying `PlayerPort`, and clears active state.
    public func release() {
        released = true
        requestedFile = ""
        aidRollback = .none
        setHasFile(false)
        resetDisplayState()
        player.release()
        loading.setWaiting(false)
    }

    // MARK: - Player Callbacks & Observation

    private func onReport(_ report: PlayerReport) {
        loading.setWaiting(player.isOpening)
        switch report {
        case let .opened(landedPaused):
            guard hasFile else {
                return
            }
            setPaused(landedPaused)
            // Keep `lastPlayerPaused` aligned with `PlayerPort.showLandingPause` so a
            // synchronous `mpvPauseChanged` before the observation task runs is not missed.
            lastPlayerPaused = player.isPaused
            setErrorText("")
        case let .openFailed(error), let .failed(error):
            handleOpenFailure(error)
        case let .played(state):
            guard hasFile else {
                return
            }
            aidRollback = .none
            setPaused(state.paused)
            lastPlayerPaused = player.isPaused
            setErrorText("")
        case let .playFailed(error):
            guard hasFile else {
                return
            }
            restoreAidRollback()
            setErrorText(Words.playerError(error))
            switch error {
            case .noFile, .notOpen:
                if !player.isOpening {
                    resetDisplayState()
                    setHasFile(false)
                }
            case .stillOpening, .couldNotOpen, .noAnswer, .hungUp, .noVideo, .mpv, .failed:
                break
            }
        case .closed:
            if !hasFile {
                resetDisplayState()
            }
        }
    }

    private func onShows(_ file: String) {
        // Ignore late `shows` from a closed or failed load so stale file state never triggers `.seek`.
        guard hasFile else {
            return
        }
        if file == requestedFile {
            loadedFile = file
        }
        setShowing(true)
    }

    private func handleOpenFailure(_ error: PlayerError) {
        guard hasFile else {
            return
        }
        resetDisplayState()
        if !player.isOpening {
            restoreAidRollback()
            setHasFile(false)
        }
        setErrorText(Words.playerError(error))
    }

    private func resetDisplayState() {
        loadedFile = ""
        setShowing(false)
        setPaused(true)
        lastPlayerPaused = player.isPaused
    }

    private func sendPlayback(_ playback: Playback) {
        setErrorText("")
        player.run(.playback(playback))
    }

    private func restoreAidRollback() {
        guard case let .restore(previousAid) = aidRollback else {
            return
        }
        aidRollback = .none
        if previousAid != currentAid {
            currentAid = previousAid
        }
    }

    private func observePlayer() {
        withObservationTracking {
            _ = player.isOpening
            _ = player.isShowingVideo
            _ = player.isPaused
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.released else {
                    return
                }
                self.observePlayer()
                self.syncFromPlayer()
            }
        }
    }

    private func syncFromPlayer() {
        loading.setWaiting(player.isOpening)
        // Edge-detect `vo-configured` so fake or non-VO backends keep bridge-driven `showing`,
        // while real backends still clear `showing` when `vo-configured` transitions true -> false.
        let voConfigured = player.isShowingVideo
        if voConfigured != lastVoConfigured {
            lastVoConfigured = voConfigured
            if hasFile {
                setShowing(voConfigured)
            }
        }
        let playerPaused = player.isPaused
        if playerPaused != lastPlayerPaused {
            lastPlayerPaused = playerPaused
            if hasFile {
                setPaused(playerPaused)
            }
        }
    }

    private func setShowing(_ value: Bool) {
        if value != showing {
            showing = value
        }
    }

    private func setPaused(_ value: Bool) {
        if value != paused {
            paused = value
        }
    }

    private func setErrorText(_ value: String) {
        if value != errorText {
            errorText = value
        }
    }

    private func setHasFile(_ value: Bool) {
        if value != hasFile {
            hasFile = value
        }
    }

    private static func normalizedTrackID(_ id: UInt64?) -> UInt64? {
        guard let id, id > 0 else {
            return nil
        }
        return id
    }
}
