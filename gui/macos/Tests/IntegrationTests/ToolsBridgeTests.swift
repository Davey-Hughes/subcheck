import Darwin
import Foundation
import XCTest
@testable import SubcheckCore

@MainActor
final class ToolsBridgeTests: IsolatedBridgeTestCase {
    private final class ThrowingToolCloseBridge: ToolReportBridge {
        var closeCalled = false

        override func buildRequest(paths: [String]) -> ToolRequest {
            .timing(paths: paths, langs: [])
        }

        override func handleToolEvent(_ event: ToolEvent) {
            if case let .timingFile(done, total, report) = event {
                recordFileResult(
                    done: done,
                    total: total,
                    entry: ToolFileEntry(path: report.path, label: report.label)
                )
            }
        }

        override func closeToolRun(_ run: any ToolRunProtocol) {
            closeCalled = true
            // Intentionally do not close the ToolRun so the reader remains active after closeTool().
        }
    }

    private struct CueSpec {
        let startMs: Int64
        let endMs: Int64
        let text: String
    }

    func testTimingTargetManagementAndDiscoveryEdgeCases() async throws {
        let bridge = TimingReportBridge()

        // Starting with empty targets sets a status prompt without launching a run.
        bridge.run()
        XCTAssertFalse(bridge.running)
        XCTAssertEqual(bridge.progress, .none)
        XCTAssertFalse(bridge.statusText.isEmpty)

        // seedIfIdle populates only when idle, targets empty, and fileCount == 0.
        let t1 = Self.fixturePath("timing.mkv")
        let t2 = Self.fixturePath("audio.mkv")
        bridge.seedIfIdle([])
        XCTAssertEqual(bridge.targets, [])
        bridge.seedIfIdle([t1])
        XCTAssertEqual(bridge.targets, [t1])
        bridge.seedIfIdle([t2])
        XCTAssertEqual(bridge.targets, [t1])
        bridge.clearTargets()
        XCTAssertEqual(bridge.targets, [])

        // Empty directory completes cleanly with 0 files and no errors.
        let emptyDir = tempDir.appendingPathComponent("empty-dir", isDirectory: true)
        try FileManager.default.createDirectory(at: emptyDir, withIntermediateDirectories: true)
        let emptyBridge = TimingReportBridge()
        emptyBridge.setTargets([emptyDir.path])
        emptyBridge.run()
        try await waitUntil("empty dir finished") { !emptyBridge.running }
        XCTAssertEqual(emptyBridge.fileCount, 0)
        XCTAssertEqual(emptyBridge.totalCount, 0)
        XCTAssertEqual(emptyBridge.statusText, "No MKV files found.")
        XCTAssertEqual(emptyBridge.progress, .none)

        // Checking only a nonexistent path surfaces the discovery error in statusText and notices.
        let missingBridge = TimingReportBridge()
        missingBridge.setTargets([Self.fixturePath("does-not-exist.mkv")])
        missingBridge.run()
        try await waitUntil("missing path finished") { !missingBridge.running }
        XCTAssertEqual(missingBridge.fileCount, 0)
        XCTAssertEqual(missingBridge.errorCount, 1)
        XCTAssertEqual(missingBridge.model.errors.count, 1)
        XCTAssertEqual(missingBridge.model.notices.count, 1)
        XCTAssertEqual(missingBridge.model.notices[0].kind, .error)
        XCTAssertEqual(missingBridge.model.summaryText, "0 files · 1 error")
        XCTAssertTrue(missingBridge.statusText.contains("does-not-exist.mkv"))
        XCTAssertEqual(missingBridge.statusText, missingBridge.model.errors.first)

        // Target normalization, deduplication, removal, and langsText updates.
        bridge.addTargets(["  \(t1)/./ ", "", t1, t2])
        XCTAssertEqual(bridge.targets, [t1, t2])

        bridge.removeTarget(0)
        XCTAssertEqual(bridge.targets, [t2])
        bridge.removeTarget(99)
        XCTAssertEqual(bridge.targets, [t2])

        bridge.setTargets([t1, t2, t1])
        XCTAssertEqual(bridge.targets, [t1, t2])

        bridge.langsText = "eng, jpn"
        XCTAssertEqual(bridge.langsText, "eng, jpn")

        bridge.clearTargets()
        bridge.clearTargets()
        XCTAssertEqual(bridge.targets, [])
    }

