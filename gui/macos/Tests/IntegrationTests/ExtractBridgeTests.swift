import Darwin
import Foundation
import XCTest
@testable import SubcheckCore

@MainActor
final class ExtractBridgeTests: IsolatedBridgeTestCase {
    func testInspectsTyposFixtureDefaultOutputOverwriteGuardAndExtractsToTempFile() async throws {
        let typosPath = Self.typosFixture.path
        let bridge = ExtractBridge()

        bridge.setSource(typosPath)
        XCTAssertTrue(bridge.inspecting)
        XCTAssertFalse(bridge.canExtract)
        try await waitUntil("typos inspect finished") { !bridge.inspecting }

        XCTAssertEqual(bridge.sourcePath, typosPath)
        XCTAssertEqual(bridge.truncatedWarning, "")
        XCTAssertEqual(bridge.tracks.count, 1)
        XCTAssertEqual(bridge.tracks[0].id, 0)
        XCTAssertEqual(bridge.tracks[0].format, "ASS")
        XCTAssertEqual(bridge.tracks[0].fileExtension, "ass")
        XCTAssertEqual(bridge.selectedTrackIndex, 0)
        XCTAssertFalse(bridge.outputCustomized)
        XCTAssertEqual(
            bridge.outputPath,
            Self.typosFixture.deletingLastPathComponent().appendingPathComponent("typos.track0.ass").path
        )

        // Extract to temp file and verify overwrite guard when output file already exists.
        let outURL = tempDir.appendingPathComponent("typos-extracted.ass")
        bridge.setOutput(outURL.path)
        XCTAssertTrue(bridge.outputCustomized)
        XCTAssertEqual(bridge.outputPath, outURL.path)
        XCTAssertFalse(bridge.outputExists)
        XCTAssertFalse(bridge.overwriteExisting)
        XCTAssertTrue(bridge.canExtract)

        bridge.extract()
        XCTAssertTrue(bridge.extracting)
        XCTAssertFalse(bridge.canExtract)
        try await waitUntil("typos extract finished") { !bridge.extracting }

        XCTAssertFalse(bridge.statusIsError)
        XCTAssertTrue(bridge.statusMessage.contains("Extracted"))
        XCTAssertTrue(FileManager.default.fileExists(atPath: outURL.path))
        XCTAssertEqual(
            try Data(contentsOf: outURL),
            try Data(contentsOf: Self.fixtureURL("expected/typos.track0.ass"))
        )

        // Existing output file blocks canExtract until overwriteExisting = true.
        XCTAssertTrue(bridge.outputExists)
        XCTAssertFalse(bridge.overwriteExisting)
        XCTAssertFalse(bridge.canExtract)

        try Data("sentinel".utf8).write(to: outURL)
        bridge.extract()
        XCTAssertTrue(bridge.statusIsError)
        XCTAssertTrue(bridge.statusMessage.contains("already exists"))
        XCTAssertEqual(try Data(contentsOf: outURL), Data("sentinel".utf8))

        bridge.overwriteExisting = true
        XCTAssertTrue(bridge.canExtract)
        bridge.extract()
        try await waitUntil("typos overwrite finished") { !bridge.extracting }
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(
            try Data(contentsOf: outURL),
            try Data(contentsOf: Self.fixtureURL("expected/typos.track0.ass"))
        )

        // Removing the file and calling refreshOutputExists clears outputExists.
        try FileManager.default.removeItem(at: outURL)
        bridge.refreshOutputExists()
        XCTAssertFalse(bridge.outputExists)
        bridge.refreshOutputExists()
    }

    func testMultiTrackSelectionCustomOutputErrorPathsAndReset() async throws {
        let multiURL = Self.fixtureURL("multi.mkv")
        let bridge = ExtractBridge()
        bridge.reset(multiURL.path)
        try await waitUntil("multi inspect finished") { !bridge.inspecting }

        XCTAssertEqual(bridge.tracks.count, 3)
        XCTAssertEqual(bridge.selectedTrackIndex, 0)
        XCTAssertEqual(
            bridge.outputPath,
            multiURL.deletingLastPathComponent().appendingPathComponent("multi.track1.ass").path
        )

        bridge.selectTrack(1)
        XCTAssertEqual(bridge.selectedTrackIndex, 1)
        XCTAssertEqual(
            bridge.outputPath,
            multiURL.deletingLastPathComponent().appendingPathComponent("multi.track2.ass").path
        )

        let customOut = tempDir.appendingPathComponent("custom.ass")
        bridge.setOutput(customOut.path)
        bridge.selectTrack(0)
        XCTAssertEqual(bridge.selectedTrackIndex, 0)
        XCTAssertEqual(bridge.outputPath, customOut.path)

        bridge.extract()
        try await waitUntil("multi track 1 extract finished") { !bridge.extracting }
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(
            try Data(contentsOf: customOut),
            try Data(contentsOf: Self.fixtureURL("expected/multi.track1.ass"))
        )

        bridge.overwriteExisting = true
        bridge.selectTrack(1)
        bridge.extract()
        try await waitUntil("multi track 2 extract finished") { !bridge.extracting }
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(
            try Data(contentsOf: customOut),
            try Data(contentsOf: Self.fixtureURL("expected/multi.track2.ass"))
        )

        // Extracting to an unwritable directory surfaces ExtractOutcome.err cleanly.
        bridge.setOutput(tempDir.appendingPathComponent("missing-subdir/out.ass").path)
        bridge.extract()
        try await waitUntil("unwritable extract finished") { !bridge.extracting }
        XCTAssertTrue(bridge.statusIsError)
        XCTAssertFalse(bridge.statusMessage.isEmpty)

        // Resetting clears all state and guards out-of-range track selection.
        bridge.selectTrack(-1)
        bridge.selectTrack(99)
        bridge.reset("")
        XCTAssertEqual(bridge.sourcePath, "")
        XCTAssertTrue(bridge.tracks.isEmpty)
        XCTAssertNil(bridge.selectedTrackIndex)
        XCTAssertEqual(bridge.outputPath, "")
        XCTAssertFalse(bridge.outputCustomized)
        XCTAssertFalse(bridge.overwriteExisting)
        XCTAssertFalse(bridge.canExtract)
        bridge.extract()
        XCTAssertTrue(bridge.statusIsError)
    }

