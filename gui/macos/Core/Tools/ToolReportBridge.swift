import Foundation
import Observation

/// Lexical path normalization shared across tool bridges (matching `QDir::cleanPath`).
internal enum ToolPath {
    static func clean(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return ""
        }
        let isAbsolute = trimmed.hasPrefix("/")
        var stack: [Substring] = []
        for component in trimmed.split(separator: "/", omittingEmptySubsequences: true) {
            if component == "." {
                continue
            }
            if component == ".." {
                if let last = stack.last, last != ".." {
                    stack.removeLast()
                } else if !isAbsolute {
                    stack.append("..")
                }
            } else {
                stack.append(component)
            }
        }
        if isAbsolute {
            return "/" + stack.joined(separator: "/")
        }
        return stack.isEmpty ? "." : stack.joined(separator: "/")
    }

    static func cleanTargets(_ paths: [String]) -> [String] {
        var cleaned: [String] = []
        cleaned.reserveCapacity(paths.count)
        for raw in paths {
            let normalized = clean(raw)
            guard !normalized.isEmpty else {
                continue
            }
            if !cleaned.contains(normalized) {
                cleaned.append(normalized)
            }
        }
        return cleaned
    }
}

/// Errors thrown by `ToolReportBridge.saveReport(to:)`.
public enum ToolReportError: Error, LocalizedError, Equatable, Sendable {
    case invalidLocation
    case writeFailed(String)

    public var errorDescription: String? {
        switch self {
        case .invalidLocation:
            "Failed to save report: invalid file location."
        case let .writeFailed(reason):
            "Failed to save report: \(reason)"
        }
    }
}

/// Shared `@MainActor @Observable` base class for streaming standalone `ToolRun` bridges.
@MainActor
@Observable
open class ToolReportBridge {
    private final class PumpHandle: @unchecked Sendable {
        private let finished = DispatchSemaphore(value: 0)
        private let thread: Thread

