import AppKit
import os
import SwiftUI
import XCTest
import SubcheckCore

final class AppSettingsTests: XCTestCase {
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var tempDir: URL!

    override func setUpWithError() throws {
        try super.setUpWithError()
        suiteName = "com.daveyhughes.subcheck.tests.\(UUID().uuidString)"
        guard let suite = UserDefaults(suiteName: suiteName) else {
            XCTFail("Could not create isolated UserDefaults suite")
            return
        }
        suite.removePersistentDomain(forName: suiteName)
        defaults = suite

        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("subcheck-settings-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDir = dir
    }

    override func tearDownWithError() throws {
        if let suiteName {
            defaults?.removePersistentDomain(forName: suiteName)
        }
        defaults = nil
        suiteName = nil

        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
            self.tempDir = nil
        }
        try super.tearDownWithError()
    }

    func testColorPalettesHexValuesAndAppearanceResolution() {
        XCTAssertEqual(PaletteID.allCases, [.default, .deuteran, .protan, .tritan, .monochrome])
        XCTAssertEqual(PaletteID.allCases.map(\.rawValue), ["default", "deuteran", "protan", "tritan", "monochrome"])
        XCTAssertEqual(
            PaletteID.allCases.map(\.label),
            [
                "Default",
                "Deuteranomaly/deuteranopia",
                "Protanomaly/protanopia",
                "Tritanomaly/tritanopia",
                "Little or no colour vision",
            ]
        )
        XCTAssertEqual(PaletteID(key: "sepia"), .default)
        XCTAssertEqual(PaletteID(key: ""), .default)
        XCTAssertEqual(PaletteID(key: "Protan"), .default)
        XCTAssertEqual(PaletteID(key: "tritan"), .tritan)

        let expectedLight: [PaletteID: (String, String, String, String, String, String, String, String)] = [
            .default: ("#c62828", "#1a7f37", "#f19d9d", "#4ce678", "#1f5fbf", "#9a6700", "#dbe7fb", "#f1e5c6"),
            .deuteran: ("#c73800", "#0073ad", "#ed9d7e", "#c9e8f7", "#57606a", "#80680a", "#dbe7fb", "#f1e5c6"),
            .protan: ("#8f6300", "#0069d1", "#e6b64c", "#7eb5ed", "#57606a", "#d02536", "#dbe7fb", "#f1e5c6"),
            .tritan: ("#d61100", "#00757f", "#f09b94", "#4cd9e6", "#57606a", "#3367cc", "#dbe7fb", "#f1c6f1"),
            .monochrome: ("#646a73", "#111315", "#e3e5e7", "#b4b9c0", "#57606a", "#6a7079", "#e3e5e7", "#c9cdd1"),
        ]
        let expectedDark: [PaletteID: (String, String, String, String, String, String, String, String)] = [
            .default: ("#ff7b72", "#56d364", "#943841", "#1d633a", "#8ab4f8", "#e3b341", "#1e3557", "#4a3b12"),
            .deuteran: ("#ff9166", "#5cc8ff", "#70301a", "#0e4d73", "#d0d7de", "#f2d45c", "#1e3557", "#4a3b12"),
            .protan: ("#ffb000", "#6cb6ff", "#6e4600", "#114a80", "#d0d7de", "#e87d88", "#1e3557", "#4a3b12"),
            .tritan: ("#ff6052", "#1aecff", "#a12217", "#0b4b50", "#d0d7de", "#648bd8", "#1e3557", "#8b188b"),
            .monochrome: ("#a9afb7", "#ffffff", "#33373c", "#6a7079", "#c8cdd3", "#8f959d", "#2e3238", "#565b63"),
        ]

        for id in PaletteID.allCases {
            for (dark, expectedMap) in [(false, expectedLight), (true, expectedDark)] {
                let exp = expectedMap[id]!
                let tones = PaletteColors.tones(for: id, dark: dark)
                XCTAssertEqual(tones.removed, exp.0)
                XCTAssertEqual(tones.added, exp.1)
                XCTAssertEqual(tones.removedTint, exp.2)
                XCTAssertEqual(tones.addedTint, exp.3)
                XCTAssertEqual(tones.pending, exp.4)
                XCTAssertEqual(tones.mixed, exp.5)
                XCTAssertEqual(tones.typo, exp.6)
                XCTAssertEqual(tones.timing, exp.7)
                XCTAssertEqual(tones.retime, exp.7)
                XCTAssertEqual(tones.accepted, exp.1)
                XCTAssertEqual(tones.rejected, exp.0)
                XCTAssertEqual(tones.warn, exp.5)
                XCTAssertEqual(tones.error, exp.0)

                let resolved = PaletteColors.resolved(for: id, dark: dark)
                XCTAssertEqual(hex(resolved.added), exp.1)
                XCTAssertEqual(hex(resolved.removed), exp.0)
                XCTAssertEqual(hex(resolved.accepted), exp.1)
                XCTAssertEqual(hex(resolved.rejected), exp.0)
                XCTAssertEqual(hex(resolved.pending), exp.4)
                XCTAssertEqual(hex(resolved.mixed), exp.5)
                XCTAssertEqual(hex(resolved.removedTint), exp.2)
                XCTAssertEqual(hex(resolved.addedTint), exp.3)
                XCTAssertEqual(hex(resolved.typo), exp.6)
                XCTAssertEqual(hex(resolved.timing), exp.7)
                XCTAssertEqual(hex(resolved.retime), exp.7)
                XCTAssertEqual(hex(resolved.warn), exp.5)
                XCTAssertEqual(hex(resolved.error), exp.0)
            }

            let adaptive = PaletteColors.adaptive(for: id)
            let lightAppearance = NSAppearance(named: .aqua)!
            let darkAppearance = NSAppearance(named: .darkAqua)!
            lightAppearance.performAsCurrentDrawingAppearance {
                XCTAssertEqual(hex(adaptive.added), expectedLight[id]!.1)
                XCTAssertEqual(hex(adaptive.removed), expectedLight[id]!.0)
            }
            darkAppearance.performAsCurrentDrawingAppearance {
                XCTAssertEqual(hex(adaptive.added), expectedDark[id]!.1)
                XCTAssertEqual(hex(adaptive.removed), expectedDark[id]!.0)
            }
        }
    }

