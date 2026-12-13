import Foundation
import XCTest
@testable import SubcheckCore

private final class FakeAsrModelsRunHandle: AsrModelsRunHandle, @unchecked Sendable {
    private enum QueueItem {
        case event(AsrModelsEvent)
        case end
    }

    private let condition = NSCondition()
    private var queue: [QueueItem] = []
    private var emitOnClose: AsrModelsEvent?
    private var _cancelCount = 0
    private var _closeCount = 0
    private var _nextCallCount = 0

    var cancelCount: Int {
        condition.lock()
        defer { condition.unlock() }
        return _cancelCount
    }

    var closeCount: Int {
        condition.lock()
        defer { condition.unlock() }
        return _closeCount
    }

    var nextCallCount: Int {
        condition.lock()
        defer { condition.unlock() }
        return _nextCallCount
    }

    func setEmitOnClose(_ event: AsrModelsEvent?) {
        condition.lock()
        emitOnClose = event
        condition.unlock()
    }

    func push(_ event: AsrModelsEvent) {
        condition.lock()
        queue.append(.event(event))
        condition.broadcast()
        condition.unlock()
    }

    func finishStream() {
        condition.lock()
        queue.append(.end)
        condition.broadcast()
        condition.unlock()
    }

    func nextEvent() -> AsrModelsEvent? {
        condition.lock()
        defer { condition.unlock() }
        _nextCallCount += 1
        condition.broadcast()

        while queue.isEmpty {
            condition.wait()
        }
        let item = queue.removeFirst()
        switch item {
        case let .event(event):
            return event
        case .end:
            return nil
        }
    }

    func cancel() {
        condition.lock()
        _cancelCount += 1
        condition.broadcast()
        condition.unlock()
    }

    func close() {
        condition.lock()
        _closeCount += 1
        if let event = emitOnClose {
            emitOnClose = nil
            queue.append(.event(event))
        }
        queue.append(.end)
        condition.broadcast()
        condition.unlock()
    }

    func waitForNextCallCount(atLeast target: Int, timeout: TimeInterval = 5) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        condition.lock()
        defer { condition.unlock() }
        while _nextCallCount < target {
            if !condition.wait(until: deadline) {
                return false
            }
        }
        return true
    }
}

@MainActor
final class AsrModelsBridgeTests: XCTestCase {
    private var tempDir: URL!

    override func setUpWithError() throws {
        try super.setUpWithError()
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("subcheck-asr-models-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDir = dir
    }

    override func tearDownWithError() throws {
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
            self.tempDir = nil
        }
        try super.tearDownWithError()
    }

    private func waitUntil(
        _ description: String,
        timeout: Duration = .seconds(5),
        file: StaticString = #filePath,
        line: UInt = #line,
        condition: @escaping @MainActor () -> Bool
    ) async throws {
        let deadline = ContinuousClock.now.advanced(by: timeout)
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Timed out waiting for: \(description)", file: file, line: line)
                return
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    func testResetLoadsDefaultsAndClearsState() async throws {
        var defaults = AsrModelsDefaults(
            defaultDir: "  /tmp/asr-models/./sub/..  ",
            configPath: "/etc/subcheck/config.toml",
            hasAsrFeature: false,
            whisperFilename: "ggml-small.en-q5_1.bin",
            vadFilename: "ggml-silero-v6.2.0.bin"
        )
        let run = FakeAsrModelsRunHandle()
        let bridge = AsrModelsBridge(
            loadDefaults: { defaults },
            startRun: { _ in run }
        )

        bridge.vadOnly = true
        bridge.force = true
        bridge.destDir = "/tmp/custom"

        bridge.reset()
        XCTAssertEqual(bridge.destDir, "/tmp/asr-models")
        XCTAssertEqual(bridge.configPath, "/etc/subcheck/config.toml")
        XCTAssertFalse(bridge.hasAsrFeature)
        XCTAssertFalse(bridge.vadOnly)
        XCTAssertFalse(bridge.force)
        XCTAssertFalse(bridge.running)
        XCTAssertFalse(bridge.cancelling)
        XCTAssertFalse(bridge.completed)
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.0)
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertEqual(bridge.statusMessage, "")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertTrue(bridge.canStart)

        // Drive a completed run so snippet/completed/statusMessage are populated, then verify reset() clears them.
        run.push(.finished(
            cancelled: false,
            error: nil,
            destDir: "/tmp/asr-models",
            snippet: "[asr]\nenabled = true\n",
            configPath: "/tmp/cfg.toml",
            hasAsrFeature: true
        ))
        run.finishStream()
        bridge.start()
        try await waitUntil("run finished") { !bridge.running }
        XCTAssertTrue(bridge.completed)
        XCTAssertEqual(bridge.snippet, "[asr]\nenabled = true\n")

        defaults = AsrModelsDefaults(
            defaultDir: "   ",
            configPath: nil,
            hasAsrFeature: true,
            whisperFilename: "w.bin",
            vadFilename: "v.bin"
        )
        bridge.reset()
        XCTAssertEqual(bridge.destDir, "")
        XCTAssertEqual(bridge.configPath, "")
        XCTAssertTrue(bridge.hasAsrFeature)
        XCTAssertFalse(bridge.completed)
        XCTAssertEqual(bridge.progressValue, 0.0)
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertEqual(bridge.statusMessage, "")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertFalse(bridge.canStart)
    }