    func testEmptyMissingTruncatedStaleInspectRaceAndDeinitBound() async throws {
        let bridge = ExtractBridge()

        // audio.mkv has 0 text subtitle tracks.
        bridge.reset(Self.fixtureURL("audio.mkv").path)
        try await waitUntil("audio inspect finished") { !bridge.inspecting }
        XCTAssertTrue(bridge.tracks.isEmpty)
        XCTAssertNil(bridge.selectedTrackIndex)
        XCTAssertFalse(bridge.canExtract)
        XCTAssertFalse(bridge.statusMessage.isEmpty)
        XCTAssertFalse(bridge.statusIsError)

        // Missing MKV reports error and disables extract.
        bridge.setSource(Self.fixtureURL("missing.mkv").path)
        try await waitUntil("missing inspect finished") { !bridge.inspecting }
        XCTAssertTrue(bridge.tracks.isEmpty)
        XCTAssertNil(bridge.selectedTrackIndex)
        XCTAssertFalse(bridge.canExtract)
        XCTAssertTrue(bridge.statusIsError)
        XCTAssertFalse(bridge.statusMessage.isEmpty)

        // Truncated MKV surfaces truncatedWarning while still listing tracks and extracting.
        let truncURL = tempDir.appendingPathComponent("trunc.mkv")
        try FileManager.default.copyItem(at: Self.fixtureURL("ass-plain.mkv"), to: truncURL)
        let handle = try FileHandle(forUpdating: truncURL)
        let size = try handle.seekToEnd()
        try handle.truncate(atOffset: size - 1)
        try handle.close()

        bridge.setSource(truncURL.path)
        try await waitUntil("trunc inspect finished") { !bridge.inspecting }
        XCTAssertTrue(bridge.truncatedWarning.contains("truncated"))
        XCTAssertEqual(bridge.tracks.count, 1)
        bridge.setOutput(tempDir.appendingPathComponent("trunc-out.ass").path)
        bridge.extract()
        try await waitUntil("trunc extract finished") { !bridge.extracting }
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertTrue(bridge.truncatedWarning.contains("truncated"))

        // Blank path clears state.
        bridge.setSource("   ")
        XCTAssertEqual(bridge.sourcePath, "")
        XCTAssertTrue(bridge.tracks.isEmpty)

        // Rapid-fire setSource(pathA) -> setSource(pathB) lands on pathB.
        let pathA = Self.fixtureURL("ass-plain.mkv").path
        let pathB = Self.fixtureURL("multi.mkv").path
        bridge.setSource(pathA)
        bridge.setSource(pathB)
        try await waitUntil("rapid switch finished") { !bridge.inspecting }
        XCTAssertEqual(bridge.sourcePath, pathB)
        XCTAssertEqual(bridge.tracks.count, 3)

        // Deterministic late-arrival race via mkfifo.
        let fifoPath = tempDir.appendingPathComponent("slow.mkv").path
        XCTAssertEqual(Darwin.mkfifo(fifoPath, 0o600), 0)
        bridge.setSource(fifoPath)
        try await Task.sleep(for: .milliseconds(25))
        bridge.setSource(pathB)
        try await waitUntil("race pathB finished") { !bridge.inspecting }
        XCTAssertEqual(bridge.sourcePath, pathB)
        XCTAssertEqual(bridge.tracks.count, 3)
        XCTAssertFalse(bridge.statusIsError)

        Self.unblockFifo(fifoPath)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(bridge.sourcePath, pathB)
        XCTAssertEqual(bridge.tracks.count, 3)
        XCTAssertFalse(bridge.statusIsError)
        XCTAssertEqual(bridge.selectedTrackIndex, 0)

        // Deinit bounds stalled worker wait cleanly (< 1.5s).
        let stalledFifo = tempDir.appendingPathComponent("stalled-extract.mkv").path
        XCTAssertEqual(Darwin.mkfifo(stalledFifo, 0o600), 0)
        var doomedBridge: ExtractBridge? = ExtractBridge()
        doomedBridge?.setSource(stalledFifo)
        try await Task.sleep(for: .milliseconds(25))
        let start = ContinuousClock.now
        doomedBridge = nil
        let elapsed = ContinuousClock.now - start
        XCTAssertLessThan(elapsed, .milliseconds(1500))
        Self.unblockFifo(stalledFifo)
    }

    private static func fixtureURL(_ relative: String) -> URL {
        repoRoot.appendingPathComponent("core/tests/fixtures").appendingPathComponent(relative)
    }

    private static func unblockFifo(_ path: String) {
        let fd = Darwin.open(path, O_WRONLY | O_NONBLOCK)
        if fd >= 0 {
            Darwin.close(fd)
        }
    }
}