        init(id: UInt64, run: any ToolRunProtocol, bridge: ToolReportBridge) {
            let semaphore = finished
            let thread = Thread { [weak bridge] in
                defer { semaphore.signal() }
                while let event = run.nextEvent() {
                    DispatchQueue.main.async { [weak bridge] in
                        MainActor.assumeIsolated {
                            bridge?.onToolEvent(id: id, event: event)
                        }
                    }
                }
                DispatchQueue.main.async { [weak bridge] in
                    MainActor.assumeIsolated {
                        bridge?.onReaderEnded(id: id)
                    }
                }
            }
            thread.name = "subcheck.tool-pump"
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

    public let model = ToolReportModel()

    public private(set) var targets: [String] = []
    public private(set) var running: Bool = false
    public private(set) var cancelling: Bool = false
    public private(set) var doneCount: Int = 0
    public private(set) var totalCount: Int = 0
    public private(set) var statusText: String = ""
    public private(set) var fileCount: Int = 0
    public private(set) var errorCount: Int = 0
    public private(set) var syncCommandCount: Int = 0

    @ObservationIgnored private var runID: UInt64 = 0
    @ObservationIgnored private var activeRun: (any ToolRunProtocol)?
    @ObservationIgnored private var pump: PumpHandle?

    /// Aggregate progress state for the active tool run.
    public var progress: JobProgress {
        guard running else {
            return .none
        }
        guard totalCount > 0 else {
            return .indeterminate
        }
        let ratio = min(max(Double(doneCount) / Double(totalCount), 0.0), 1.0)
        return .determinate(ratio)
    }

    public var hasReportOutput: Bool {
        fileCount > 0
    }

    public var canCopyCommands: Bool {
        syncCommandCount > 0
    }

    public init() {}

    isolated deinit {
        tearDownRun(useHook: false)
    }

    // MARK: - Target Management

    /// Appends and normalizes `paths` while idle, preserving first-seen deduplication order.
    public func addTargets(_ paths: [String]) {
        guard !running else {
            return
        }
        setTargets(targets + paths)
    }

    /// Replaces `targets` with normalized, deduplicated `paths` while idle.
    public func setTargets(_ paths: [String]) {
        guard !running else {
            return
        }
        let next = ToolPath.cleanTargets(paths)
        guard next != targets else {
            return
        }
        targets = next
    }

    /// Removes the target at `index` while idle.
    public func removeTarget(_ index: Int) {
        guard !running, targets.indices.contains(index) else {
            return
        }
        targets.remove(at: index)
    }

    /// Removes all targets while idle.
    public func clearTargets() {
        guard !running, !targets.isEmpty else {
            return
        }
        targets.removeAll()
    }

    /// Seeds targets from the active review when opened idle with empty targets and no prior results.
    public func seedIfIdle(_ paths: [String]) {
        guard !running, targets.isEmpty, fileCount == 0, !paths.isEmpty else {
            return
        }
        setTargets(paths)
    }

    // MARK: - Run Lifecycle

    /// Starts streaming analysis of `targets` off-thread using `ToolRun`.
    public func run() {
        guard !running, canStart() else {
            return
        }
        guard !targets.isEmpty else {
            setStatusText("Add at least one file or folder to check.")
            return
        }

        closeTool()

        model.clear()
        doneCount = 0
        totalCount = 0
        fileCount = 0
        errorCount = 0
        syncCommandCount = 0
        cancelling = false
        running = true
        statusText = "Scanning files…"
        resetToolState()

        let startedRun = startToolRun(buildRequest(paths: targets))
        runID &+= 1
        let id = runID
        activeRun = startedRun

        let newPump = PumpHandle(id: id, run: startedRun, bridge: self)
        pump = newPump
        newPump.start()
    }

    /// Requests cooperative cancellation of the active `ToolRun`.
    public func cancel() {
        guard running, let activeRun, !cancelling else {
            return
        }
        cancelling = true
        setStatusText("Cancelling…")
        activeRun.cancel()
    }

    /// Closes and detaches any active `ToolRun`, unblocking `nextEvent()` immediately.
    public func closeTool() {
        tearDownRun(useHook: true)
    }

    // MARK: - Exports

    /// Formats `mkvmerge --sync` commands across analyzed files (empty when unsupported by the tool).
    open func allSyncCommands() -> String {
        ""
    }

    /// Returns the plain-text report joined across analyzed files.
    public func plainTextReport() -> String {
        model.files.map(\.renderedText).joined()
    }

    /// Returns the verbose text report joined across analyzed files.
    public func verboseTextReport() -> String {
        model.files.map(\.renderedVerboseText).joined()
    }

    /// Atomically writes the verbose report to `url`, updating `statusText` on success or failure.
    public func saveReport(to url: URL) throws {
        guard url.isFileURL else {
            let error = ToolReportError.invalidLocation
            setStatusText(error.localizedDescription)
            throw error
        }
        let path = ToolPath.clean(url.path)
        guard !path.isEmpty else {
            let error = ToolReportError.invalidLocation
            setStatusText(error.localizedDescription)
            throw error
        }
        let destination = URL(fileURLWithPath: path)
        do {
            try Data(verboseTextReport().utf8).write(to: destination, options: .atomic)
            setStatusText("Saved report to \(path)")
        } catch {
            let wrapped = ToolReportError.writeFailed(error.localizedDescription)
            setStatusText(wrapped.localizedDescription)
            throw wrapped
        }
    }

    // MARK: - Subclass Hooks

    open func canStart() -> Bool {
        true
    }

    open func buildRequest(paths: [String]) -> ToolRequest {
        preconditionFailure("ToolReportBridge subclasses must override buildRequest(paths:)")
    }

    open func resetToolState() {}

    open func handleToolEvent(_ event: ToolEvent) {}

    open func buildSummaryText() -> String {
        ""
    }

    open func startToolRun(_ request: ToolRequest) -> any ToolRunProtocol {
        ToolRun.start(request: request)
    }

    open func closeToolRun(_ run: any ToolRunProtocol) {
        run.close()
    }

    // MARK: - Helpers for Subclasses

    internal func recordFileResult(done: UInt64, total: UInt64, entry: ToolFileEntry) {
        doneCount = Int(done)
        totalCount = Int(total)
        fileCount += 1
        if !entry.errorText.isEmpty {
            errorCount += 1
        } else {
            for track in entry.tracks where track.hasSyncCommand {
                syncCommandCount += 1
            }
        }

        model.appendFile(entry)
        updateSummaryText()

        if !cancelling {
            setStatusText("Checking \(doneCount) of \(Self.fileCountWords(totalCount))…")
        }
    }

    internal func addErrorCount(_ delta: Int = 1) {
        errorCount += delta
    }

    internal func setStatusText(_ value: String) {
        guard value != statusText else {
            return
        }
        statusText = value
    }

    internal func formatSummary(details: [String]) -> String {
        var parts: [String] = []
        if fileCount > 0 || errorCount > 0 {
            parts.append(Self.fileCountWords(fileCount))
        }
        parts.append(contentsOf: details)
        if errorCount > 0 {
            parts.append(Words.counted(UInt64(errorCount), one: "error", many: "errors"))
        }
        return parts.joined(separator: " · ")
    }

    internal static func normalizedError(_ error: String?) -> String {
        guard let error else {
            return ""
        }
        return error.isEmpty ? "Unknown error" : error
    }

    // MARK: - Private Event Dispatch

    private func tearDownRun(useHook: Bool) {
        runID &+= 1
        if let activeRun {
            if useHook {
                closeToolRun(activeRun)
            } else {
                activeRun.close()
            }
        }
        if let pump {
            pump.wait(timeout: .now() + .milliseconds(500))
        }
        pump = nil
        activeRun = nil
        if running {
            running = false
        }
        if cancelling {
            cancelling = false
        }
    }

    private func onToolEvent(id: UInt64, event: ToolEvent) {
        guard id == runID, activeRun != nil else {
            return
        }
        switch event {
        case let .started(total, warnings, errors):
            handleStarted(total: total, warnings: warnings, errors: errors)
        case let .finished(cancelled, _):
            handleFinished(cancelled: cancelled)
        case .timingFile, .audioFile, .retimeFile:
            handleToolEvent(event)
        }
    }

    private func onReaderEnded(id: UInt64) {
        guard id == runID else {
            return
        }
        pump = nil
        activeRun = nil
        if running {
            running = false
        }
        if cancelling {
            cancelling = false
        }
    }

    private func handleStarted(total: UInt64, warnings: [String], errors: [String]) {
        totalCount = Int(total)
        doneCount = 0
        model.setNotices(errors: errors, warnings: warnings)
        errorCount += errors.count
        updateSummaryText()

        if totalCount > 0 {
            setStatusText("Checking 0 of \(Self.fileCountWords(totalCount))…")
        } else if let firstError = errors.first {
            setStatusText(firstError)
        } else {
            setStatusText("No MKV files found.")
        }
    }

    private func handleFinished(cancelled: Bool) {
        running = false
        cancelling = false
        model.reconcileSelection(preferred: model.selectedRow?.selectionKey)
        updateSummaryText()

        if cancelled {
            if totalCount > 0 {
                setStatusText("Cancelled after \(doneCount) of \(Self.fileCountWords(totalCount))")
            } else {
                setStatusText("Cancelled")
            }
            return
        }

        if fileCount == 0, let firstError = model.errors.first {
            setStatusText(firstError)
        } else if !model.summaryText.isEmpty {
            setStatusText(model.summaryText)
        } else {
            setStatusText("No MKV files found.")
        }
    }

    private func updateSummaryText() {
        let next = buildSummaryText()
        if next != model.summaryText {
            model.summaryText = next
        }
    }

    private static func fileCountWords(_ count: Int) -> String {
        Words.counted(UInt64(max(0, count)), one: "file", many: "files")
    }
}