    func testFormatBytesUnits() {
        XCTAssertEqual(AsrModelsBridge.formatBytes(0), "0 B")
        XCTAssertEqual(AsrModelsBridge.formatBytes(512), "512 B")
        XCTAssertEqual(AsrModelsBridge.formatBytes(1023), "1023 B")
        XCTAssertEqual(AsrModelsBridge.formatBytes(1024), "1.0 KiB")
        XCTAssertEqual(AsrModelsBridge.formatBytes(1536), "1.5 KiB")
        XCTAssertEqual(AsrModelsBridge.formatBytes(2 * 1024 * 1024), "2.0 MiB")
        XCTAssertEqual(AsrModelsBridge.formatBytes(1_610_612_736), "1.5 GiB")
    }

    func testDestFolderURLResolution() throws {
        let bridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "",
                    configPath: nil,
                    hasAsrFeature: true,
                    whisperFilename: "w.bin",
                    vadFilename: "v.bin"
                )
            },
            startRun: { _ in FakeAsrModelsRunHandle() }
        )

        // Existing directory returns itself.
        bridge.destDir = tempDir.path
        XCTAssertEqual(bridge.destFolderURL().path, tempDir.path)

        // Missing nested directory walks up to the nearest existing parent directory.
        let nested = tempDir.appendingPathComponent("nested/deep/models", isDirectory: true)
        bridge.destDir = nested.path
        XCTAssertEqual(bridge.destFolderURL().path, tempDir.path)

        // Regular file walks up to its containing directory.
        let fileURL = tempDir.appendingPathComponent("not-a-dir")
        try Data("x".utf8).write(to: fileURL)
        bridge.destDir = fileURL.path
        XCTAssertEqual(bridge.destFolderURL().path, tempDir.path)

        // Relative and empty paths fall back to the user's home directory.
        let homeURL = FileManager.default.homeDirectoryForCurrentUser
        bridge.destDir = "relative/models"
        XCTAssertEqual(bridge.destFolderURL(), homeURL)

        bridge.destDir = "   "
        XCTAssertEqual(bridge.destFolderURL(), homeURL)
    }

    func testProgressModelDoneAndFinishedSuccess() async throws {
        let run1 = FakeAsrModelsRunHandle()
        let run2 = FakeAsrModelsRunHandle()
        var queuedRuns = [run1, run2]
        var capturedRequests: [AsrModelsRequest] = []

        let bridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "/tmp/models-default",
                    configPath: nil,
                    hasAsrFeature: false,
                    whisperFilename: "whisper.bin",
                    vadFilename: "vad.bin"
                )
            },
            startRun: { req in
                capturedRequests.append(req)
                return queuedRuns.removeFirst()
            }
        )

        // Blank destDir blocks start().
        bridge.destDir = "   "
        XCTAssertFalse(bridge.canStart)
        bridge.start()
        XCTAssertFalse(bridge.running)
        XCTAssertTrue(capturedRequests.isEmpty)

        bridge.destDir = "  /tmp/models/./sub/..  "
        bridge.vadOnly = true
        bridge.force = true
        XCTAssertTrue(bridge.canStart)

        bridge.start()
        XCTAssertTrue(bridge.running)
        XCTAssertFalse(bridge.cancelling)
        XCTAssertFalse(bridge.completed)
        XCTAssertTrue(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.0)
        XCTAssertEqual(bridge.statusMessage, "Starting download…")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertFalse(bridge.canStart)
        XCTAssertEqual(
            capturedRequests,
            [AsrModelsRequest(destDir: "/tmp/models", vadOnly: true, force: true)]
        )

        // Indeterminate with 0 downloaded bytes.
        run1.push(.progress(modelIndex: 0, totalModels: 2, filename: "whisper.bin", downloaded: 0, total: nil))
        try await waitUntil("indeterminate 0 B") {
            bridge.statusMessage == "Downloading whisper.bin (1/2)…"
        }
        XCTAssertTrue(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.0)
        XCTAssertFalse(bridge.statusIsError)

        // Indeterminate with positive downloaded bytes.
        run1.push(.progress(modelIndex: 0, totalModels: 2, filename: "whisper.bin", downloaded: 2048, total: nil))
        try await waitUntil("indeterminate 2.0 KiB") {
            bridge.statusMessage == "Downloading whisper.bin (1/2): 2.0 KiB"
        }
        XCTAssertTrue(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.0)

        // Zero total & zero totalModels safety: no NaN, clamped 0...1.
        run1.push(.progress(modelIndex: 0, totalModels: 0, filename: "whisper.bin", downloaded: 10, total: 0))
        try await waitUntil("zero-total safety") {
            bridge.statusMessage == "Downloading whisper.bin (1/1): 10 B"
        }
        XCTAssertFalse(bridge.progressValue.isNaN)
        XCTAssertTrue((0.0...1.0).contains(bridge.progressValue))
        XCTAssertTrue(bridge.progressIndeterminate)

        // Out-of-bounds downloaded > total and modelIndex >= totalModels clamps cleanly to 0...1.
        run1.push(.progress(modelIndex: 5, totalModels: 2, filename: "vad.bin", downloaded: 200, total: 100))
        try await waitUntil("clamped bounds") {
            bridge.statusMessage == "Downloading vad.bin (2/2): 200 B / 100 B"
        }
        XCTAssertFalse(bridge.progressValue.isNaN)
        XCTAssertEqual(bridge.progressValue, 1.0)
        XCTAssertFalse(bridge.progressIndeterminate)

        // Determinate progress.
        run1.push(.progress(modelIndex: 0, totalModels: 2, filename: "whisper.bin", downloaded: 500, total: 1000))
        try await waitUntil("determinate 500/1000") {
            bridge.statusMessage == "Downloading whisper.bin (1/2): 500 B / 1000 B"
        }
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.25, accuracy: 1e-9)

        // modelDone: downloaded vs upToDate.
        run1.push(.modelDone(modelIndex: 0, totalModels: 2, filename: "whisper.bin", upToDate: false, bytes: 1_572_864))
        try await waitUntil("modelDone downloaded") {
            bridge.statusMessage == "Downloaded whisper.bin (1.5 MiB)"
        }
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 0.5, accuracy: 1e-9)

        run1.push(.modelDone(modelIndex: 1, totalModels: 2, filename: "vad.bin", upToDate: true, bytes: 2048))
        try await waitUntil("modelDone up to date") {
            bridge.statusMessage == "Up to date: vad.bin (2.0 KiB)"
        }
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 1.0, accuracy: 1e-9)

        // finished success with destDir.
        run1.push(.finished(
            cancelled: false,
            error: nil,
            destDir: "/tmp/resolved/./models/",
            snippet: "[asr]\nmodel = \"small\"\n",
            configPath: "/tmp/config.toml",
            hasAsrFeature: true
        ))
        run1.finishStream()

        try await waitUntil("run1 finished") { !bridge.running }
        XCTAssertFalse(bridge.cancelling)
        XCTAssertTrue(bridge.completed)
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.progressValue, 1.0)
        XCTAssertEqual(bridge.destDir, "/tmp/resolved/models")
        XCTAssertEqual(bridge.snippet, "[asr]\nmodel = \"small\"\n")
        XCTAssertEqual(bridge.configPath, "/tmp/config.toml")
        XCTAssertTrue(bridge.hasAsrFeature)
        XCTAssertEqual(bridge.statusMessage, "Models ready in /tmp/resolved/models")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertTrue(bridge.canStart)

        // Second run: finished success with nil destDir falls back to "Models ready."
        run2.push(.finished(
            cancelled: false,
            error: nil,
            destDir: nil,
            snippet: nil,
            configPath: nil,
            hasAsrFeature: false
        ))
        run2.finishStream()
        bridge.start()
        try await waitUntil("run2 finished") { !bridge.running }
        XCTAssertTrue(bridge.completed)
        XCTAssertEqual(bridge.progressValue, 1.0)
        XCTAssertEqual(bridge.statusMessage, "Models ready.")
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertEqual(bridge.configPath, "")
        XCTAssertFalse(bridge.hasAsrFeature)
        XCTAssertFalse(bridge.statusIsError)
    }

    func testCancelPreservesCancellingStatusAndCompletesCancelled() async throws {
        let run = FakeAsrModelsRunHandle()
        let bridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "/tmp/models",
                    configPath: nil,
                    hasAsrFeature: true,
                    whisperFilename: "w.bin",
                    vadFilename: "v.bin"
                )
            },
            startRun: { _ in run }
        )

        bridge.destDir = "/tmp/models"
        bridge.vadOnly = false
        bridge.force = false

        bridge.start()
        XCTAssertTrue(bridge.running)

        // Mutations while running are ignored.
        bridge.destDir = "/tmp/ignored"
        bridge.vadOnly = true
        bridge.force = true
        XCTAssertEqual(bridge.destDir, "/tmp/models")
        XCTAssertFalse(bridge.vadOnly)
        XCTAssertFalse(bridge.force)

        XCTAssertTrue(run.waitForNextCallCount(atLeast: 1))

        bridge.cancel()
        bridge.cancel()
        XCTAssertTrue(bridge.cancelling)
        XCTAssertEqual(bridge.statusMessage, "Cancelling…")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(run.cancelCount, 1)

        // Mid-cancel progress and modelDone update progress without overwriting "Cancelling…".
        run.push(.progress(modelIndex: 0, totalModels: 2, filename: "w.bin", downloaded: 500, total: 1000))
        try await waitUntil("mid-cancel progress") { abs(bridge.progressValue - 0.25) < 1e-9 }
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.statusMessage, "Cancelling…")

        run.push(.modelDone(modelIndex: 0, totalModels: 2, filename: "w.bin", upToDate: false, bytes: 1000))
        try await waitUntil("mid-cancel modelDone") { abs(bridge.progressValue - 0.5) < 1e-9 }
        XCTAssertEqual(bridge.statusMessage, "Cancelling…")

        run.push(.finished(
            cancelled: true,
            error: nil,
            destDir: nil,
            snippet: "should-be-cleared",
            configPath: "/tmp/updated.toml",
            hasAsrFeature: false
        ))
        run.finishStream()

        try await waitUntil("cancelled finished") { !bridge.running }
        XCTAssertFalse(bridge.cancelling)
        XCTAssertFalse(bridge.completed)
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertEqual(bridge.statusMessage, "Download cancelled.")
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertEqual(bridge.configPath, "/tmp/updated.toml")
        XCTAssertFalse(bridge.hasAsrFeature)
    }

    func testFinishedErrorSetsErrorStatusAndClearsSnippet() async throws {
        let runOk = FakeAsrModelsRunHandle()
        let runErr = FakeAsrModelsRunHandle()
        var queuedRuns = [runOk, runErr]

        let bridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "/tmp/models",
                    configPath: nil,
                    hasAsrFeature: true,
                    whisperFilename: "w.bin",
                    vadFilename: "v.bin"
                )
            },
            startRun: { _ in queuedRuns.removeFirst() }
        )

        bridge.destDir = "/tmp/models"
        runOk.push(.finished(
            cancelled: false,
            error: nil,
            destDir: "/tmp/models",
            snippet: "[asr]\nenabled = true\n",
            configPath: nil,
            hasAsrFeature: true
        ))
        runOk.finishStream()
        bridge.start()
        try await waitUntil("first run completed") { !bridge.running }
        XCTAssertEqual(bridge.snippet, "[asr]\nenabled = true\n")

        runErr.push(.finished(
            cancelled: false,
            error: "checksum mismatch",
            destDir: nil,
            snippet: "ignored-on-error",
            configPath: nil,
            hasAsrFeature: true
        ))
        runErr.finishStream()
        bridge.start()
        try await waitUntil("error run finished") { !bridge.running }

        XCTAssertFalse(bridge.completed)
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertTrue(bridge.statusIsError)
        XCTAssertEqual(bridge.statusMessage, "checksum mismatch")
        XCTAssertEqual(bridge.snippet, "")
    }

    func testCloseRunDetachesStaleEventsAndHandlesUnexpectedStreamEnd() async throws {
        let run1 = FakeAsrModelsRunHandle()
        let run2 = FakeAsrModelsRunHandle()
        var queuedRuns = [run1, run2]

        let bridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "/tmp/models",
                    configPath: nil,
                    hasAsrFeature: true,
                    whisperFilename: "w.bin",
                    vadFilename: "v.bin"
                )
            },
            startRun: { _ in queuedRuns.removeFirst() }
        )

        bridge.destDir = "/tmp/models"
        run1.push(.progress(modelIndex: 0, totalModels: 1, filename: "w.bin", downloaded: 100, total: 1000))
        run1.setEmitOnClose(.finished(
            cancelled: false,
            error: "late error from stale run",
            destDir: nil,
            snippet: "stale-snippet",
            configPath: nil,
            hasAsrFeature: false
        ))

        bridge.start()
        try await waitUntil("initial progress delivered") { abs(bridge.progressValue - 0.1) < 1e-9 }
        XCTAssertTrue(run1.waitForNextCallCount(atLeast: 2))

        bridge.closeRun()
        XCTAssertEqual(run1.closeCount, 1)
        XCTAssertFalse(bridge.running)
        XCTAssertFalse(bridge.cancelling)
        XCTAssertFalse(bridge.progressIndeterminate)

        // Drain any main-queue dispatches enqueued by the old reader thread before closeRun() returned.
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async {
                continuation.resume()
            }
        }
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertNotEqual(bridge.statusMessage, "late error from stale run")
        XCTAssertEqual(bridge.snippet, "")
        XCTAssertEqual(bridge.progressValue, 0.1, accuracy: 1e-9)

        // Stream ending (nextEvent() == nil) without a .finished event clears running/cancelling/progressIndeterminate.
        run2.push(.progress(modelIndex: 0, totalModels: 1, filename: "v.bin", downloaded: 0, total: nil))
        bridge.start()
        try await waitUntil("run2 indeterminate progress") {
            bridge.statusMessage == "Downloading v.bin (1/1)…"
        }
        XCTAssertTrue(bridge.progressIndeterminate)

        bridge.cancel()
        XCTAssertTrue(bridge.cancelling)
        run2.finishStream()

        try await waitUntil("unexpected stream end cleared state") { !bridge.running }
        XCTAssertFalse(bridge.running)
        XCTAssertFalse(bridge.cancelling)
        XCTAssertFalse(bridge.progressIndeterminate)
        XCTAssertFalse(bridge.completed)
        XCTAssertTrue(bridge.canStart)
    }
}