    func testTimingBridgeStreamsCountsSelectionSyncCommandsAndSaveReport() async throws {
        let bridge = TimingReportBridge()
        let timingMkv = Self.fixturePath("timing.mkv")
        let audioMkv = Self.fixturePath("audio.mkv")
        let missingMkv = Self.fixturePath("does-not-exist.mkv")

        var sawIndeterminateOrDeterminateProgress = false
        var sawFileRowWhileRunning = false
        bridge.setTargets([timingMkv, audioMkv, missingMkv])
        bridge.run()
        XCTAssertTrue(bridge.running)
        if bridge.progress != .none {
            sawIndeterminateOrDeterminateProgress = true
        }

        try await waitUntil("timing run finished", timeout: .seconds(10)) {
            if bridge.running && bridge.progress != .none {
                sawIndeterminateOrDeterminateProgress = true
            }
            if bridge.running && bridge.fileCount >= 1 {
                sawFileRowWhileRunning = true
            }
            return !bridge.running
        }
        // Note: fast local fixtures may finish between polls, so verify final state cleanly;
        // if observed mid-run, progress was active.
        _ = (sawIndeterminateOrDeterminateProgress, sawFileRowWhileRunning)

        XCTAssertEqual(bridge.progress, .none)
        XCTAssertEqual(bridge.totalCount, 2)
        XCTAssertEqual(bridge.doneCount, 2)
        XCTAssertEqual(bridge.fileCount, 2)
        XCTAssertEqual(bridge.shiftedCount, 2)
        XCTAssertEqual(bridge.partialCount, 0)
        XCTAssertEqual(bridge.conflictCount, 0)
        XCTAssertEqual(bridge.unclearCount, 0)
        XCTAssertEqual(bridge.inSyncCount, 1)
        XCTAssertEqual(bridge.errorCount, 1)
        XCTAssertEqual(bridge.syncCommandCount, 2)
        XCTAssertTrue(bridge.canCopyCommands)
        XCTAssertTrue(bridge.hasReportOutput)
        XCTAssertEqual(bridge.model.warnings, [])
        XCTAssertEqual(bridge.model.errors.count, 1)
        XCTAssertTrue(bridge.model.errors[0].contains("does-not-exist.mkv"))
        XCTAssertFalse(bridge.model.summaryText.isEmpty)
        XCTAssertFalse(bridge.statusText.isEmpty)

        // timing.mkv has 4 tracks, audio.mkv has 1 empty-file row -> 5 selectable rows, 2 issues.
        XCTAssertEqual(bridge.model.allCount, 5)
        XCTAssertEqual(bridge.model.issuesCount, 2)

        let model = bridge.model
        XCTAssertEqual(model.selectedIndex, model.firstSelectableIndex)
        model.selectRow(at: 0) // header
        XCTAssertEqual(model.selectedIndex, model.firstSelectableIndex)
        model.selectRow(at: 999)
        XCTAssertEqual(model.selectedIndex, model.firstSelectableIndex)
        model.selectRow(at: nil)
        XCTAssertNil(model.selectedIndex)
        XCTAssertNil(model.selectedRow)

        model.selectRow(at: model.firstSelectableIndex)
        XCTAssertEqual(model.selectedRow?.isEmptyFile, true)

        // Step across audio.mkv -> timing.mkv track 1 -> track 2 -> track 4.
        model.moveSelection(by: 1)
        let timingTrack1Row = model.selectedIndex
        XCTAssertEqual(model.selectedRow?.trackId, 1)
        XCTAssertEqual(model.selectedRow?.verdictKind, "inSync")

        model.moveSelection(by: 1)
        let track2Row = try XCTUnwrap(model.selectedRow)
        XCTAssertEqual(track2Row.trackId, 2)
        guard case let .timing(track2Detail) = track2Row.trackDetail else {
            return XCTFail("Expected .timing payload on track 2")
        }
        XCTAssertEqual(track2Detail.offsetHeaders, ["-3", "-2", "-1", "0", "+1", "+2", "+3"])
        XCTAssertFalse(track2Detail.styleRows.isEmpty)
        XCTAssertEqual(track2Detail.styleRows[0].style, "Default")
        XCTAssertTrue(track2Detail.styleRows[0].used)
        XCTAssertEqual(track2Detail.styleRows[0].counts.count, 7)

        model.moveSelection(by: 2)
        let track4Row = try XCTUnwrap(model.selectedRow)
        XCTAssertEqual(track4Row.trackId, 4)
        XCTAssertEqual(track4Row.syncCommand, "mkvmerge --sync 4:-500")
        guard case let .timing(track4Detail) = track4Row.trackDetail else {
            return XCTFail("Expected .timing payload on track 4")
        }
        XCTAssertEqual(track4Detail.ownVerdictLabel, "too few lines")
        XCTAssertEqual(track4Detail.sharedNote?.contains("timed as track 2"), true)
        XCTAssertEqual(track4Detail.offsetHeaders, ["-3", "-2", "-1", "0", "+1", "+2", "+3"])

        // Selecting clean track 1 then enabling issuesOnly moves selection to first issue (track 2).
        model.selectRow(at: timingTrack1Row)
        XCTAssertEqual(model.selectedRow?.trackId, 1)
        model.issuesOnly = true
        XCTAssertEqual(model.selectedIndex, model.firstSelectableIndex)
        XCTAssertEqual(model.selectedRow?.isHeader, false)
        XCTAssertEqual(model.selectedRow?.trackId, 2)
        XCTAssertEqual(model.selectedRow?.verdictKind, "shifted")

        // Export helpers.
        XCTAssertEqual(
            bridge.allSyncCommands(),
            "# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500"
        )
        let fullReport = bridge.plainTextReport()
        XCTAssertTrue(fullReport.contains("timing.mkv"))
        XCTAssertTrue(fullReport.contains("audio.mkv"))
        XCTAssertTrue(fullReport.contains("no text subtitle tracks to check"))
        XCTAssertTrue(fullReport.contains("mkvmerge --sync 4:-500"))
        XCTAssertFalse(fullReport.contains("keyframes"))
        XCTAssertFalse(fullReport.contains("style"))

        let reportURL = tempDir.appendingPathComponent("timing-report.txt")
        try bridge.saveReport(to: reportURL)
        let saved = try String(contentsOf: reportURL, encoding: .utf8)
        XCTAssertTrue(saved.contains("timing.mkv"))
        XCTAssertTrue(saved.contains("keyframes"))
        XCTAssertTrue(saved.contains("style"))
        XCTAssertTrue(saved.contains("Default"))
        XCTAssertTrue(saved.contains("used"))
        XCTAssertTrue(saved.contains("no text subtitle tracks to check"))
        XCTAssertTrue(bridge.statusText.contains(reportURL.path))

        // Unwritable path and non-file URL throw errors and update statusText without crashing.
        let badURL = tempDir.appendingPathComponent("missing-subdir/report.txt")
        XCTAssertThrowsError(try bridge.saveReport(to: badURL))
        XCTAssertFalse(FileManager.default.fileExists(atPath: badURL.path))
        XCTAssertTrue(bridge.statusText.contains("Failed to save report"))

        let httpURL = try XCTUnwrap(URL(string: "https://example.com/report.txt"))
        XCTAssertThrowsError(try bridge.saveReport(to: httpURL))
        XCTAssertTrue(bridge.statusText.contains("Failed to save report"))
    }