    @MainActor
    func testAppSettingsDefaultsAndRoundTrip() {
        let settings = AppSettings(defaults: defaults)
        XCTAssertEqual(settings.palette, .default)
        XCTAssertNil(settings.windowTextSize)
        XCTAssertNil(settings.listTextSize)
        XCTAssertNil(settings.detailTextSize)
        XCTAssertTrue(settings.videoFollows)
        XCTAssertEqual(settings.layout, .list)
        XCTAssertEqual(settings.rowStyle, .twoLines)
        XCTAssertFalse(settings.noFindingsLast)
        XCTAssertTrue(settings.applyKeepBackup)
        XCTAssertFalse(settings.applyFullCheck)
        XCTAssertFalse(settings.applyKaraoke)
        XCTAssertNil(settings.lastScanDir)
        XCTAssertNil(settings.lastScanLlm)
        XCTAssertNil(settings.lastScanLangs)
        XCTAssertNil(settings.lastTracksDir)
        XCTAssertNil(settings.lastToolDir)
        XCTAssertNil(settings.lastExtractDir)

        settings.palette = .protan
        settings.windowTextSize = 14.0
        settings.listTextSize = 12.3
        settings.detailTextSize = 16.5
        settings.videoFollows = false
        settings.layout = .oneByOne
        settings.rowStyle = .rich
        settings.noFindingsLast = true
        settings.applyKeepBackup = false
        settings.applyFullCheck = true
        settings.applyKaraoke = true
        settings.lastScanDir = "/tmp/scan"
        settings.lastScanLlm = "claude"
        settings.lastScanLangs = "eng, jpn"
        settings.lastTracksDir = "/tmp/tracks"
        settings.lastToolDir = "/tmp/tool"
        settings.lastExtractDir = "/tmp/extract"
        settings.keep()

        let reopened = AppSettings(defaults: defaults)
        XCTAssertEqual(reopened.palette, .protan)
        XCTAssertEqual(reopened.windowTextSize, 14.0)
        XCTAssertEqual(reopened.listTextSize, 12.5)
        XCTAssertEqual(reopened.detailTextSize, 16.5)
        XCTAssertFalse(reopened.videoFollows)
        XCTAssertEqual(reopened.layout, .oneByOne)
        XCTAssertEqual(reopened.rowStyle, .rich)
        XCTAssertTrue(reopened.noFindingsLast)
        XCTAssertFalse(reopened.applyKeepBackup)
        XCTAssertTrue(reopened.applyFullCheck)
        XCTAssertTrue(reopened.applyKaraoke)
        XCTAssertEqual(reopened.lastScanDir, "/tmp/scan")
        XCTAssertEqual(reopened.lastScanLlm, "claude")
        XCTAssertEqual(reopened.lastScanLangs, "eng, jpn")
        XCTAssertEqual(reopened.lastTracksDir, "/tmp/tracks")
        XCTAssertEqual(reopened.lastToolDir, "/tmp/tool")
        XCTAssertEqual(reopened.lastExtractDir, "/tmp/extract")
    }

