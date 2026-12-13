import Darwin
import Foundation
import Observation

/// View-model item representing one text subtitle track discovered in a source MKV.
public struct ExtractTrackItem: Identifiable, Equatable, Hashable, Sendable {
    public let id: UInt64
    public let format: String
    public let fileExtension: String
    public let language: String
    public let name: String?
    public let label: String
    public let defaultOutputPath: String

    public var `extension`: String { fileExtension }

    public init(info: SubtitleTrackInfo, defaultOutputPath: String) {
        self.id = info.id
        self.format = info.format
        self.fileExtension = info.extension
        self.language = info.language
        self.name = info.name
        var formatted = "Track \(info.id) · \(info.format) · \(info.language)"
        if let name = info.name, !name.isEmpty {
            formatted += " · \(name)"
        }
        self.label = formatted
        self.defaultOutputPath = defaultOutputPath
    }
}

/// `@MainActor @Observable` bridge driving Extract Subtitle Track… with generation-guarded background workers.
@MainActor
@Observable
public final class ExtractBridge {
    private final class Relay: @unchecked Sendable {
        private let condition = NSCondition()
        private var generation: UInt64 = 0
        private var activeWorkers: Int = 0

        var currentGeneration: UInt64 {
            condition.lock()
            defer { condition.unlock() }
            return generation
        }

        func advanceGeneration() -> UInt64 {
            condition.lock()
            defer { condition.unlock() }
            generation &+= 1
            return generation
        }

        func beginWorker() {
            condition.lock()
            activeWorkers += 1
            condition.unlock()
        }

        func endWorker() {
            condition.lock()
            activeWorkers -= 1
            condition.broadcast()
            condition.unlock()
        }

        func isCurrent(_ gen: UInt64) -> Bool {
            condition.lock()
            defer { condition.unlock() }
            return generation == gen
        }

        func waitForWorkers(timeoutSeconds: TimeInterval) {
            let deadline = Date().addingTimeInterval(timeoutSeconds)
            condition.lock()
            defer { condition.unlock() }
            while activeWorkers > 0 {
                if !condition.wait(until: deadline) {
                    break
                }
            }
        }
    }

    @ObservationIgnored private let relay = Relay()

    public private(set) var sourcePath: String = ""
    public private(set) var truncatedWarning: String = ""
    public private(set) var tracks: [ExtractTrackItem] = []
    private var _selectedTrackIndex: Int?
    public var selectedTrackIndex: Int? {
        get { _selectedTrackIndex }
        set {
            if let newValue {
                selectTrack(newValue)
            }
        }
    }
    public private(set) var outputPath: String = ""
    public private(set) var outputCustomized: Bool = false
    public private(set) var outputExists: Bool = false
    public var overwriteExisting: Bool = false
    public private(set) var inspecting: Bool = false
    public private(set) var extracting: Bool = false
    public private(set) var statusMessage: String = ""
    public private(set) var statusIsError: Bool = false

    /// Whether extraction can proceed immediately without overwriting an unconfirmed existing file.
    public var canExtract: Bool {
        !inspecting
            && !extracting
            && !sourcePath.isEmpty
            && _selectedTrackIndex.map { tracks.indices.contains($0) } == true
            && !outputPath.isEmpty
            && (!outputExists || overwriteExisting)
    }

    public init() {}

    isolated deinit {
        _ = relay.advanceGeneration()
        relay.waitForWorkers(timeoutSeconds: 0.5)
    }

    /// Resets all state, inspecting `initialSourcePath` if non-empty.
    public func reset(_ initialSourcePath: String? = nil) {
        let cleaned = initialSourcePath.map(ToolPath.clean) ?? ""
        if !cleaned.isEmpty {
            setSource(cleaned)
            return
        }

        _ = relay.advanceGeneration()
        sourcePath = ""
        truncatedWarning = ""
        tracks.removeAll()
        _selectedTrackIndex = nil
        outputPath = ""
        outputCustomized = false
        outputExists = false
        overwriteExisting = false
        inspecting = false
        extracting = false
        statusMessage = ""
        statusIsError = false
    }

    /// Sets the source MKV path and begins inspecting its text subtitle tracks off-thread.
    public func setSource(_ path: String) {
        guard !extracting else {
            return
        }
        let cleaned = ToolPath.clean(path)
        if cleaned.isEmpty {
            reset(nil)
            return
        }

        let gen = relay.advanceGeneration()
        sourcePath = cleaned
        truncatedWarning = ""
        tracks.removeAll()
        _selectedTrackIndex = nil
        outputCustomized = false
        outputPath = ""
        outputExists = false
        overwriteExisting = false
        inspecting = true
        statusMessage = ""
        statusIsError = false

        spawnWorker(gen: gen) {
            inspectSubtitleTracks(path: cleaned)
        } completion: { [weak self] outcome in
            self?.onInspectDone(gen: gen, outcome: outcome)
        }
    }

