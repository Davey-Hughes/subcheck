import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
final class ToolReportWindowsTests: IsolatedBridgeTestCase {
    private var geometryStore: WindowGeometryStore!
    private var openedShells: [ReportWindowShell] = []
    private var extraWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
        let defaults = UserDefaults(suiteName: defaultsSuiteName)!
        geometryStore = WindowGeometryStore(defaults: defaults)
    }

    override func tearDown() async throws {
        for shell in openedShells {
            shell.closeTool()
            shell.window?.close()
        }
        openedShells.removeAll()
        for window in extraWindows {
            window.orderOut(nil)
            window.close()
        }
        extraWindows.removeAll()
        geometryStore = nil
        try await super.tearDown()
    }

    func testReportWindowShellGeometrySeedingSplitWidthNavigationAndLifecycle() async throws {
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)

        let audioBridge = AudioReportBridge()
        let audioShell = AudioReportWindow.makeShell(
            bridge: audioBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(audioShell)

        let window = try XCTUnwrap(timingShell.window)
        XCTAssertEqual(window.title, "Check Timing")
        XCTAssertEqual(window.contentMinSize, CGSize(width: 760, height: 460))
        XCTAssertFalse(timingShell.isVisible)

        let mainWin = NSWindow(
            contentRect: NSRect(x: 100, y: 120, width: 1100, height: 740),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWin.isReleasedWhenClosed = false
        extraWindows.append(mainWin)

        let timingMkv = Self.fixturePath("timing.mkv")
        let audioMkv = Self.fixturePath("audio.mkv")
        timingShell.openTool(reviewPaths: [timingMkv, audioMkv], relativeTo: mainWin)

        XCTAssertTrue(timingShell.isVisible)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(window.frame.size.width, WindowGeometryStore.defaultReportSize.width, accuracy: 2.0)
        XCTAssertEqual(window.frame.size.height, WindowGeometryStore.defaultReportSize.height, accuracy: 2.0)
        let contentSize = window.contentRect(forFrameRect: window.frame).size
        XCTAssertGreaterThanOrEqual(contentSize.width, 760)
        XCTAssertGreaterThanOrEqual(contentSize.height, 460)

        // Default shared reportListWidth (340 pt) applies to the embedded NSSplitView.
        try await waitUntil("split view lays out at 340 pt") {
            guard let split = Self.findSplitView(in: window.contentView),
                  split.subviews.count == 2
            else {
                return false
            }
            return abs(split.subviews[0].frame.width - WindowGeometryStore.defaultReportListWidth) <= 2.0
        }

        // Updating split position simulates a user divider drag and shares reportListWidth across tools.
        let timingSplit = try XCTUnwrap(Self.findSplitView(in: window.contentView))
        timingSplit.setPosition(410, ofDividerAt: 0)
        timingSplit.layoutSubtreeIfNeeded()
        XCTAssertEqual(geometryStore.reportListWidth, 410, accuracy: 2.0)
        XCTAssertNil(geometryStore.savedFrame(for: .report("audio")))

        audioShell.openTool(reviewPaths: [], relativeTo: mainWin)
        try await waitUntil("audio shell adopts shared reportListWidth") {
            guard let split = Self.findSplitView(in: audioShell.window?.contentView),
                  split.subviews.count == 2
            else {
                return false
            }
            return abs(split.subviews[0].frame.width - 410) <= 2.0
        }
        audioShell.performCloseWindow()
        XCTAssertFalse(audioShell.isVisible)

        // Move/resize timing window and verify per-tool saved geometry stays distinct from audio.
        let customFrame = NSRect(x: 160, y: 180, width: 1020, height: 660)
        window.setFrame(customFrame, display: true)
        timingShell.saveFrameIfVisible()
        let savedTiming = try XCTUnwrap(geometryStore.savedFrame(for: .report("timing")))
        let savedAudio = try XCTUnwrap(geometryStore.savedFrame(for: .report("audio")))
        XCTAssertEqual(savedTiming.size.width, 1020, accuracy: 2.0)
        XCTAssertEqual(savedTiming.size.height, 660, accuracy: 2.0)
        XCTAssertEqual(savedAudio.size.width, WindowGeometryStore.defaultReportSize.width, accuracy: 2.0)
        XCTAssertEqual(savedAudio.size.height, WindowGeometryStore.defaultReportSize.height, accuracy: 2.0)

        // Run timing check against fixtures and verify J/K/Up/Down navigation and suppression.
        timingBridge.run()
        try await waitUntil("timing shell finished run", timeout: .seconds(10)) { !timingBridge.running }
        let selectableIndices = timingBridge.model.rows.indices.filter { timingBridge.model.rows[$0].isSelectable }
        XCTAssertGreaterThanOrEqual(selectableIndices.count, 3)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])

        // KeyRouter ignores single-letter review shortcuts when tool window is key (isMainOrPopOutKey = false).
        let keyA = try Self.makeKeyEvent("a", keyCode: 0)
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: false
            )
        )

        let downEvent = try Self.makeKeyEvent(
            Self.scalarString(NSDownArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 125
        )
        let upEvent = try Self.makeKeyEvent(
            Self.scalarString(NSUpArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 126
        )
        let jEvent = try Self.makeKeyEvent("j", keyCode: 38)
        let kEvent = try Self.makeKeyEvent("k", keyCode: 40)

        window.makeFirstResponder(nil)
        window.sendEvent(jEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[1])
        window.sendEvent(downEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[2])
        window.sendEvent(kEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[1])
        window.sendEvent(upEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])

        // Focusing a text field suppresses J/K/Up/Down navigation.
        if let langsField = Self.findFirstTextField(in: window.contentView) {
            try await waitUntil("languages field re-enabled after run") {
                langsField.isEnabled
            }
            window.makeKeyAndOrderFront(nil)
            XCTAssertTrue(window.makeFirstResponder(langsField))
            XCTAssertTrue((window.firstResponder is NSText) || (window.firstResponder is NSTextField))
            window.sendEvent(jEvent)
            XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
            window.sendEvent(downEvent)
            XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
            window.makeFirstResponder(nil)
        } else {
            XCTFail("Expected ToolLanguagesField")
        }

        // Pure navigationDelta suppression rules for text fields, sheets, menus, modifiers, and empty rows.
        XCTAssertEqual(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true),
            1
        )
        XCTAssertEqual(
            ReportShellWindow.navigationDelta(for: kEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true),
            -1
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: true, hasSheet: false, isMenuOpen: false, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: downEvent, isEditingText: false, hasSheet: true, isMenuOpen: false, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: upEvent, isEditingText: false, hasSheet: false, isMenuOpen: true, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: false)
        )
        let cmdJ = try Self.makeKeyEvent("j", modifiers: [.command], keyCode: 38)
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: cmdJ, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true)
        )

        // Menu tracking suppresses J/K navigation on live ReportShellWindow.
        let shellWindow = try XCTUnwrap(window as? ReportShellWindow)
        let dummyMenu = NSMenu(title: "Test")
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking started") { shellWindow.isMenuOpen }
        window.sendEvent(jEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking ended") { !shellWindow.isMenuOpen }

        // performCloseWindow (⌘W target) hides window while keeping results intact and re-seeding blocked when results exist.
        timingShell.performCloseWindow()
        XCTAssertFalse(timingShell.isVisible)
        timingShell.openTool(reviewPaths: [Self.fixturePath("srt.mkv")], relativeTo: mainWin)
        XCTAssertTrue(timingShell.isVisible)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(window.frame.size.width, 1020, accuracy: 2.0)

        // Closing mid-run via closeTool() tears down promptly.
        let symlinksDir = tempDir.appendingPathComponent("many-timing-ui", isDirectory: true)
        try FileManager.default.createDirectory(at: symlinksDir, withIntermediateDirectories: true)
        var many: [String] = []
        for i in 0..<80 {
            let link = symlinksDir.appendingPathComponent(String(format: "ep_%03d.mkv", i)).path
            try FileManager.default.createSymbolicLink(atPath: link, withDestinationPath: timingMkv)
            many.append(link)
        }
        timingBridge.setTargets(many)
        timingBridge.run()
        try await waitUntil("timing run active") { timingBridge.doneCount >= 1 || !timingBridge.running }

        let closeStart = ContinuousClock.now
        timingShell.closeTool()
        XCTAssertLessThan(ContinuousClock.now - closeStart, .milliseconds(500))
        XCTAssertFalse(timingBridge.running)
        XCTAssertFalse(timingShell.isVisible)
    }

    func testToolReportActionsClipboardFolderTrackingAndSave() async throws {
        let timingBridge = TimingReportBridge()
        let timingMkv = Self.fixturePath("timing.mkv")
        let audioMkv = Self.fixturePath("audio.mkv")

        let folderURL = tempDir.appendingPathComponent("folder-a", isDirectory: true)
        try FileManager.default.createDirectory(at: folderURL, withIntermediateDirectories: true)
        ToolReportActions.applyAddedFolders([folderURL], bridge: timingBridge, settings: settings)
        XCTAssertEqual(timingBridge.targets, [folderURL.path])
        XCTAssertEqual(settings.lastToolDir, folderURL.path)

        timingBridge.clearTargets()
        ToolReportActions.applyAddedFiles([URL(fileURLWithPath: timingMkv), URL(fileURLWithPath: audioMkv)], bridge: timingBridge, settings: settings)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(settings.lastToolDir, URL(fileURLWithPath: timingMkv).deletingLastPathComponent().path)

        timingBridge.run()
        try await waitUntil("timing run finished for actions", timeout: .seconds(10)) { !timingBridge.running }

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }

        XCTAssertTrue(ToolReportActions.copySyncCommands(from: timingBridge, pasteboard: pasteboard))
        XCTAssertEqual(
            pasteboard.string(forType: .string),
            "# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500"
        )

        XCTAssertTrue(ToolReportActions.copyPlainTextReport(from: timingBridge, pasteboard: pasteboard))
        XCTAssertEqual(pasteboard.string(forType: .string), timingBridge.plainTextReport())

        XCTAssertTrue(ToolReportActions.copyString("mkvmerge --sync 2:-500", pasteboard: pasteboard))
        XCTAssertEqual(pasteboard.string(forType: .string), "mkvmerge --sync 2:-500")
        XCTAssertFalse(ToolReportActions.copyString("", pasteboard: pasteboard))

        let outDir = tempDir.appendingPathComponent("saved-reports", isDirectory: true)
        try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
        let reportURL = outDir.appendingPathComponent("timing-report.txt")
        ToolReportActions.saveReport(to: reportURL, bridge: timingBridge, settings: settings)
        XCTAssertEqual(settings.lastToolDir, outDir.path)
        let saved = try String(contentsOf: reportURL, encoding: .utf8)
        XCTAssertTrue(saved.contains("timing.mkv"))
        XCTAssertTrue(saved.contains("Default"))
    }

    func testAllThreeToolViewsRenderAllStatesAndFormattingHelpers() async throws {
        // 1. Timing formatting & view hosting across empty, track, style matrix, error, and emptyFile rows.
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)
        timingShell.openTool()
        let timingWin = try XCTUnwrap(timingShell.window)
        timingWin.layoutIfNeeded()

        timingBridge.setTargets([
            Self.fixturePath("timing.mkv"),
            Self.fixturePath("audio.mkv"),
            Self.fixturePath("multi.mkv"),
            Self.fixturePath("does-not-exist.mkv"),
        ])
        timingBridge.run()
        try await waitUntil("timing fixtures finished", timeout: .seconds(10)) { !timingBridge.running }

        for idx in timingBridge.model.rows.indices where timingBridge.model.rows[idx].isSelectable {
            timingBridge.model.selectRow(at: idx)
            timingWin.layoutIfNeeded()
        }

        XCTAssertEqual(
            TimingReportFormatting.inspectorPillText(verdictKind: .unsupported, verdictLabel: "bitmap PGS"),
            "unsupported"
        )
        XCTAssertEqual(
            TimingReportFormatting.inspectorPillText(verdictKind: .readError, verdictLabel: "cannot read: bad"),
            "read error"
        )
        XCTAssertEqual(
            TimingReportFormatting.inspectorDetailText(verdictKind: .readError, verdictLabel: "cannot read", detail: "corrupt track"),
            "cannot read\ncorrupt track"
        )
        XCTAssertEqual(
            TimingReportFormatting.videoSummaryText(fileDetail: .timing(videoFps: "23.976 fps", cutsSummary: "10 cuts")),
            "23.976 fps · 10 cuts"
        )

        // 2. Audio view hosting + formatting helpers.
        let audioBridge = AudioReportBridge()
        let audioShell = AudioReportWindow.makeShell(
            bridge: audioBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(audioShell)
        audioShell.openTool()
        let audioWin = try XCTUnwrap(audioShell.window)
        audioWin.layoutIfNeeded()

        audioBridge.setTargets([Self.fixturePath("audio.mkv"), Self.fixturePath("empty.mkv")])
        audioBridge.run()
        try await waitUntil("audio fixtures finished", timeout: .seconds(30)) { !audioBridge.running }
        for idx in audioBridge.model.rows.indices where audioBridge.model.rows[idx].isSelectable {
            audioBridge.model.selectRow(at: idx)
            audioWin.layoutIfNeeded()
        }

        XCTAssertEqual(AudioReportFormatting.verdictLine(verdictLabel: "off by +50 ms", referenceTrackId: 0), "off by +50 ms (reference track 0)")
        XCTAssertEqual(AudioReportFormatting.verdictLine(verdictLabel: "reference", referenceTrackId: nil), "reference")
        XCTAssertEqual(AudioReportFormatting.formattedCell(nil), "—")
        XCTAssertEqual(AudioReportFormatting.formattedCell(""), "—")
        XCTAssertEqual(AudioReportFormatting.formattedCell("+50.00 ms"), "+50.00 ms")

        // 3. Retime view hosting: unconfigured [asr] blocked banner -> configured preflight refresh -> full track metrics.
        let cfgURL = tempDir.appendingPathComponent("config.toml")
        try "[llm.local]\ncommand = \"true\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        setIsolatedEnv("SUBCHECK_CONFIG", to: cfgURL.path)

        let retimeBridge = RetimeReportBridge()
        let retimeShell = RetimeReportWindow.makeShell(
            bridge: retimeBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(retimeShell)
        retimeShell.openTool(reviewPaths: [Self.fixturePath("srt.mkv")])
        let retimeWin = try XCTUnwrap(retimeShell.window)
        retimeWin.layoutIfNeeded()
        XCTAssertFalse(retimeBridge.preflightReady)
        XCTAssertFalse(
            RetimeReportFormatting.blockedBannerText(
                preflightReady: retimeBridge.preflightReady,
                blockedReason: retimeBridge.blockedReason
            ).isEmpty
        )

        // Configure [asr] and reopen to verify refreshPreflight clears blocked banner.
        let fakeAsr = tempDir.appendingPathComponent("fake-asr.sh").path
        try Self.writeExecutableScript(to: fakeAsr, body: "#!/bin/sh\nprintf '[]\\n'\n")
        try "[asr]\ncommand = \"'\(fakeAsr)'\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        retimeShell.performCloseWindow()
        retimeShell.openTool()
        retimeWin.layoutIfNeeded()
        XCTAssertTrue(retimeBridge.preflightReady)
        XCTAssertEqual(
            RetimeReportFormatting.blockedBannerText(
                preflightReady: retimeBridge.preflightReady,
                blockedReason: retimeBridge.blockedReason
            ),
            ""
        )

        // Populate synthetic rich RetimeTrackDetail row (negative move ms, paired tracks, placement breakdown, flagged cues)
        // and lay out inspector across all row variants.
        let syntheticDetail = RetimeTrackDetail(
            verdictKind: .retimed,
            pairedTracks: [RetimePairedTrack(trackId: 2, trackName: "Signs")],
            audioTrackId: 0,
            audioName: "Japanese",
            wordMatchPct: 92,
            matchedWords: 24,
            totalWords: 26,
            hasVad: true,
            totalCues: 7,
            untouchedBlocks: 2,
            medianMoveMs: -1,
            p90MoveMs: 120,
            maxMoveMs: 400,
            vadConfirmed: 4,
            wordOnly: 1,
            gapFilled: 1,
            shifted: 1,
            sound: 0,
            flaggedCount: 1,
            skipReason: nil,
            flaggedCues: [
                RetimeCueItem(
                    cueNumber: 1,
                    oldRange: "0:00:00.500 --> 0:00:00.900",
                    newRange: "0:00:00.400 --> 0:00:00.800",
                    oldStartMs: 500,
                    newStartMs: 400,
                    moveMs: -100,
                    reason: "large shift",
                    textPreview: "Hold on!"
                ),
            ]
        )
        retimeBridge.model.appendFile(
            ToolFileEntry(
                path: "/tmp/retime-test.mkv",
                label: "retime-test.mkv",
                truncatedWarning: "truncated file",
                tracks: [
                    ToolTrackEntry(
                        trackId: 1,
                        trackName: "Dialogue",
                        verdictKind: "retimed",
                        verdictLabel: "retimed",
                        isIssue: true,
                        payload: .retime(syntheticDetail)
                    ),
                ]
            )
        )
        retimeBridge.model.selectRow(at: 1)
        retimeWin.layoutIfNeeded()

        XCTAssertEqual(RetimeReportFormatting.pairedTracksLine(syntheticDetail.pairedTracks), "Paired tracks: Track 2 (Signs)")
        XCTAssertEqual(RetimeReportFormatting.matchSummaryLine(syntheticDetail), "Audio track 0 (Japanese) · 92% word match (24/26 words) · VAD")
        XCTAssertEqual(RetimeReportFormatting.moveStatsLine(syntheticDetail), "Moves: median -1 ms · p90 120 ms · max 400 ms")
        XCTAssertEqual(
            RetimeReportFormatting.placementBreakdownLine(syntheticDetail),
            "Cues (7): 4 VAD-confirmed, 1 word-only, 1 gap-filled, 1 shifted, 0 sound"
        )
        XCTAssertEqual(
            RetimeReportFormatting.cueHeaderLine(syntheticDetail.flaggedCues[0]),
            "#1 · 0:00:00.500 --> 0:00:00.900 → 0:00:00.400 --> 0:00:00.800 (-100 ms)"
        )
    }

    func testActionBarWrapsCleanlyAtLargeTextSizeAndNarrowWidth() async throws {
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)

        timingBridge.setTargets([Self.fixturePath("timing.mkv")])
        timingBridge.run()
        try await waitUntil("timing run finished for action bar layout", timeout: .seconds(10)) { !timingBridge.running }
        XCTAssertFalse(timingBridge.model.summaryText.isEmpty)

        settings.windowTextSize = 13.0
        timingShell.openTool()
        let window = try XCTUnwrap(timingShell.window)

        // 13 pt at default 960 pt width fits all controls on a single horizontal line with >= 120 pt for summary.
        try await waitUntil("single-line action bar at 13pt and 960pt") {
            let layout = timingShell.state.actionBarLayout
            guard layout.availableWidth >= 900, layout.itemFrames.count == 5 else {
                return false
            }
            let ys = Set(layout.itemFrames.map { round($0.midY / 4.0) })
            return ys.count == 1
        }

        let wideLayout = timingShell.state.actionBarLayout
        XCTAssertEqual(wideLayout.itemFrames.count, 5)
        XCTAssertGreaterThanOrEqual(wideLayout.itemFrames[1].width, 120)
        for frame in wideLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, wideLayout.availableWidth + 0.5)
        }

        // Switch to 24 pt text size at minimum 760 pt width and verify multi-line wrap with zero clipping.
        settings.windowTextSize = 24.0
        window.setContentSize(CGSize(width: 760, height: 460))
        window.layoutIfNeeded()

        try await waitUntil("action bar wraps onto multiple lines at 24pt and 760pt") {
            let layout = timingShell.state.actionBarLayout
            guard layout.availableWidth > 700,
                  layout.availableWidth <= 745,
                  layout.itemFrames.count == 5
            else {
                return false
            }
            let rows = Set(layout.itemFrames.map { round($0.midY / 8.0) })
            return rows.count >= 2
        }

        let narrowLayout = timingShell.state.actionBarLayout
        XCTAssertEqual(narrowLayout.itemFrames.count, 5)
        XCTAssertGreaterThanOrEqual(Set(narrowLayout.itemFrames.map { round($0.midY / 8.0) }).count, 2)
        XCTAssertGreaterThanOrEqual(narrowLayout.itemFrames[1].width, 120)
        for frame in narrowLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, narrowLayout.availableWidth + 0.5)
        }

        // Verify transient "Copied" indicator also wraps without horizontal overflow at 24 pt / 760 pt.
        timingShell.state.showCopied()
        try await waitUntil("action bar includes Copied indicator without clipping") {
            let layout = timingShell.state.actionBarLayout
            return layout.availableWidth <= 745 && layout.itemFrames.count == 6
        }
        let copiedLayout = timingShell.state.actionBarLayout
        XCTAssertGreaterThanOrEqual(Set(copiedLayout.itemFrames.map { round($0.midY / 8.0) }).count, 2)
        for frame in copiedLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, copiedLayout.availableWidth + 0.5)
        }
        timingShell.state.clearCopied()

        let segmentedControl = try XCTUnwrap(Self.findSegmentedControl(in: window.contentView))
        let contentView = try XCTUnwrap(window.contentView)
        let segmentedFrame = segmentedControl.convert(segmentedControl.bounds, to: contentView)
        XCTAssertGreaterThanOrEqual(segmentedFrame.minX, contentView.bounds.minX - 0.5)
        XCTAssertLessThanOrEqual(segmentedFrame.maxX, contentView.bounds.maxX + 0.5)

        // Exact ReportFlowLayout boundary cases around the 120 pt summary threshold, oversized summary, and empty summary.
        let fixedSizes: [CGSize] = [
            CGSize(width: 180, height: 24), // Filter
            CGSize(width: 150, height: 28), // Copy All --sync
            CGSize(width: 100, height: 28), // Copy Text
            CGSize(width: 130, height: 28), // Save Report
        ]
        let sizesAtThreshold: [CGSize] = [fixedSizes[0], CGSize(width: 240, height: 20), fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let exactSingleLine = ReportFlowLayout.solvePlacement(
            itemSizes: sizesAtThreshold,
            summaryIndex: 1,
            availableWidth: 712, // spare = 712 - (180+150+100+130) - 4*8 = 120
            spacing: 8,
            fitSummary: { CGSize(width: min(240, $0), height: 20) }
        )
        XCTAssertEqual(Set(exactSingleLine.frames.map(\.midY)).count, 1)
        XCTAssertEqual(exactSingleLine.frames[1].width, 120, accuracy: 0.5)
        XCTAssertEqual(exactSingleLine.frames[4].maxX, 712, accuracy: 0.5)

        let justBelowThreshold = ReportFlowLayout.solvePlacement(
            itemSizes: sizesAtThreshold,
            summaryIndex: 1,
            availableWidth: 711, // spare = 119 < 120 -> wraps instead of crushing summary
            spacing: 8,
            fitSummary: { CGSize(width: min(240, $0), height: 20) }
        )
        XCTAssertGreaterThanOrEqual(Set(justBelowThreshold.frames.map(\.midY)).count, 2)
        XCTAssertEqual(justBelowThreshold.frames[1].width, 240, accuracy: 0.5)
        XCTAssertTrue(justBelowThreshold.frames.allSatisfy { $0.minX >= 0 && $0.maxX <= 711.01 })

        let hugeSummarySizes: [CGSize] = [fixedSizes[0], CGSize(width: 1400, height: 30), fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let clampedHuge = ReportFlowLayout.solvePlacement(
            itemSizes: hugeSummarySizes,
            summaryIndex: 1,
            availableWidth: 680, // spare = 680 - 592 = 88 < 120 -> wraps and clamps summary to 680 pt
            spacing: 8,
            fitSummary: { CGSize(width: min(1400, $0), height: 30) }
        )
        XCTAssertEqual(clampedHuge.frames[1].width, 680, accuracy: 0.5)
        XCTAssertGreaterThanOrEqual(Set(clampedHuge.frames.map(\.midY)).count, 2)
        XCTAssertTrue(clampedHuge.frames.allSatisfy { $0.minX >= 0 && $0.maxX <= 680.01 })

        let emptySummarySizes: [CGSize] = [fixedSizes[0], .zero, fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let omittedEmpty = ReportFlowLayout.solvePlacement(
            itemSizes: emptySummarySizes,
            summaryIndex: 1,
            availableWidth: 620, // spare = 620 - 560 - 32 = 28 < 120, but fixed items fit on 1 line when empty summary is omitted
            spacing: 8,
            fitSummary: { _ in .zero }
        )
        XCTAssertEqual(omittedEmpty.frames[1], .zero)
        let nonSummaryMidYs = Set([0, 2, 3, 4].map { omittedEmpty.frames[$0].midY })
        XCTAssertEqual(nonSummaryMidYs.count, 1)
        XCTAssertEqual(omittedEmpty.frames[4].maxX, 180 + 8 + 150 + 8 + 100 + 8 + 130, accuracy: 0.5)
    }

    // MARK: - Helpers

    private static func fixturePath(_ name: String) -> String {
        repoRoot.appendingPathComponent("core/tests/fixtures/\(name)").path
    }

    private static func writeExecutableScript(to path: String, body: String) throws {
        try body.write(toFile: path, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: path)
    }

    private static func findSplitView(in view: NSView?) -> NSSplitView? {
        guard let view else {
            return nil
        }
        if let split = view as? NSSplitView {
            return split
        }
        for subview in view.subviews {
            if let match = findSplitView(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func findFirstTextField(in view: NSView?) -> NSTextField? {
        guard let view else {
            return nil
        }
        if let field = view as? NSTextField, field.isEditable {
            return field
        }
        for subview in view.subviews {
            if let match = findFirstTextField(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func findSegmentedControl(in view: NSView?) -> NSSegmentedControl? {
        guard let view else {
            return nil
        }
        if let control = view as? NSSegmentedControl {
            return control
        }
        for subview in view.subviews {
            if let match = findSegmentedControl(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func makeKeyEvent(
        _ characters: String,
        ignoring: String? = nil,
        modifiers: NSEvent.ModifierFlags = [],
        keyCode: UInt16
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: characters,
                charactersIgnoringModifiers: ignoring ?? characters,
                isARepeat: false,
                keyCode: keyCode
            )
        )
    }

    private static func scalarString(_ key: Int) -> String {
        String(UnicodeScalar(key)!)
    }
}