    @MainActor
    func testLastScanLlmAndLangsPersistTrimRemoveAndNotifyOnChange() {
        let settings = AppSettings(defaults: defaults)
        XCTAssertNil(settings.lastScanLlm)
        XCTAssertNil(settings.lastScanLangs)
        XCTAssertNil(defaults.object(forKey: "scan/lastLlm"))
        XCTAssertNil(defaults.object(forKey: "scan/lastLangs"))

        func countObservationChanges(on target: AppSettings, _ body: () -> Void) -> Int {
            let changes = OSAllocatedUnfairLock(initialState: 0)
            withObservationTracking {
                _ = target.lastScanLlm
                _ = target.lastScanLangs
            } onChange: {
                changes.withLock { $0 += 1 }
            }
            body()
            return changes.withLock { $0 }
        }

        // Writing nil, empty, or whitespace-only to unset keys does nothing and creates no keys.
        XCTAssertEqual(
            countObservationChanges(on: settings) {
                settings.lastScanLlm = nil
                settings.lastScanLlm = ""
                settings.lastScanLlm = "   \t "
                settings.lastScanLangs = nil
                settings.lastScanLangs = ""
                settings.lastScanLangs = " \n "
            },
            0
        )
        XCTAssertNil(settings.lastScanLlm)
        XCTAssertNil(settings.lastScanLangs)
        XCTAssertNil(defaults.object(forKey: "scan/lastLlm"))
        XCTAssertNil(defaults.object(forKey: "scan/lastLangs"))

        // Setting trimmed values notifies once per real change and persists trimmed values.
        XCTAssertEqual(countObservationChanges(on: settings) { settings.lastScanLlm = "  gpt  " }, 1)
        XCTAssertEqual(settings.lastScanLlm, "gpt")
        XCTAssertEqual(countObservationChanges(on: settings) { settings.lastScanLangs = "  eng, jpn\t" }, 1)
        XCTAssertEqual(settings.lastScanLangs, "eng, jpn")

        // Writing the same normalized values again does not notify.
        XCTAssertEqual(
            countObservationChanges(on: settings) {
                settings.lastScanLlm = "gpt"
                settings.lastScanLlm = "  gpt\n"
                settings.lastScanLangs = "eng, jpn"
                settings.lastScanLangs = "\teng, jpn "
            },
            0
        )

        XCTAssertEqual(countObservationChanges(on: settings) { settings.lastScanLlm = "ollama:qwen2.5:14b" }, 1)
        XCTAssertEqual(settings.lastScanLlm, "ollama:qwen2.5:14b")

        let reopened = AppSettings(defaults: defaults)
        XCTAssertEqual(reopened.lastScanLlm, "ollama:qwen2.5:14b")
        XCTAssertEqual(reopened.lastScanLangs, "eng, jpn")
        XCTAssertEqual(defaults.string(forKey: "scan/lastLlm"), "ollama:qwen2.5:14b")
        XCTAssertEqual(defaults.string(forKey: "scan/lastLangs"), "eng, jpn")

        // Clearing removes keys from UserDefaults and notifies only when value actually changes.
        XCTAssertEqual(countObservationChanges(on: reopened) { reopened.lastScanLlm = "   " }, 1)
        XCTAssertNil(reopened.lastScanLlm)
        XCTAssertNil(defaults.object(forKey: "scan/lastLlm"))

        XCTAssertEqual(countObservationChanges(on: reopened) { reopened.lastScanLangs = "" }, 1)
        XCTAssertNil(reopened.lastScanLangs)
        XCTAssertNil(defaults.object(forKey: "scan/lastLangs"))

        XCTAssertEqual(
            countObservationChanges(on: reopened) {
                reopened.lastScanLlm = nil
                reopened.lastScanLlm = ""
                reopened.lastScanLangs = "  "
            },
            0
        )

        // Pre-existing padded or blank values in UserDefaults are normalized on init.
        defaults.set("  alt\n", forKey: "scan/lastLlm")
        defaults.set("   \t ", forKey: "scan/lastLangs")
        let normalizedOnLoad = AppSettings(defaults: defaults)
        XCTAssertEqual(normalizedOnLoad.lastScanLlm, "alt")
        XCTAssertNil(normalizedOnLoad.lastScanLangs)
    }

