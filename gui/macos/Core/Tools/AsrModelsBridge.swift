import Foundation
import Observation

/// Abstraction over a streaming ASR model download handle so unit tests can inject deterministic streams.
public protocol AsrModelsRunHandle: AnyObject, Sendable {
    func nextEvent() -> AsrModelsEvent?
    func cancel()
    func close()
}

extension AsrModelsRun: AsrModelsRunHandle {}

private final class PumpHandle: @unchecked Sendable {
    private let finished = DispatchSemaphore(value: 0)
    private let thread: Thread

    init(id: UInt64, run: any AsrModelsRunHandle, bridge: AsrModelsBridge) {
        let semaphore = finished
        let thread = Thread { [weak bridge] in
            defer { semaphore.signal() }
            while let event = run.nextEvent() {
                DispatchQueue.main.async { [weak bridge] in
                    MainActor.assumeIsolated {
                        bridge?.onEvent(id: id, event: event)
                    }
                }
            }
            DispatchQueue.main.async { [weak bridge] in
                MainActor.assumeIsolated {
                    bridge?.onReaderEnded(id: id)
                }
            }
        }
        thread.name = "subcheck.asr-models-pump"
        thread.qualityOfService = .userInteractive
        self.thread = thread
    }

    func start() {
        thread.start()
    }

    func wait(timeout: DispatchTime) {
        _ = finished.wait(timeout: timeout)
    }
}

/// `@MainActor @Observable` bridge driving the Download ASR Models… dialog with generation-guarded streaming.
@MainActor
@Observable
public final class AsrModelsBridge {
    private static let posixLocale = Locale(identifier: "en_US_POSIX")

    @ObservationIgnored private let loadDefaults: () -> AsrModelsDefaults
    @ObservationIgnored private let startRun: (AsrModelsRequest) -> any AsrModelsRunHandle

    private var _destDir: String = ""
    /// Destination directory path; writes are ignored while a download is running.
    public var destDir: String {
        get { _destDir }
        set {
            guard !running, newValue != _destDir else { return }
            _destDir = newValue
        }
    }

    private var _vadOnly: Bool = false
    /// Whether to download only the Silero VAD model; writes are ignored while running.
    public var vadOnly: Bool {
        get { _vadOnly }
        set {
            guard !running, newValue != _vadOnly else { return }
            _vadOnly = newValue
        }
    }

    private var _force: Bool = false
    /// Whether to re-download existing models; writes are ignored while running.
    public var force: Bool {
        get { _force }
        set {
            guard !running, newValue != _force else { return }
            _force = newValue
        }
    }

    public private(set) var running: Bool = false
    public private(set) var cancelling: Bool = false
    public private(set) var completed: Bool = false
    public private(set) var progressIndeterminate: Bool = false
    public private(set) var progressValue: Double = 0.0
    public private(set) var statusMessage: String = ""
    public private(set) var statusIsError: Bool = false
    public private(set) var snippet: String = ""
    public private(set) var configPath: String = ""
    public private(set) var hasAsrFeature: Bool = true