    /// Selects the track at `index`, updating `outputPath` to its default unless customized.
    public func selectTrack(_ index: Int) {
        guard !extracting, tracks.indices.contains(index) else {
            return
        }
        if _selectedTrackIndex != index {
            _selectedTrackIndex = index
        }
        if !outputCustomized {
            applyTrackDefaultOutput()
        }
    }

    /// Sets a custom output path and checks whether a file already exists there.
    public func setOutput(_ path: String) {
        guard !extracting else {
            return
        }
        outputPath = ToolPath.clean(path)
        outputCustomized = true
        updateOutputExists()
    }

    /// Re-checks disk presence of `outputPath` (e.g. if user deleted or created a file externally).
    public func refreshOutputExists() {
        updateOutputExists()
    }

    /// Extracts the selected track to `outputPath` off-thread, enforcing the overwrite guard.
    public func extract() {
        guard !extracting, !inspecting else {
            return
        }
        guard !sourcePath.isEmpty,
              let idx = _selectedTrackIndex,
              tracks.indices.contains(idx),
              !outputPath.isEmpty
        else {
            statusMessage = "Select a source MKV, subtitle track, and output file."
            statusIsError = true
            return
        }

        refreshOutputExists()
        if outputExists && !overwriteExisting {
            statusMessage = "Output file already exists. Enable overwrite to replace it."
            statusIsError = true
            return
        }

        let trackId = tracks[idx].id
        let gen = relay.currentGeneration
        let req = ExtractRequest(
            file: sourcePath,
            trackId: trackId,
            output: outputPath,
            overwrite: overwriteExisting
        )

        extracting = true
        statusMessage = ""
        statusIsError = false

        spawnWorker(gen: gen) {
            extractSubtitleTrack(request: req)
        } completion: { [weak self] outcome in
            self?.onExtractDone(gen: gen, outcome: outcome)
        }
    }

    private func spawnWorker<Outcome: Sendable>(
        gen: UInt64,
        work: @escaping @Sendable () -> Outcome,
        completion: @escaping @MainActor @Sendable (Outcome) -> Void
    ) {
        let relay = self.relay
        relay.beginWorker()
        let thread = Thread {
            defer { relay.endWorker() }
            let outcome = work()
            guard relay.isCurrent(gen) else {
                return
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    completion(outcome)
                }
            }
        }
        thread.name = "subcheck.extract-worker"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    private func onInspectDone(gen: UInt64, outcome: InspectTracksOutcome) {
        guard relay.isCurrent(gen) else {
            return
        }
        inspecting = false
        tracks.removeAll()
        _selectedTrackIndex = nil
        truncatedWarning = ""

        switch outcome {
        case let .err(message):
            statusMessage = message
            statusIsError = true
        case let .ok(result):
            truncatedWarning = result.truncatedWarning ?? ""
            tracks = result.tracks.map { info in
                ExtractTrackItem(info: info, defaultOutputPath: ToolPath.clean(info.defaultOutputPath))
            }
            if tracks.isEmpty {
                statusMessage = "No text subtitle tracks found in this MKV."
                statusIsError = false
            } else {
                _selectedTrackIndex = 0
                if !outputCustomized {
                    applyTrackDefaultOutput()
                }
                statusMessage = ""
                statusIsError = false
            }
        }
    }

    private func onExtractDone(gen: UInt64, outcome: ExtractOutcome) {
        guard relay.isCurrent(gen) else {
            return
        }
        extracting = false
        switch outcome {
        case let .err(message):
            statusMessage = message
            statusIsError = true
        case let .ok(result):
            if let warning = result.truncatedWarning {
                truncatedWarning = warning
            }
            let events = Words.counted(result.events, one: "event", many: "events")
            statusMessage = "Extracted \(events) to \(result.output)"
            statusIsError = false
        }
        updateOutputExists()
    }

    private func updateOutputExists() {
        let exists = Self.pathExistsOnDisk(outputPath)
        if exists != outputExists {
            outputExists = exists
        }
    }

    private func applyTrackDefaultOutput() {
        guard let idx = _selectedTrackIndex, tracks.indices.contains(idx) else {
            return
        }
        let nextOut = tracks[idx].defaultOutputPath
        if nextOut != outputPath {
            outputPath = nextOut
        }
        updateOutputExists()
    }

    private static func pathExistsOnDisk(_ path: String) -> Bool {
        guard !path.isEmpty else {
            return false
        }
        var st = stat()
        return lstat(path, &st) == 0
    }
}