    @MainActor
    func testAppSettingsTextSizeClampingAndReset() {
        let settings = AppSettings(defaults: defaults)
        settings.windowTextSize = 2.0
        XCTAssertEqual(settings.windowTextSize, 6.0)
        settings.windowTextSize = 30.0
        XCTAssertEqual(settings.windowTextSize, 24.0)
        settings.windowTextSize = 12.24
        XCTAssertEqual(settings.windowTextSize, 12.0)
        settings.listTextSize = 12.26
        XCTAssertEqual(settings.listTextSize, 12.5)
        settings.detailTextSize = 6.0
        XCTAssertEqual(settings.detailTextSize, 6.0)
        settings.detailTextSize = 24.0
        XCTAssertEqual(settings.detailTextSize, 24.0)
        settings.detailTextSize = .nan
        XCTAssertNil(settings.detailTextSize)

        settings.detailTextSize = 15.0
        settings.resetTextSizes()
        XCTAssertNil(settings.windowTextSize)
        XCTAssertNil(settings.listTextSize)
        XCTAssertNil(settings.detailTextSize)

        let observationCount = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = settings.windowTextSize
        } onChange: {
            observationCount.withLock { $0 += 1 }
        }
        settings.windowTextSize = 16.0
        XCTAssertEqual(observationCount.withLock { $0 }, 1)
        settings.windowTextSize = 16.0
        XCTAssertEqual(observationCount.withLock { $0 }, 1)

        // Corrupted persisted values fall back safely.
        defaults.set("big", forKey: "text/window")
        defaults.set(3.0, forKey: "text/list")
        defaults.set(40.0, forKey: "text/details")
        defaults.set("sepia", forKey: "look/colours")
        defaults.set("board", forKey: "view/layout")
        defaults.set("huge", forKey: "rows/style")

        let recovered = AppSettings(defaults: defaults)
        XCTAssertNil(recovered.windowTextSize)
        XCTAssertNil(recovered.listTextSize)
        XCTAssertNil(recovered.detailTextSize)
        XCTAssertEqual(recovered.palette, .default)
        XCTAssertEqual(recovered.layout, .list)
        XCTAssertEqual(recovered.rowStyle, .twoLines)

        defaults.set(13.3, forKey: "text/details")
        let rounded = AppSettings(defaults: defaults)
        XCTAssertEqual(rounded.detailTextSize, 13.5)