    /// Whether a download can be started with the current destination directory and idle state.
    public var canStart: Bool {
        !running && !destDir.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    @ObservationIgnored private var runID: UInt64 = 0
    @ObservationIgnored private var activeRun: (any AsrModelsRunHandle)?
    @ObservationIgnored private var pump: PumpHandle?

    /// Creates a bridge using `loadDefaults` and `startRun` seams (defaulting to live FFI).
    public init(
        loadDefaults: @escaping () -> AsrModelsDefaults = { asrModelsDefaults() },
        startRun: @escaping (AsrModelsRequest) -> any AsrModelsRunHandle = { AsrModelsRun.start(request: $0) }
    ) {
        self.loadDefaults = loadDefaults
        self.startRun = startRun
    }

    isolated deinit {
        tearDownRun()
    }

    /// Closes any active run, reloads defaults from core, and clears transient download state.
    public func reset() {
        closeRun()

        let defaults = loadDefaults()
        _destDir = ToolPath.clean(defaults.defaultDir)
        configPath = defaults.configPath ?? ""
        hasAsrFeature = defaults.hasAsrFeature
        _vadOnly = false
        _force = false
        completed = false
        progressIndeterminate = false
        progressValue = 0.0
        snippet = ""
        statusMessage = ""
        statusIsError = false
    }

    /// Starts streaming ASR model downloads into `destDir` on a background reader thread.
    public func start() {
        guard canStart else { return }

        closeRun()

        let cleaned = ToolPath.clean(destDir)
        running = true
        cancelling = false
        completed = false
        progressIndeterminate = true
        progressValue = 0.0
        statusMessage = "Starting download…"
        statusIsError = false
        snippet = ""

        let request = AsrModelsRequest(destDir: cleaned, vadOnly: vadOnly, force: force)
        let startedRun = startRun(request)
        runID &+= 1
        let id = runID
        activeRun = startedRun

        let newPump = PumpHandle(id: id, run: startedRun, bridge: self)
        pump = newPump
        newPump.start()
    }

    /// Requests cooperative cancellation of the active download run.
    public func cancel() {
        guard running, let activeRun, !cancelling else { return }
        cancelling = true
        statusMessage = "Cancelling…"
        statusIsError = false
        activeRun.cancel()
    }

    /// Closes and detaches any active download run, unblocking `nextEvent()` immediately.
    public func closeRun() {
        tearDownRun()
    }

    /// Resolves `destDir` to an existing local directory URL, walking up missing parents or falling back to home.
    public func destFolderURL() -> URL {
        let candidate = ToolPath.clean(destDir)
        if candidate.hasPrefix("/") {
            var current = candidate
            while !current.isEmpty {
                var isDir: ObjCBool = false
                if FileManager.default.fileExists(atPath: current, isDirectory: &isDir), isDir.boolValue {
                    return URL(fileURLWithPath: current, isDirectory: true)
                }
                let parent = (current as NSString).deletingLastPathComponent
                if parent.isEmpty || parent == current {
                    break
                }
                current = parent
            }
        }
        return FileManager.default.homeDirectoryForCurrentUser
    }

    /// Formats a byte count using binary IEC units (`B`, `KiB`, `MiB`, `GiB`) matching the Qt bridge.
    public static func formatBytes(_ bytes: UInt64) -> String {
        let kib: UInt64 = 1024
        let mib: UInt64 = 1024 * 1024
        let gib: UInt64 = 1024 * 1024 * 1024
        let divisor: UInt64
        let label: String
        if bytes >= gib {
            divisor = gib
            label = "GiB"
        } else if bytes >= mib {
            divisor = mib
            label = "MiB"
        } else if bytes >= kib {
            divisor = kib
            label = "KiB"
        } else {
            return "\(bytes) B"
        }
        let value = Double(bytes) / Double(divisor)
        return String(format: "%.1f %@", locale: posixLocale, value, label)
    }

    // MARK: - Private Event Dispatch

    private func tearDownRun() {
        runID &+= 1
        activeRun?.close()
        pump?.wait(timeout: .now() + .milliseconds(500))
        pump = nil
        activeRun = nil
        if running {
            running = false
        }
        if cancelling {
            cancelling = false
        }
        if progressIndeterminate {
            progressIndeterminate = false
        }
    }

    fileprivate func onEvent(id: UInt64, event: AsrModelsEvent) {
        guard id == runID, activeRun != nil else { return }
        switch event {
        case let .progress(modelIndex, totalModels, filename, downloaded, total):
            handleProgress(
                modelIndex: modelIndex,
                totalModels: totalModels,
                filename: filename,
                downloaded: downloaded,
                total: total
            )
        case let .modelDone(modelIndex, totalModels, filename, upToDate, bytes):
            handleModelDone(
                modelIndex: modelIndex,
                totalModels: totalModels,
                filename: filename,
                upToDate: upToDate,
                bytes: bytes
            )
        case let .finished(cancelled, error, destDir, snippet, configPath, hasAsrFeature):
            handleFinished(
                cancelled: cancelled,
                error: error,
                destDir: destDir,
                snippet: snippet,
                configPath: configPath,
                hasAsrFeature: hasAsrFeature
            )
        }
    }

    fileprivate func onReaderEnded(id: UInt64) {
        guard id == runID else { return }
        pump = nil
        activeRun = nil
        if running {
            running = false
        }
        if cancelling {
            cancelling = false
        }
        if progressIndeterminate {
            progressIndeterminate = false
        }
    }

    private func handleProgress(
        modelIndex: UInt64,
        totalModels: UInt64,
        filename: String,
        downloaded: UInt64,
        total: UInt64?
    ) {
        let safeTotalModels = max(UInt64(1), totalModels)
        let totalModelsD = Double(safeTotalModels)
        let completedModels = Double(min(modelIndex, safeTotalModels))
        let displayIndex = min(modelIndex, safeTotalModels &- 1) + 1

        if let total, total > 0 {
            let frac = min(max(Double(downloaded) / Double(total), 0.0), 1.0)
            progressIndeterminate = false
            progressValue = min(max((completedModels + frac) / totalModelsD, 0.0), 1.0)
            if !cancelling {
                statusMessage = "Downloading \(filename) (\(displayIndex)/\(safeTotalModels)): \(Self.formatBytes(downloaded)) / \(Self.formatBytes(total))"
                statusIsError = false
            }
        } else {
            progressIndeterminate = true
            progressValue = min(max(completedModels / totalModelsD, 0.0), 1.0)
            if !cancelling {
                statusMessage = downloaded > 0
                    ? "Downloading \(filename) (\(displayIndex)/\(safeTotalModels)): \(Self.formatBytes(downloaded))"
                    : "Downloading \(filename) (\(displayIndex)/\(safeTotalModels))…"
                statusIsError = false
            }
        }
    }

    private func handleModelDone(
        modelIndex: UInt64,
        totalModels: UInt64,
        filename: String,
        upToDate: Bool,
        bytes: UInt64
    ) {
        let safeTotalModels = max(UInt64(1), totalModels)
        let nextCompleted = Double(min(modelIndex, safeTotalModels &- 1) + 1)
        progressIndeterminate = false
        progressValue = min(max(nextCompleted / Double(safeTotalModels), 0.0), 1.0)
        if !cancelling {
            statusMessage = upToDate
                ? "Up to date: \(filename) (\(Self.formatBytes(bytes)))"
                : "Downloaded \(filename) (\(Self.formatBytes(bytes)))"
            statusIsError = false
        }
    }

    private func handleFinished(
        cancelled: Bool,
        error: String?,
        destDir: String?,
        snippet: String?,
        configPath: String?,
        hasAsrFeature: Bool
    ) {
        running = false
        cancelling = false
        progressIndeterminate = false

        self.configPath = configPath ?? ""
        self.hasAsrFeature = hasAsrFeature

        if cancelled {
            completed = false
            self.snippet = ""
            statusMessage = "Download cancelled."
            statusIsError = false
        } else if let error {
            completed = false
            self.snippet = ""
            statusMessage = error
            statusIsError = true
        } else {
            completed = true
            progressValue = 1.0
            let resolvedDir = destDir.map(ToolPath.clean) ?? ""
            if !resolvedDir.isEmpty {
                if resolvedDir != _destDir {
                    _destDir = resolvedDir
                }
                statusMessage = "Models ready in \(resolvedDir)"
            } else {
                statusMessage = "Models ready."
            }
            self.snippet = snippet ?? ""
            statusIsError = false
        }
    }
}