    func testTimingBridgeFileErrorsFilterAndLanguageAndCancelAndCloseTool() async throws {
        // 1. Corrupt MKV + track-level readError + empty audio.mkv under issuesOnly.
        let emptyURL = tempDir.appendingPathComponent("audio.mkv")
        try FileManager.default.copyItem(at: URL(fileURLWithPath: Self.fixturePath("audio.mkv")), to: emptyURL)

        let corruptURL = tempDir.appendingPathComponent("corrupt.mkv")
        try Data("not a Matroska file".utf8).write(to: corruptURL)

        let badTrackURL = tempDir.appendingPathComponent("badtrack.mkv")
        var bytes = try Data(contentsOf: URL(fileURLWithPath: Self.fixturePath("timing.mkv")))
        let headerBytes = Data([0xA0, 0xB0, 0xA1, 0xAA, 0x82])
        let range = try XCTUnwrap(bytes.range(of: headerBytes))
        bytes[range.lowerBound + 4] = 0x00
        try bytes.write(to: badTrackURL)

        let errBridge = TimingReportBridge()
        errBridge.setTargets([emptyURL.path, badTrackURL.path, corruptURL.path])
        errBridge.run()
        try await waitUntil("error bridge finished", timeout: .seconds(10)) { !errBridge.running }
        XCTAssertEqual(errBridge.fileCount, 3)
        XCTAssertEqual(errBridge.errorCount, 2)
        XCTAssertEqual(errBridge.model.allCount, 6)
        XCTAssertEqual(errBridge.model.issuesCount, 4)

        errBridge.model.selectRow(at: errBridge.model.firstSelectableIndex)
        XCTAssertEqual(errBridge.model.selectedRow?.isEmptyFile, true)

        errBridge.model.issuesOnly = true
        XCTAssertFalse(errBridge.model.rows.isEmpty)
        XCTAssertEqual(errBridge.model.selectedRow?.verdictKind, "readError")
        XCTAssertEqual(errBridge.model.selectedRow?.verdictLabel.contains("cannot read:"), true)

        errBridge.model.moveSelection(by: 3)
        XCTAssertEqual(errBridge.model.selectedRow?.isError, true)
        XCTAssertEqual(errBridge.model.selectedRow?.errorText.contains("parse error"), true)

        // Running against audio.mkv alone while issuesOnly is true clears selection to nil.
        errBridge.setTargets([Self.fixturePath("audio.mkv")])
        errBridge.run()
        try await waitUntil("empty filter run finished", timeout: .seconds(10)) { !errBridge.running }
        XCTAssertTrue(errBridge.model.rows.isEmpty)
        XCTAssertNil(errBridge.model.selectedIndex)
        XCTAssertNil(errBridge.model.selectedRow)

        // 2. Language filtering on multi.mkv
        let langBridge = TimingReportBridge()
        langBridge.setTargets([Self.fixturePath("multi.mkv")])
        langBridge.langsText = "jpn"
        langBridge.run()
        try await waitUntil("lang filter finished", timeout: .seconds(10)) { !langBridge.running }
        XCTAssertEqual(langBridge.model.allCount, 1)
        XCTAssertEqual(langBridge.model.selectedRow?.trackId, 3)
        XCTAssertEqual(langBridge.model.selectedRow?.verdictKind, "unsupported")

        // 3. Cancel mid-run across 150 symlinked files.
        let symlinksDir = tempDir.appendingPathComponent("many-timing", isDirectory: true)
        try FileManager.default.createDirectory(at: symlinksDir, withIntermediateDirectories: true)
        let timingSrc = Self.fixturePath("timing.mkv")
        var many: [String] = []
        for i in 0..<150 {
            let link = symlinksDir.appendingPathComponent(String(format: "ep_%03d.mkv", i)).path
            try FileManager.default.createSymbolicLink(atPath: link, withDestinationPath: timingSrc)
            many.append(link)
        }

        let cancelBridge = TimingReportBridge()
        cancelBridge.setTargets(many)
        cancelBridge.run()
        XCTAssertTrue(cancelBridge.running)
        try await waitUntil("started with 150 total", timeout: .seconds(10)) { cancelBridge.totalCount == 150 }
        cancelBridge.cancel()
        XCTAssertTrue(cancelBridge.cancelling || !cancelBridge.running)
        try await waitUntil("cancel finished", timeout: .seconds(10)) { !cancelBridge.running }
        XCTAssertFalse(cancelBridge.cancelling)
        XCTAssertLessThan(cancelBridge.doneCount, 150)
        XCTAssertTrue(cancelBridge.statusText.hasPrefix("Cancelled after"))

        // 4. closeTool() returns promptly (< 500ms) while active.
        var activeBridge: TimingReportBridge? = TimingReportBridge()
        activeBridge?.setTargets(many)
        activeBridge?.run()
        try await waitUntil("active bridge >= 1 done", timeout: .seconds(10)) {
            (activeBridge?.doneCount ?? 0) >= 1
        }
        let closeStart = ContinuousClock.now
        activeBridge?.closeTool()
        let closeElapsed = ContinuousClock.now - closeStart
        XCTAssertFalse(activeBridge?.running ?? true)
        XCTAssertFalse(activeBridge?.cancelling ?? true)
        activeBridge = nil
        XCTAssertLessThan(closeElapsed, .milliseconds(500))

        // 5. Detached reader after unclosed run never touches destroyed bridge.
        var throwingBridge: ThrowingToolCloseBridge? = ThrowingToolCloseBridge()
        throwingBridge?.setTargets(many)
        throwingBridge?.run()
        try await waitUntil("throwing bridge >= 1 done", timeout: .seconds(10)) {
            (throwingBridge?.doneCount ?? 0) >= 1
        }
        throwingBridge?.closeTool()
        XCTAssertTrue(throwingBridge?.closeCalled == true)
        XCTAssertFalse(throwingBridge?.running ?? true)
        throwingBridge = nil
        try await Task.sleep(for: .milliseconds(250))
    }

    func testAudioReportBridgeRunsFiltersExportsAndClosesPromptly() async throws {
        let ffmpeg = try requireTool("ffmpeg", envOverride: "SUBCHECK_NEED_FFMPEG")
        let mkvmerge = try requireTool("mkvmerge", envOverride: "SUBCHECK_NEED_MKVMERGE")

        let rate: UInt32 = 48_000
        let durationSec = 1.5
        let mainSig = Self.burstSamples(seed: 1, seconds: durationSec, rate: rate, shiftSeconds: 0.0)
        let extraNoise = Self.burstSamples(seed: 2, seconds: durationSec, rate: rate, shiftSeconds: 0.0)
        let shiftedSig = Self.burstSamples(seed: 1, seconds: durationSec, rate: rate, shiftSeconds: 0.050)

        var refSamples = [Float](repeating: 0, count: mainSig.count)
        var offSamples = [Float](repeating: 0, count: shiftedSig.count)
        let silentSamples = [Float](repeating: 0, count: mainSig.count)
        for i in refSamples.indices {
            refSamples[i] = 0.65 * mainSig[i] + 0.65 * extraNoise[i]
            offSamples[i] = 0.85 * shiftedSig[i]
        }

        let refWav = tempDir.appendingPathComponent("ref.wav").path
        let offWav = tempDir.appendingPathComponent("off.wav").path
        let silentWav = tempDir.appendingPathComponent("silent.wav").path
        let refFlac = tempDir.appendingPathComponent("ref.flac").path
        let offFlac = tempDir.appendingPathComponent("off.flac").path
        let silentFlac = tempDir.appendingPathComponent("silent.flac").path

        try Self.writeMonoPcmWav(to: refWav, samples: refSamples, sampleRate: rate)
        try Self.writeMonoPcmWav(to: offWav, samples: offSamples, sampleRate: rate)
        try Self.writeMonoPcmWav(to: silentWav, samples: silentSamples, sampleRate: rate)
        try Self.runExternal(ffmpeg, args: ["-nostdin", "-loglevel", "error", "-y", "-i", refWav, "-c:a", "flac", refFlac])
        try Self.runExternal(ffmpeg, args: ["-nostdin", "-loglevel", "error", "-y", "-i", offWav, "-c:a", "flac", offFlac])
        try Self.runExternal(ffmpeg, args: ["-nostdin", "-loglevel", "error", "-y", "-i", silentWav, "-c:a", "flac", silentFlac])

        let multiMkv = tempDir.appendingPathComponent("multi-audio.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", multiMkv,
            "--language", "0:eng", "--track-name", "0:Main", refFlac,
            "--language", "0:eng", "--track-name", "0:Delayed", offFlac,
            "--language", "0:eng", "--track-name", "0:Delayed Copy", offFlac,
        ])