        rounded.lastScanDir = ""
        XCTAssertNil(rounded.lastScanDir)
    }

    @MainActor
    func testFolderUrlFallbacks() throws {
        let home = tempDir.appendingPathComponent("home", isDirectory: true)
        let scanDir = tempDir.appendingPathComponent("scan", isDirectory: true)
        let tracksDir = tempDir.appendingPathComponent("tracks", isDirectory: true)
        let toolDir = tempDir.appendingPathComponent("tool", isDirectory: true)
        let extractDir = tempDir.appendingPathComponent("extract", isDirectory: true)
        let sourceDir = tempDir.appendingPathComponent("episodes", isDirectory: true)
        for dir in [home, scanDir, tracksDir, toolDir, extractDir, sourceDir] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        let sourceMkv = sourceDir.appendingPathComponent("E01.mkv").path

        let settings = AppSettings(defaults: defaults)
        XCTAssertEqual(settings.lastScanFolderURL(home: home), home)
        XCTAssertEqual(settings.lastTracksFolderURL(home: home), home)
        XCTAssertEqual(settings.lastToolFolderURL(home: home), home)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: nil, home: home), home)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: "relative/E01.mkv", home: home), home)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: sourceMkv, home: home), sourceDir)

        settings.lastScanDir = scanDir.path
        XCTAssertEqual(settings.lastScanFolderURL(home: home), scanDir)
        XCTAssertEqual(settings.lastTracksFolderURL(home: home), scanDir)
        XCTAssertEqual(settings.lastToolFolderURL(home: home), scanDir)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: nil, home: home), scanDir)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: sourceMkv, home: home), sourceDir)

        settings.lastTracksDir = tracksDir.path
        settings.lastToolDir = toolDir.path
        settings.lastExtractDir = extractDir.path
        XCTAssertEqual(settings.lastTracksFolderURL(home: home), tracksDir)
        XCTAssertEqual(settings.lastToolFolderURL(home: home), toolDir)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: sourceMkv, home: home), extractDir)

        try FileManager.default.removeItem(at: extractDir)
        XCTAssertEqual(settings.lastExtractFolderURL(fallbackFile: sourceMkv, home: home), sourceDir)

        try FileManager.default.removeItem(at: toolDir)
        XCTAssertEqual(settings.lastToolFolderURL(home: home), scanDir)

        try FileManager.default.removeItem(at: tracksDir)
        XCTAssertEqual(settings.lastTracksFolderURL(home: home), scanDir)
    }

    @MainActor
    func testWindowGeometryStoreSplitWidthsAndFrameClamping() {
        let store = WindowGeometryStore(defaults: defaults)
        XCTAssertEqual(store.sidebarWidth, 220)
        XCTAssertEqual(store.detailsWidth, 480)
        XCTAssertEqual(store.oneByOneListWidth, 260)
        XCTAssertEqual(store.reportListWidth, 340)

        store.sidebarWidth = 180
        store.detailsWidth = 420
        store.oneByOneListWidth = 310
        store.reportListWidth = 100
        XCTAssertEqual(store.reportListWidth, 220)
        store.reportListWidth = 1200
        XCTAssertEqual(store.reportListWidth, 900)
        store.reportListWidth = 460

        let reopened = WindowGeometryStore(defaults: defaults)
        XCTAssertEqual(reopened.sidebarWidth, 180)
        XCTAssertEqual(reopened.detailsWidth, 420)
        XCTAssertEqual(reopened.oneByOneListWidth, 310)
        XCTAssertEqual(reopened.reportListWidth, 460)

        let primary = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        let secondary = CGRect(x: 1920, y: 0, width: 1024, height: 600)
        let screens = [primary, secondary]

        // Default pop-out 960x540 centered on main window's screen
        let popOnPrimary = store.restoreFrame(
            for: .video,
            defaultSize: WindowGeometryStore.defaultPopOutSize,
            mainFrame: CGRect(x: 100, y: 100, width: 1280, height: 800),
            visibleScreens: screens
        )
        XCTAssertEqual(popOnPrimary, CGRect(x: 480, y: 270, width: 960, height: 540))

        let popOnSecondary = store.restoreFrame(
            for: .video,
            defaultSize: WindowGeometryStore.defaultPopOutSize,
            mainFrame: CGRect(x: 1950, y: 50, width: 900, height: 500),
            visibleScreens: screens
        )
        XCTAssertEqual(popOnSecondary, CGRect(x: 1952, y: 30, width: 960, height: 540))

        // Saved frames persist independently per kind
        let customMain = CGRect(x: 80, y: 90, width: 1100, height: 700)
        let customVideo = CGRect(x: 200, y: 150, width: 800, height: 450)
        let customTiming = CGRect(x: 300, y: 120, width: 900, height: 600)
        let customAudio = CGRect(x: 350, y: 140, width: 880, height: 580)
        store.saveFrame(customMain, for: .main)
        store.saveFrame(customVideo, for: .video)
        store.saveFrame(customTiming, for: .report("timing"))
        store.saveFrame(customAudio, for: .report("audio"))

        XCTAssertEqual(reopened.restoreFrame(for: .main, defaultSize: WindowGeometryStore.defaultMainSize, visibleScreens: screens), customMain)
        XCTAssertEqual(reopened.restoreFrame(for: .video, defaultSize: WindowGeometryStore.defaultPopOutSize, visibleScreens: screens), customVideo)
        XCTAssertEqual(reopened.restoreFrame(for: .report("timing"), defaultSize: WindowGeometryStore.defaultReportSize, visibleScreens: screens), customTiming)
        XCTAssertEqual(reopened.restoreFrame(for: .report("audio"), defaultSize: WindowGeometryStore.defaultReportSize, visibleScreens: screens), customAudio)

        // Clamping off-screen rects onto visible screen bounds
        let farOff = CGRect(x: -3000, y: -3000, width: 960, height: 540)
        let clampedFarOff = WindowGeometryStore.clampRect(farOff, onto: [primary])
        XCTAssertTrue(primary.contains(clampedFarOff))
        XCTAssertEqual(clampedFarOff, CGRect(x: 0, y: 0, width: 960, height: 540))

        let pastRightAndTop = CGRect(x: 1500, y: 800, width: 900, height: 600)
        let clampedEdge = WindowGeometryStore.clampRect(pastRightAndTop, onto: [primary])
        XCTAssertEqual(clampedEdge, CGRect(x: 1020, y: 480, width: 900, height: 600))

        // Spanning across two adjacent screens stays untouched
        let spanning = CGRect(x: 1500, y: 100, width: 800, height: 400)
        XCTAssertEqual(WindowGeometryStore.clampRect(spanning, onto: screens), spanning)

        // Larger than screen shrinks to screen bounds while keeping top-left visible
        let huge = CGRect(x: 2000, y: 200, width: 3000, height: 2000)
        let clampedHuge = WindowGeometryStore.clampRect(huge, onto: [secondary])
        XCTAssertEqual(clampedHuge, secondary)

        // Minimum size larger than screen still honors minimumSize and keeps top-left in view
        let boundedMin = WindowGeometryStore.clampRect(
            CGRect(x: 2500, y: 300, width: 900, height: 500),
            onto: [secondary],
            minimumSize: CGSize(width: 1100, height: 700)
        )
        XCTAssertEqual(boundedMin.size, CGSize(width: 1100, height: 700))
        XCTAssertEqual(boundedMin.minX, secondary.minX)
        XCTAssertEqual(boundedMin.maxY, secondary.maxY)

        // Corrupted persisted frame string returns nil and falls back cleanly
        defaults.set("not-a-rect", forKey: "video/frame")
        XCTAssertNil(reopened.savedFrame(for: .video))
        XCTAssertEqual(WindowGeometryStore.clampRect(customMain, onto: []), customMain)

        // Saving zero/empty frame is ignored; empty screens fallback works safely
        store.saveFrame(.zero, for: .main)
        XCTAssertEqual(store.savedFrame(for: .main), customMain)
        let emptyScreenRestore = store.restoreFrame(
            for: .report(""),
            minimumSize: CGSize(width: 400, height: 300),
            visibleScreens: []
        )
        XCTAssertEqual(emptyScreenRestore, customTiming)

        let freshSuiteName = "com.daveyhughes.subcheck.tests.fresh.\(UUID().uuidString)"
        let freshDefaults = UserDefaults(suiteName: freshSuiteName)!
        defer { freshDefaults.removePersistentDomain(forName: freshSuiteName) }
        let freshStore = WindowGeometryStore(defaults: freshDefaults)
        XCTAssertEqual(
            freshStore.restoreFrame(for: .main, visibleScreens: []),
            CGRect(origin: .zero, size: WindowGeometryStore.defaultMainSize)
        )
        XCTAssertEqual(
            freshStore.restoreFrame(for: .report(""), visibleScreens: screens),
            CGRect(x: 480, y: 230, width: 960, height: 620)
        )

        // Off-screen rect clamps onto nearest visible screen and left/bottom overshoots clamp safely
        let nearSecondaryOffscreen = CGRect(x: 3500, y: 100, width: 800, height: 400)
        let clampedToSecondary = WindowGeometryStore.clampRect(nearSecondaryOffscreen, onto: screens)
        XCTAssertEqual(clampedToSecondary, CGRect(x: 2144, y: 100, width: 800, height: 400))

        let leftBottomPast = CGRect(x: -50, y: -40, width: 800, height: 500)
        let clampedLeftBottom = WindowGeometryStore.clampRect(leftBottomPast, onto: [primary])
        XCTAssertEqual(clampedLeftBottom, CGRect(x: 0, y: 0, width: 800, height: 500))

        // Partially spanning left/bottom edge across two screens exercises subtraction on all edges
        let leftAcross = CGRect(x: 1700, y: -20, width: 400, height: 300)
        let clampedAcross = WindowGeometryStore.clampRect(leftAcross, onto: screens)
        XCTAssertEqual(clampedAcross.minY, 0)

        // Invalid stored column width falls back to default
        defaults.set(-10.0, forKey: "columns/sidebar")
        XCTAssertEqual(reopened.sidebarWidth, WindowGeometryStore.defaultSidebarWidth)

        // System screens helper runs without error
        _ = WindowGeometryStore.systemVisibleScreens()
    }

    @MainActor
    func testToolVideoWindowGeometryDefaultsAndRoundTrip() {
        XCTAssertEqual(WindowGeometryStore.defaultToolVideoSize, CGSize(width: 800, height: 500))

        let store = WindowGeometryStore(defaults: defaults)
        let primary = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        let secondary = CGRect(x: 1920, y: 0, width: 1024, height: 600)
        let screens = [primary, secondary]

        let defaultOnPrimary = store.restoreFrame(
            for: .toolVideo,
            mainFrame: CGRect(x: 100, y: 100, width: 1280, height: 800),
            visibleScreens: screens
        )
        XCTAssertEqual(defaultOnPrimary, CGRect(x: 560, y: 290, width: 800, height: 500))

        let defaultOnSecondary = store.restoreFrame(
            for: .toolVideo,
            mainFrame: CGRect(x: 1950, y: 50, width: 900, height: 500),
            visibleScreens: screens
        )
        XCTAssertEqual(defaultOnSecondary, CGRect(x: 2032, y: 50, width: 800, height: 500))

        let customVideo = CGRect(x: 200, y: 150, width: 960, height: 540)
        let customTiming = CGRect(x: 300, y: 120, width: 900, height: 600)
        let customToolVideo = CGRect(x: 240, y: 180, width: 840, height: 520)
        store.saveFrame(customVideo, for: .video)
        store.saveFrame(customTiming, for: .report("timing"))
        store.saveFrame(customToolVideo, for: .toolVideo)

        XCTAssertEqual(defaults.string(forKey: "tools/videoFrame").map(NSRectFromString), customToolVideo)

        let reopened = WindowGeometryStore(defaults: defaults)
        XCTAssertEqual(reopened.restoreFrame(for: .toolVideo, visibleScreens: screens), customToolVideo)
        XCTAssertEqual(reopened.restoreFrame(for: .video, visibleScreens: screens), customVideo)
        XCTAssertEqual(reopened.restoreFrame(for: .report("timing"), visibleScreens: screens), customTiming)
    }

    private func hex(_ color: Color) -> String {
        let nsColor = NSColor(color).usingColorSpace(.sRGB)!
        let r = Int((nsColor.redComponent * 255.0).rounded())
        let g = Int((nsColor.greenComponent * 255.0).rounded())
        let b = Int((nsColor.blueComponent * 255.0).rounded())
        return String(format: "#%02x%02x%02x", r, g, b)
    }
}