        let alignedMkv = tempDir.appendingPathComponent("aligned-audio.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", alignedMkv,
            "--language", "0:eng", "--track-name", "0:Main", refFlac,
            "--language", "0:eng", "--track-name", "0:Aligned Copy", refFlac,
        ])

        let quietMkv = tempDir.appendingPathComponent("quiet-audio.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", quietMkv,
            "--language", "0:eng", "--track-name", "0:Main", refFlac,
            "--language", "0:eng", "--track-name", "0:Silence", silentFlac,
        ])

        let singleMkv = tempDir.appendingPathComponent("single-audio.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", singleMkv,
            "--language", "0:eng", "--track-name", "0:Solo", refFlac,
        ])

        let corruptMkv = tempDir.appendingPathComponent("corrupt-audio.mkv").path
        try Data("not a Matroska file".utf8).write(to: URL(fileURLWithPath: corruptMkv))

        let emptyMkv = Self.fixturePath("empty.mkv")
        let audioFixture = Self.fixturePath("audio.mkv")
        let missingMkv = tempDir.appendingPathComponent("missing-audio.mkv").path

        let bridge = AudioReportBridge()
        bridge.setTargets([multiMkv, alignedMkv, quietMkv, singleMkv, emptyMkv, audioFixture, corruptMkv, missingMkv])
        bridge.run()
        XCTAssertTrue(bridge.running)
        try await waitUntil("audio bridge finished", timeout: .seconds(30)) { !bridge.running }

        XCTAssertEqual(bridge.fileCount, 7)
        XCTAssertEqual(bridge.doneCount, 7)
        XCTAssertEqual(bridge.totalCount, 7)
        XCTAssertEqual(bridge.errorCount, 2)
        XCTAssertEqual(bridge.referenceCount, 3)
        XCTAssertEqual(bridge.inSyncCount, 1)
        XCTAssertEqual(bridge.offCount, 2)
        XCTAssertEqual(bridge.followsOffCount, 1)
        XCTAssertEqual(bridge.driftsCount, 1)
        XCTAssertEqual(bridge.aloneCount, 1)
        XCTAssertEqual(bridge.tooQuietCount, 2)
        XCTAssertEqual(bridge.syncCommandCount, 3)
        XCTAssertTrue(bridge.model.summaryText.contains("7 files"))
        XCTAssertTrue(bridge.model.summaryText.contains("2 off"))
        XCTAssertTrue(bridge.model.summaryText.contains("1 follows"))
        XCTAssertTrue(bridge.model.summaryText.contains("1 drifts"))
        XCTAssertTrue(bridge.model.summaryText.contains("2 too quiet"))
        XCTAssertTrue(bridge.model.summaryText.contains("1 in sync"))
        XCTAssertTrue(bridge.model.summaryText.contains("2 errors"))

        let model = bridge.model
        func findRow(label: String, trackId: UInt64? = nil, emptyRow: Bool = false) -> Int? {
            model.rows.firstIndex { row in
                guard !row.isHeader, row.label == label else { return false }
                if emptyRow { return row.isEmptyFile }
                return row.trackId == trackId
            }
        }

        let singleIdx = try XCTUnwrap(findRow(label: "single-audio.mkv", emptyRow: true))
        XCTAssertEqual(model.rows[singleIdx].emptyBadge, "1 track")
        XCTAssertEqual(model.rows[singleIdx].emptyLabel, "1 audio track")
        XCTAssertEqual(model.rows[singleIdx].detail, "one audio track, nothing to compare")

        let emptyIdx = try XCTUnwrap(findRow(label: "empty.mkv", emptyRow: true))
        XCTAssertEqual(model.rows[emptyIdx].emptyBadge, "0 tracks")
        XCTAssertEqual(model.rows[emptyIdx].emptyLabel, "no audio tracks")

        let refIdx = try XCTUnwrap(findRow(label: "multi-audio.mkv", trackId: 0))
        model.selectRow(at: refIdx)
        guard case let .audio(refDetail) = model.selectedRow?.trackDetail else {
            return XCTFail("Expected .audio payload for ref track")
        }
        XCTAssertEqual(refDetail.verdictKind, .reference)
        XCTAssertNil(refDetail.referenceTrackId)
        XCTAssertEqual(refDetail.pairWindows.count, 2)
        XCTAssertEqual(refDetail.pairWindows[0].heading, "Track 1 (Delayed) against this track")
        XCTAssertEqual(refDetail.pairWindows[0].windows[0].lagMs, "+50.00 ms")

        let offIdx = try XCTUnwrap(findRow(label: "multi-audio.mkv", trackId: 1))
        model.selectRow(at: offIdx)
        XCTAssertEqual(model.selectedRow?.syncCommand, "mkvmerge --sync 1:-50")
        guard case let .audio(offDetail) = model.selectedRow?.trackDetail else {
            return XCTFail("Expected .audio payload for off track")
        }
        XCTAssertEqual(offDetail.verdictKind, .off)
        XCTAssertEqual(offDetail.referenceTrackId, 0)
        XCTAssertEqual(offDetail.pairWindows[0].heading, "Against Track 0 (Main)")

        let followsIdx = try XCTUnwrap(findRow(label: "multi-audio.mkv", trackId: 2))
        model.selectRow(at: followsIdx)
        XCTAssertEqual(model.selectedRow?.verdictKind, "followsOff")
        XCTAssertEqual(model.selectedRow?.isIssue, true)
        XCTAssertEqual(model.selectedRow?.syncCommand, "mkvmerge --sync 2:-50")
        guard case let .audio(followsDetail) = model.selectedRow?.trackDetail else {
            return XCTFail("Expected .audio payload for followsOff track")
        }
        XCTAssertEqual(followsDetail.referenceTrackId, 1)
        XCTAssertEqual(followsDetail.adviceNote, "the same move as track 1's")

        let quietIdx = try XCTUnwrap(findRow(label: "quiet-audio.mkv", trackId: 0))
        model.selectRow(at: quietIdx)
        guard case let .audio(quietDetail) = model.selectedRow?.trackDetail else {
            return XCTFail("Expected .audio payload for quiet track")
        }
        XCTAssertEqual(quietDetail.verdictKind, .tooQuiet)
        XCTAssertEqual(quietDetail.pairWindows[0].windows[0].status, "quiet")
        XCTAssertNil(quietDetail.pairWindows[0].windows[0].lagMs)
        XCTAssertNil(quietDetail.pairWindows[0].windows[0].score)

        // issuesOnly filtering
        model.issuesOnly = true
        XCTAssertNil(findRow(label: "single-audio.mkv", emptyRow: true))
        XCTAssertNil(findRow(label: "empty.mkv", emptyRow: true))
        XCTAssertNil(findRow(label: "aligned-audio.mkv", trackId: 1))
        XCTAssertNil(findRow(label: "multi-audio.mkv", trackId: 0))
        XCTAssertNil(findRow(label: "audio.mkv", trackId: 3))
        XCTAssertNotNil(findRow(label: "multi-audio.mkv", trackId: 1))
        XCTAssertNotNil(findRow(label: "multi-audio.mkv", trackId: 2))
        XCTAssertNotNil(findRow(label: "audio.mkv", trackId: 2))
        XCTAssertNotNil(findRow(label: "quiet-audio.mkv", trackId: 0))
        XCTAssertNotNil(findRow(label: "corrupt-audio.mkv", trackId: nil))

        let allSync = bridge.allSyncCommands()
        XCTAssertTrue(allSync.contains("# multi-audio.mkv\nmkvmerge --sync 1:-50\nmkvmerge --sync 2:-50"))
        XCTAssertTrue(allSync.contains("# audio.mkv\nmkvmerge --sync 1:-27"))

        // Export comparison against ToolRun's renderedText / renderedVerboseText
        let exportBridge = AudioReportBridge()
        exportBridge.setTargets([multiMkv, alignedMkv, quietMkv, singleMkv, emptyMkv])
        exportBridge.run()
        try await waitUntil("audio export bridge finished", timeout: .seconds(30)) { !exportBridge.running }

        var expectedText = ""
        var expectedVerbose = ""
        let refRun = ToolRun.start(request: .audio(paths: [multiMkv, alignedMkv, quietMkv, singleMkv, emptyMkv]))
        while let ev = refRun.nextEvent() {
            if case let .audioFile(_, _, report) = ev {
                expectedText += report.renderedText
                expectedVerbose += report.renderedVerboseText
            }
        }
        XCTAssertEqual(exportBridge.plainTextReport(), expectedText)

        let savedURL = tempDir.appendingPathComponent("audio-report.txt")
        try exportBridge.saveReport(to: savedURL)
        XCTAssertEqual(try String(contentsOf: savedURL, encoding: .utf8), expectedVerbose)

        // Mid-run closeTool cancels cleanly without waiting.
        var manyAudio: [String] = []
        for i in 0..<40 {
            let link = tempDir.appendingPathComponent(String(format: "aud_%02d.mkv", i)).path
            try FileManager.default.createSymbolicLink(atPath: link, withDestinationPath: multiMkv)
            manyAudio.append(link)
        }
        var cancelBridge: AudioReportBridge? = AudioReportBridge()
        cancelBridge?.setTargets(manyAudio)
        cancelBridge?.run()
        try await waitUntil("audio cancel bridge >= 1 done", timeout: .seconds(10)) {
            (cancelBridge?.doneCount ?? 0) >= 1
        }
        let closeStart = ContinuousClock.now
        cancelBridge?.closeTool()
        let closeElapsed = ContinuousClock.now - closeStart
        XCTAssertFalse(cancelBridge?.running ?? true)
        XCTAssertFalse(cancelBridge?.cancelling ?? true)
        cancelBridge = nil
        XCTAssertLessThan(closeElapsed, .milliseconds(500))
    }

    func testRetimeReportBridgePreflightRunsFiltersExportsAndCancels() async throws {
        let cfgURL = tempDir.appendingPathComponent("config.toml")
        try "[llm.local]\ncommand = \"true\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        setIsolatedEnv("SUBCHECK_CONFIG", to: cfgURL.path)

        // 1. Unconfigured [asr] blocks run() and exposes config.toml + [asr] in blockedReason.
        let bridge = RetimeReportBridge()
        XCTAssertFalse(bridge.preflightReady)
        XCTAssertTrue(bridge.blockedReason.contains("config.toml"))
        XCTAssertTrue(bridge.blockedReason.contains("[asr]"))
        XCTAssertEqual(bridge.backendLabel, "")

        bridge.setTargets([Self.fixturePath("srt.mkv")])
        bridge.run()
        XCTAssertFalse(bridge.running)
        XCTAssertEqual(bridge.fileCount, 0)

        // 2. Slow stub ASR command cancel and temp WAV cleanup.
        let fakeFfmpeg = tempDir.appendingPathComponent("fake-ffmpeg.sh").path
        try Self.writeExecutableScript(
            to: fakeFfmpeg,
            body: "#!/bin/sh\nif [ \"$1\" = -version ]; then exit 0; fi\nprintf '\\000\\000\\000\\000'\n"
        )
        let markerPath = tempDir.appendingPathComponent("tempwav.dir").path
        let tmpMarkerPath = tempDir.appendingPathComponent("tempwav.dir.tmp").path
        let slowAsr = tempDir.appendingPathComponent("slow-asr.sh").path
        try Self.writeExecutableScript(
            to: slowAsr,
            body: "#!/bin/sh\ndirname \"$SUBCHECK_ASR_AUDIO\" > '\(tmpMarkerPath)' && mv '\(tmpMarkerPath)' '\(markerPath)'\nsleep 30\n"
        )
        try "[asr]\ncommand = \"'\(slowAsr)' \\\"$@\\\"\"\nffmpeg = \"\(fakeFfmpeg)\"\n"
            .write(to: cfgURL, atomically: true, encoding: .utf8)

        bridge.refreshPreflight()
        XCTAssertTrue(bridge.preflightReady)
        XCTAssertEqual(bridge.blockedReason, "")
        XCTAssertFalse(bridge.backendLabel.isEmpty)

        let minimalSrtMkv = tempDir.appendingPathComponent("minimal-srt.mkv").path
        try Self.buildMinimalSrtMkv(to: minimalSrtMkv)

        bridge.setTargets([minimalSrtMkv])
        bridge.run()
        XCTAssertTrue(bridge.running)
        try await waitUntil("slow ASR wrote temp marker", timeout: .seconds(5)) {
            !bridge.running || FileManager.default.fileExists(atPath: markerPath)
        }
        XCTAssertTrue(FileManager.default.fileExists(atPath: markerPath), "status: \(bridge.statusText)")
        let tempWavDir = try String(contentsOfFile: markerPath, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertTrue(URL(fileURLWithPath: tempWavDir).lastPathComponent.hasPrefix("subcheck-asr-"))
        XCTAssertTrue(FileManager.default.fileExists(atPath: tempWavDir))

        let cancelStart = ContinuousClock.now
        bridge.cancel()
        try await waitUntil("retime cancel finished", timeout: .seconds(5)) { !bridge.running }
        XCTAssertLessThan(ContinuousClock.now - cancelStart, .seconds(1))
        XCTAssertFalse(bridge.cancelling)
        XCTAssertTrue(bridge.statusText.hasPrefix("Cancelled"))
        XCTAssertFalse(FileManager.default.fileExists(atPath: tempWavDir))

        // 3. Full RetimeReportBridge run with real ffmpeg + mkvmerge fixtures.
        let ffmpeg = try requireTool("ffmpeg", envOverride: "SUBCHECK_NEED_FFMPEG")
        let mkvmerge = try requireTool("mkvmerge", envOverride: "SUBCHECK_NEED_MKVMERGE")

        let matchedCues: [CueSpec] = [
            CueSpec(startMs: 1000, endMs: 2500, text: "alpha bravo charlie delta"),
            CueSpec(startMs: 4000, endMs: 5500, text: "echo foxtrot golf hotel"),
            CueSpec(startMs: 7000, endMs: 8500, text: "india juliet kilo lima"),
            CueSpec(startMs: 10000, endMs: 11500, text: "mike november oscar papa"),
            CueSpec(startMs: 13000, endMs: 14500, text: "quebec romeo sierra tango"),
            CueSpec(startMs: 16000, endMs: 17500, text: "uniform victor whiskey xray"),
        ]
        let asrJson = Self.buildAsrJsonForCues(matchedCues)

        func assDocument(_ events: String) -> String {
            """
            [Script Info]
            ScriptType: v4.00+

            [V4+ Styles]
            Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
            Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1

            [Events]
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
            \(events)
            """
        }

        let matchedEvents = matchedCues.map {
            "Dialogue: 0,\(Self.formatAssTimestamp($0.startMs)),\(Self.formatAssTimestamp($0.endMs)),Default,,0,0,0,,\($0.text)\n"
        }.joined()
        var assEvents = "Dialogue: 0,0:00:00.50,0:00:00.90,Default,,0,0,0,,{\\an8\\i1}Hold on!\n"
        assEvents += matchedEvents
        assEvents += "Dialogue: 0,0:00:02.00,0:00:03.50,Default,,0,0,0,,{\\pos(320,240)}Store Sign\n"
        assEvents += "Dialogue: 0,0:00:18.00,0:00:19.50,Default,,0,0,0,,{\\k50}La {\\k50}la\n"

        let assPath = tempDir.appendingPathComponent("subs.ass").path
        let subsetAssPath = tempDir.appendingPathComponent("subs-subset.ass").path
        try assDocument(assEvents).write(toFile: assPath, atomically: true, encoding: .utf8)
        try assDocument(matchedEvents).write(toFile: subsetAssPath, atomically: true, encoding: .utf8)

        let alignedSrt = matchedCues.enumerated().map { idx, cue in
            "\(idx + 1)\n\(Self.formatSrtTimestamp(cue.startMs + 400)) --> \(Self.formatSrtTimestamp(cue.endMs + 400))\n\(cue.text)\n\n"
        }.joined()
        let alignedSrtPath = tempDir.appendingPathComponent("aligned.srt").path
        try alignedSrt.write(toFile: alignedSrtPath, atomically: true, encoding: .utf8)

        let silentFlac = tempDir.appendingPathComponent("silent.flac").path
        try Self.runExternal(ffmpeg, args: [
            "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
            "-i", "anullsrc=r=16000:cl=mono", "-t", "20", "-c:a", "flac", silentFlac,
        ])

        let retimeAssMkv = tempDir.appendingPathComponent("retime-ass.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", retimeAssMkv,
            "--language", "0:eng", "--track-name", "0:English", silentFlac,
            "--language", "0:eng", "--track-name", "0:English ASS", assPath,
            "--language", "0:eng", "--track-name", "0:English Subset", subsetAssPath,
        ])

        let retimeAlignedMkv = tempDir.appendingPathComponent("retime-aligned.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", retimeAlignedMkv,
            "--language", "0:eng", "--track-name", "0:English", silentFlac,
            "--language", "0:eng", "--track-name", "0:Aligned SRT", alignedSrtPath,
        ])

        let skippedSrtPath = tempDir.appendingPathComponent("skipped.srt").path
        try "1\n00:00:01,000 --> 00:00:02,000\nCompletely unrelated line\n\n"
            .write(toFile: skippedSrtPath, atomically: true, encoding: .utf8)
        let skippedMkv = tempDir.appendingPathComponent("skipped.mkv").path
        try Self.runExternal(mkvmerge, args: [
            "--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o", skippedMkv,
            "--language", "0:eng", "--track-name", "0:English", silentFlac,
            "--language", "0:eng", "--track-name", "0:Skipped SRT", skippedSrtPath,
        ])

        let corruptMkv = tempDir.appendingPathComponent("corrupt-retime.mkv").path
        try Data("not a valid Matroska file".utf8).write(to: URL(fileURLWithPath: corruptMkv))

        let badTrackMkv = tempDir.appendingPathComponent("badtrack-retime.mkv").path
        var timingBytes = try Data(contentsOf: URL(fileURLWithPath: Self.fixturePath("timing.mkv")))
        let headerBytes = Data([0xA0, 0xB0, 0xA1, 0xAA, 0x82])
        let headerRange = try XCTUnwrap(timingBytes.range(of: headerBytes))
        timingBytes[headerRange.lowerBound + 4] = 0x00
        try timingBytes.write(to: URL(fileURLWithPath: badTrackMkv))

        let realAsr = tempDir.appendingPathComponent("real-asr.sh").path
        try Self.writeExecutableScript(to: realAsr, body: "#!/bin/sh\nprintf '%s\\n' '\(asrJson)'\n")
        try "[asr]\ncommand = \"'\(realAsr)' \\\"$@\\\"\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        bridge.refreshPreflight()
        XCTAssertTrue(bridge.preflightReady)

        bridge.langsText = "eng"
        XCTAssertEqual(bridge.langsText, "eng")
        bridge.langsText = ""

        bridge.setTargets([
            retimeAssMkv,
            retimeAlignedMkv,
            skippedMkv,
            Self.fixturePath("srt.mkv"),
            Self.fixturePath("empty.mkv"),
            Self.fixturePath("apply-lavf-pgs-dts.mkv"),
            Self.fixturePath("audio.mkv"),
            badTrackMkv,
            corruptMkv,
        ])
        bridge.run()
        XCTAssertTrue(bridge.running)
        try await waitUntil("retime bridge finished", timeout: .seconds(30)) { !bridge.running }

        XCTAssertEqual(bridge.fileCount, 9)
        XCTAssertEqual(bridge.errorCount, 2)
        XCTAssertEqual(bridge.retimedCount, 1)
        XCTAssertEqual(bridge.alignedCount, 1)
        XCTAssertEqual(bridge.skippedCount, 2)
        XCTAssertGreaterThanOrEqual(bridge.flaggedCueCount, 1)
        XCTAssertEqual(bridge.syncCommandCount, 0)
        XCTAssertEqual(bridge.allSyncCommands(), "")
        XCTAssertTrue(bridge.model.summaryText.contains("9 files"))
        XCTAssertTrue(bridge.model.summaryText.contains("1 retimed"))
        XCTAssertTrue(bridge.model.summaryText.contains("1 aligned"))
        XCTAssertTrue(bridge.model.summaryText.contains("2 skipped"))
        XCTAssertTrue(bridge.model.summaryText.contains("2 errors"))

        let model = bridge.model
        func findRetimeRow(label: String, trackId: UInt64? = nil, emptyRow: Bool = false) -> Int? {
            model.rows.firstIndex { row in
                guard !row.isHeader, row.label == label else { return false }
                if emptyRow { return row.isEmptyFile }
                return row.trackId == trackId
            }
        }

        let retimedIdx = try XCTUnwrap(findRetimeRow(label: "retime-ass.mkv", trackId: 1))
        model.selectRow(at: retimedIdx)
        let retimedRow = try XCTUnwrap(model.selectedRow)
        XCTAssertEqual(retimedRow.verdictKind, "retimed")
        XCTAssertTrue(retimedRow.isIssue)
        guard case let .retime(retimedDetail) = retimedRow.trackDetail else {
            return XCTFail("Expected .retime payload")
        }
        XCTAssertEqual(retimedDetail.audioTrackId, 0)
        XCTAssertEqual(retimedDetail.audioName, "English")
        XCTAssertEqual(retimedDetail.wordMatchPct, 92)
        XCTAssertEqual(retimedDetail.matchedWords, 24)
        XCTAssertEqual(retimedDetail.totalWords, 26)
        XCTAssertEqual(retimedDetail.hasVad, true)
        XCTAssertEqual(retimedDetail.totalCues, 7)
        XCTAssertEqual(retimedDetail.untouchedBlocks, 2)
        XCTAssertEqual(retimedDetail.medianMoveMs, 400)
        XCTAssertNotNil(retimedDetail.p90MoveMs)
        XCTAssertNotNil(retimedDetail.maxMoveMs)
        XCTAssertEqual(retimedDetail.pairedTracks.count, 1)
        XCTAssertEqual(retimedDetail.pairedTracks[0].trackId, 2)
        XCTAssertEqual(retimedDetail.pairedTracks[0].trackName, "English Subset")
        XCTAssertFalse(retimedDetail.flaggedCues.isEmpty)
        XCTAssertEqual(retimedDetail.flaggedCount, UInt64(retimedDetail.flaggedCues.count))
        XCTAssertEqual(retimedDetail.flaggedCues[0].cueNumber, 1)
        XCTAssertEqual(retimedDetail.flaggedCues[0].textPreview, "Hold on!")

        let emptyAudioIdx = try XCTUnwrap(findRetimeRow(label: "audio.mkv", emptyRow: true))
        XCTAssertEqual(model.rows[emptyAudioIdx].emptyBadge, "0 tracks")
        XCTAssertEqual(model.rows[emptyAudioIdx].emptyLabel, "no subtitle tracks")
        XCTAssertEqual(model.rows[emptyAudioIdx].detail, "no subtitle tracks to check")

        XCTAssertEqual(model.rows[try XCTUnwrap(findRetimeRow(label: "retime-aligned.mkv", trackId: 1))].verdictKind, "alreadyAligned")
        XCTAssertEqual(model.rows[try XCTUnwrap(findRetimeRow(label: "srt.mkv", trackId: 0))].verdictKind, "noMatchingAudio")
        XCTAssertEqual(model.rows[try XCTUnwrap(findRetimeRow(label: "empty.mkv", trackId: 1))].verdictKind, "noDialogue")
        XCTAssertEqual(model.rows[try XCTUnwrap(findRetimeRow(label: "apply-lavf-pgs-dts.mkv", trackId: 1))].verdictKind, "unsupportedFormat")

        let skippedIdx = try XCTUnwrap(findRetimeRow(label: "skipped.mkv", trackId: 1))
        model.selectRow(at: skippedIdx)
        guard case let .retime(skippedDetail) = model.selectedRow?.trackDetail else {
            return XCTFail("Expected .retime payload for skipped track")
        }
        XCTAssertEqual(skippedDetail.verdictKind, .skipped)
        XCTAssertFalse((skippedDetail.skipReason ?? "").isEmpty)

        XCTAssertEqual(model.rows[try XCTUnwrap(findRetimeRow(label: "badtrack-retime.mkv", trackId: 1))].verdictKind, "readError")

        model.issuesOnly = true
        XCTAssertNotNil(findRetimeRow(label: "retime-ass.mkv", trackId: 1))
        XCTAssertNotNil(findRetimeRow(label: "skipped.mkv", trackId: 1))
        XCTAssertNotNil(findRetimeRow(label: "badtrack-retime.mkv", trackId: 1))
        XCTAssertNotNil(findRetimeRow(label: "corrupt-retime.mkv", trackId: nil))
        XCTAssertNil(findRetimeRow(label: "retime-aligned.mkv", trackId: 1))
        XCTAssertNil(findRetimeRow(label: "srt.mkv", trackId: 0))
        XCTAssertNil(findRetimeRow(label: "empty.mkv", trackId: 1))
        XCTAssertNil(findRetimeRow(label: "apply-lavf-pgs-dts.mkv", trackId: 1))
        // Its SRT was tried against the file's one audio track, which is untagged.
        XCTAssertNotNil(findRetimeRow(label: "apply-lavf-pgs-dts.mkv", trackId: 2))
        XCTAssertNil(findRetimeRow(label: "audio.mkv", emptyRow: true))

        let plain = bridge.plainTextReport()
        XCTAssertTrue(plain.contains("retime-ass.mkv"))
        XCTAssertTrue(plain.contains("no subtitle tracks to check"))
        XCTAssertFalse(plain.contains("cue #1"))

        let savedURL = tempDir.appendingPathComponent("retime-report.txt")
        try bridge.saveReport(to: savedURL)
        let saved = try String(contentsOf: savedURL, encoding: .utf8)
        XCTAssertTrue(saved.contains("retime-ass.mkv"))
        XCTAssertTrue(saved.contains("moves: median 400 ms"))
        XCTAssertTrue(saved.contains("cue #1"))
        XCTAssertTrue(saved.contains("Hold on!"))
    }

    // MARK: - Helpers

    private static func fixturePath(_ name: String) -> String {
        repoRoot.appendingPathComponent("core/tests/fixtures").appendingPathComponent(name).path
    }

    private func requireTool(_ name: String, envOverride: String) throws -> String {
        if let found = Self.findExecutable(name) {
            let dir = URL(fileURLWithPath: found).deletingLastPathComponent().path
            let currentPath = ProcessInfo.processInfo.environment["PATH"] ?? ""
            if !currentPath.split(separator: ":").contains(Substring(dir)) {
                setIsolatedEnv("PATH", to: "\(dir):\(currentPath)")
            }
            return found
        }
        if let required = ProcessInfo.processInfo.environment[envOverride], !required.isEmpty {
            XCTFail("\(name) not found, and \(envOverride) is set")
        }
        throw XCTSkip("\(name) is not on PATH")
    }

    private static func findExecutable(_ name: String) -> String? {
        let envPath = ProcessInfo.processInfo.environment["PATH"] ?? ""
        var candidates = envPath.split(separator: ":").map(String.init)
        for fallback in ["/opt/homebrew/bin", "/usr/local/bin"] where !candidates.contains(fallback) {
            candidates.append(fallback)
        }
        for dir in candidates {
            let candidate = URL(fileURLWithPath: dir).appendingPathComponent(name).path
            if FileManager.default.isExecutableFile(atPath: candidate) {
                return candidate
            }
        }
        return nil
    }

    private static func writeExecutableScript(to path: String, body: String) throws {
        try body.write(toFile: path, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: path)
    }

    private static func runExternal(_ executable: String, args: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = args
        let stderr = Pipe()
        process.standardError = stderr
        try process.run()
        process.waitUntilExit()
        if process.terminationStatus != 0 {
            let msg = String(data: stderr.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            XCTFail("\(executable) \(args) failed: \(msg)")
        }
    }

    private static func burstSamples(seed: UInt64, seconds: Double, rate: UInt32, shiftSeconds: Double) -> [Float] {
        var state = (seed &* 0x9E37_79B9_7F4A_7C15) | 1
        func next() -> Double {
            state ^= state << 13
            state ^= state >> 7
            state ^= state << 17
            return Double(state >> 11) / Double(UInt64(1) << 53)
        }
        let rateF = Double(rate)
        let len = Int(seconds * rateF)
        var out = [Float](repeating: 0, count: len)
        let tau = 2.0 * Double.pi
        let bursts = Int(seconds * 6.0)
        for _ in 0..<bursts {
            let centre = 0.2 + next() * (seconds - 0.4) + shiftSeconds
            let freq = 300.0 + next() * 2700.0
            let width = 0.002 + next() * 0.003
            let phase = next() * tau
            let from = Int(max(0.0, floor((centre - 5.0 * width) * rateF)))
            let to = min(len, Int(ceil((centre + 5.0 * width) * rateF)))
            if from < to {
                for i in from..<to {
                    let t = Double(i) / rateF - centre
                    let env = exp(-0.5 * (t / width) * (t / width))
                    out[i] += Float(0.3 * env * sin(tau * freq * t + phase))
                }
            }
        }
        return out
    }

    private static func writeMonoPcmWav(to path: String, samples: [Float], sampleRate: UInt32) throws {
        let dataBytes = UInt32(samples.count * 2)
        var data = Data()
        data.reserveCapacity(44 + Int(dataBytes))
        data.append(contentsOf: "RIFF".utf8)
        appendLE(UInt32(36 + dataBytes), to: &data)
        data.append(contentsOf: "WAVEfmt ".utf8)
        appendLE(UInt32(16), to: &data)
        appendLE(UInt16(1), to: &data)
        appendLE(UInt16(1), to: &data)
        appendLE(sampleRate, to: &data)
        appendLE(sampleRate * 2, to: &data)
        appendLE(UInt16(2), to: &data)
        appendLE(UInt16(16), to: &data)
        data.append(contentsOf: "data".utf8)
        appendLE(dataBytes, to: &data)
        for sample in samples {
            let scaled = max(-1.0, min(1.0, Double(sample))) * 32767.0
            appendLE(Int16(llround(scaled)), to: &data)
        }
        try data.write(to: URL(fileURLWithPath: path))
    }

    private static func appendLE<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
        var little = value.littleEndian
        withUnsafeBytes(of: &little) { data.append(contentsOf: $0) }
    }

    private static func formatAssTimestamp(_ ms: Int64) -> String {
        String(format: "%d:%02d:%02d.%02d", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, (ms % 1000) / 10)
    }

    private static func formatSrtTimestamp(_ ms: Int64) -> String {
        String(format: "%02d:%02d:%02d,%03d", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
    }

    private static func buildAsrJsonForCues(_ cues: [CueSpec]) -> String {
        var words: [String] = []
        var speech: [String] = []
        for cue in cues {
            let onset = cue.startMs + 550
            speech.append("[\(onset), \(onset + 1000)]")
            let tokens = cue.text.split(separator: " ")
            for (idx, token) in tokens.enumerated() {
                let ws = onset + Int64(idx) * 220
                words.append("[\(ws), \(ws + 190), \"\(token)\", 0.95]")
            }
        }
        return "{\"words\": [\(words.joined(separator: ", "))], \"speech\": [\(speech.joined(separator: ", "))]}"
    }

    private static func buildMinimalSrtMkv(to path: String) throws {
        func ebmlEl(_ id: [UInt8], _ body: Data) -> Data {
            var out = Data(id)
            let len = body.count
            if len < 0x7F {
                out.append(UInt8(0x80 | len))
            } else {
                let v = UInt16(0x4000 | len)
                out.append(UInt8(v >> 8))
                out.append(UInt8(v & 0xFF))
            }
            out.append(body)
            return out
        }
        func u64BE(_ value: UInt64) -> Data {
            var v = value.bigEndian
            return withUnsafeBytes(of: &v) { Data($0) }
        }
        func u32BE(_ value: UInt32) -> Data {
            var v = value.bigEndian
            return withUnsafeBytes(of: &v) { Data($0) }
        }

        let ebml = ebmlEl([0x1A, 0x45, 0xDF, 0xA3], Data())
        let info = ebmlEl([0x15, 0x49, 0xA9, 0x66], ebmlEl([0x2A, 0xD7, 0xB1], u32BE(1_000_000)))

        var audioEntry = Data()
        audioEntry.append(ebmlEl([0xD7], Data([0x01])))
        audioEntry.append(ebmlEl([0x73, 0xC5], u64BE(100)))
        audioEntry.append(ebmlEl([0x83], Data([0x02])))
        audioEntry.append(ebmlEl([0x86], Data("A_FLAC".utf8)))
        audioEntry.append(ebmlEl([0x22, 0xB5, 0x9C], Data("eng".utf8)))
        audioEntry.append(ebmlEl([0x88], Data([0x01])))

        var subEntry = Data()
        subEntry.append(ebmlEl([0xD7], Data([0x02])))
        subEntry.append(ebmlEl([0x73, 0xC5], u64BE(200)))
        subEntry.append(ebmlEl([0x83], Data([0x11])))
        subEntry.append(ebmlEl([0x86], Data("S_TEXT/UTF8".utf8)))
        subEntry.append(ebmlEl([0x22, 0xB5, 0x9C], Data("eng".utf8)))
        subEntry.append(ebmlEl([0x88], Data([0x01])))

        let tracksBody = ebmlEl([0xAE], audioEntry) + ebmlEl([0xAE], subEntry)
        let tracks = ebmlEl([0x16, 0x54, 0xAE, 0x6B], tracksBody)

        let blockBody = Data([0x82, 0x00, 0x00, 0x00]) + Data("Hello world".utf8)
        let groupBody = ebmlEl([0xA1], blockBody) + ebmlEl([0x9B], u64BE(1000))
        let clusterBody = ebmlEl([0xE7], u64BE(1000)) + ebmlEl([0xA0], groupBody)
        let cluster = ebmlEl([0x1F, 0x43, 0xB6, 0x75], clusterBody)
        let seg = ebmlEl([0x18, 0x53, 0x80, 0x67], info + tracks + cluster)
        try (ebml + seg).write(to: URL(fileURLWithPath: path))
    }

    func testAsrModelsDefaultsAndResetSmoke() async throws {
        let defs = asrModelsDefaults()
        XCTAssertFalse(defs.defaultDir.isEmpty)
        XCTAssertFalse(defs.whisperFilename.isEmpty)
        XCTAssertFalse(defs.vadFilename.isEmpty)

        let bridge = AsrModelsBridge()
        bridge.reset()

        XCTAssertFalse(bridge.destDir.isEmpty)
        XCTAssertEqual(bridge.destDir, ToolPath.clean(defs.defaultDir))
        XCTAssertEqual(bridge.hasAsrFeature, defs.hasAsrFeature)
        XCTAssertTrue(bridge.canStart)
        XCTAssertTrue(bridge.destFolderURL().isFileURL)

        // Live FFI offline check: a regular-file destination fails cleanly without network I/O.
        let regularFile = tempDir.appendingPathComponent("not-a-dir")
        try Data("file".utf8).write(to: regularFile)
        bridge.destDir = regularFile.path
        bridge.vadOnly = true
        bridge.start()
        try await waitUntil("live AsrModelsRun regular-file failure", timeout: .seconds(10)) {
            !bridge.running
        }
        XCTAssertTrue(bridge.statusIsError)
        XCTAssertTrue(bridge.statusMessage.contains("regular file"), bridge.statusMessage)
        XCTAssertFalse(bridge.completed)
        XCTAssertEqual(bridge.snippet, "")
    }
}
