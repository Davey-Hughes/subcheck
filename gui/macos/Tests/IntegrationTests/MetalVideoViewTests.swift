import AppKit
import Metal
import QuartzCore
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
final class MetalVideoViewTests: IsolatedBridgeTestCase {
    private var createdWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
        let mpvConfigDir = tempDir.appendingPathComponent("mpv-config", isDirectory: true)
        try FileManager.default.createDirectory(at: mpvConfigDir, withIntermediateDirectories: true)
        setIsolatedEnv("SUBCHECK_MPV_CONFIG_DIR", to: mpvConfigDir.path)
    }

    override func tearDown() async throws {
        for window in createdWindows {
            window.orderOut(nil)
            window.close()
        }
        createdWindows.removeAll()
        try await super.tearDown()
    }

    private final class SpyWindow: NSWindow {
        var makeKeyAndOrderFrontCount = 0

        override func makeKeyAndOrderFront(_ sender: Any?) {
            makeKeyAndOrderFrontCount += 1
            super.makeKeyAndOrderFront(sender)
        }
    }

    private func makeTestWindow(size: CGSize, origin: CGPoint = CGPoint(x: 120, y: 120)) -> SpyWindow {
        let window = SpyWindow(
            contentRect: CGRect(origin: origin, size: size),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        createdWindows.append(window)
        return window
    }

    func testSafeMetalLayerGuardsAgainstTransientOneByOneDrawableSize() {
        let layer = SafeMetalLayer()
        layer.contentsScale = 2.0
        layer.bounds = CGRect(x: 0, y: 0, width: 320, height: 180)
        layer.drawableSize = CGSize(width: 640, height: 360)
        XCTAssertEqual(layer.drawableSize, CGSize(width: 640, height: 360))

        // Transient 1x1 or 0x0 values from MoltenVK / Core Animation must not overwrite valid size.
        layer.drawableSize = CGSize(width: 1, height: 1)
        XCTAssertEqual(layer.drawableSize, CGSize(width: 640, height: 360))

        layer.drawableSize = .zero
        XCTAssertEqual(layer.drawableSize, CGSize(width: 640, height: 360))

        layer.drawableSize = CGSize(width: CGFloat.nan, height: 360)
        XCTAssertEqual(layer.drawableSize, CGSize(width: 640, height: 360))

        // Real resize > 1x1 updates normally.
        layer.drawableSize = CGSize(width: 960, height: 540)
        XCTAssertEqual(layer.drawableSize, CGSize(width: 960, height: 540))
    }

    // A backend libmpv refuses to set up is not ready and keeps why, which it also says on stderr.
    func testBackendThatCannotBeSetUpIsNotReadyAndKeepsWhy() {
        let videoView = MetalVideoView(frame: NSRect(x: 0, y: 0, width: 320, height: 180))
        let backend = LibMpvBackend(
            videoView: videoView,
            extraOptions: [("subcheck-no-such-option", "yes")]
        )
        defer { backend.shutdown() }
        XCTAssertFalse(backend.isReady)
        let why = backend.initError ?? ""
        XCTAssertTrue(why.hasPrefix("option subcheck-no-such-option: "), why)
    }

    private func runVoNullLifecycleFallback(
        videoView: MetalVideoView,
        streamURL: String,
        baselineWindows: Int
    ) async throws {
        var fallbackReports: [PlayerReport] = []
        let fallbackPlayer = PlayerPort(
            settle: .seconds(2),
            answer: .seconds(2),
            ready: .seconds(5),
            onReport: { fallbackReports.append($0) }
        )
        let fallbackBackend = LibMpvBackend(
            videoView: videoView,
            extraOptions: [("ao", "null"), ("vo", "null")],
            logLevel: "warn"
        )
        defer {
            fallbackPlayer.release()
            fallbackBackend.shutdown()
        }
        XCTAssertTrue(
            fallbackBackend.isReady,
            "LibMpvBackend(vo=null) failed to initialize: \(fallbackBackend.initError ?? "unknown")"
        )
        fallbackPlayer.attach(fallbackBackend)
        fallbackPlayer.run(.open(
            moment: Moment(file: streamURL, startUs: 0, sid: nil, aid: nil),
            how: .load,
            options: [],
            play: false,
            forcePause: false
        ))
        try await waitUntil("vo=null opens test stream", timeout: .seconds(5)) {
            fallbackPlayer.isShowingVideo && !fallbackReports.isEmpty
        }
        XCTAssertTrue(fallbackPlayer.isShowingVideo)
        XCTAssertEqual(NSApp.windows.count, baselineWindows + 1)

        let window2 = makeTestWindow(size: CGSize(width: 480, height: 270), origin: CGPoint(x: 500, y: 120))
        let host2 = NSView(frame: NSRect(origin: .zero, size: CGSize(width: 480, height: 270)))
        window2.contentView = host2
        window2.orderFront(nil)
        videoView.embed(in: host2)
        XCTAssertTrue(fallbackPlayer.isShowingVideo)
        XCTAssertEqual(NSApp.windows.count, baselineWindows + 2)

        fallbackPlayer.release()
        let endedExpectation = expectation(description: "vo=null file ends cleanly")
        fallbackPlayer.whenFileEnds(within: .seconds(2)) { ended in
            XCTAssertTrue(ended)
            endedExpectation.fulfill()
        }
        await fulfillment(of: [endedExpectation], timeout: 3.0)
    }

    func testMetalEmbedResizeAndPopOutReparenting() async throws {
        let baselineWindows = NSApp.windows.count

        let window1 = makeTestWindow(size: CGSize(width: 320, height: 180))
        let host1 = NSView(frame: NSRect(origin: .zero, size: CGSize(width: 320, height: 180)))
        window1.contentView = host1
        window1.orderFront(nil)

        let videoView = MetalVideoView(frame: host1.bounds)
        videoView.embed(in: host1)
        XCTAssertFalse(videoView.isShowingVideo)

        let streamURL = "av://lavfi:testsrc=duration=2:size=320x180:rate=30"

        // Virtualized macOS CI runners (Apple Paravirtual GPU) crash inside MoltenVK/Metal
        // layer presentation; fall back cleanly to vo=null lifecycle verification there while
        // keeping full gpu-next/macvk rendering verification on real Apple Silicon hardware.
        let metalDeviceName = MTLCreateSystemDefaultDevice()?.name ?? ""
        if metalDeviceName.isEmpty || metalDeviceName.localizedCaseInsensitiveContains("paravirtual") {
            NSLog(
                "MetalVideoViewTests notice: Metal GPU unavailable or paravirtualized (%@); falling back to vo=null lifecycle verification.",
                metalDeviceName.isEmpty ? "none" : metalDeviceName
            )
            try await runVoNullLifecycleFallback(
                videoView: videoView,
                streamURL: streamURL,
                baselineWindows: baselineWindows
            )
            return
        }

        var reports: [PlayerReport] = []
        let player = PlayerPort(
            settle: .seconds(2),
            answer: .seconds(2),
            ready: .seconds(5),
            onReport: { reports.append($0) }
        )

        var logMessages: [String] = []
        let backend = LibMpvBackend(
            videoView: videoView,
            extraOptions: [("ao", "null")],
            logLevel: "v"
        )
        backend.onLogMessage = { prefix, text in
            logMessages.append("[\(prefix)] \(text)")
        }
        defer {
            player.release()
            backend.shutdown()
        }

        XCTAssertTrue(backend.isReady, "LibMpvBackend failed to initialize: \(backend.initError ?? "unknown")")
        player.attach(backend)

        player.run(.open(
            moment: Moment(file: streamURL, startUs: 0, sid: nil, aid: nil),
            how: .load,
            options: [],
            play: false,
            forcePause: false
        ))

        try await waitUntil("open completes or reports failure", timeout: .seconds(5)) {
            !reports.isEmpty
        }

        let initialReport = reports.first
        let metalConfigured = player.isShowingVideo
        let missingGpuInCI = Self.isMissingVulkanDevice(
            report: initialReport,
            logs: logMessages
        )

        if !metalConfigured && missingGpuInCI {
            NSLog("MetalVideoViewTests notice: Vulkan/Metal GPU unavailable in runner; falling back to vo=null lifecycle verification. Logs: %@", logMessages.joined(separator: " | "))
            player.release()
            backend.shutdown()
            try await runVoNullLifecycleFallback(
                videoView: videoView,
                streamURL: streamURL,
                baselineWindows: baselineWindows
            )
            return
        }

        try await waitUntil("macvk vo-configured == true", timeout: .seconds(5)) {
            player.isShowingVideo && videoView.isShowingVideo
        }
        XCTAssertEqual(backend.readPropertySync("current-vo")?.stringValue, "gpu-next")
        XCTAssertEqual(NSApp.windows.count, baselineWindows + 1, "mpv must not spawn its own NSWindow")

        let scale1 = max(window1.backingScaleFactor, 1.0)
        try await waitUntil("initial osd dimensions match window 1", timeout: .seconds(3)) {
            let width = backend.readPropertySync("osd-width")?.doubleValue ?? 0
            let height = backend.readPropertySync("osd-height")?.doubleValue ?? 0
            return abs(width - 320.0 * scale1) <= 2.0 && abs(height - 180.0 * scale1) <= 2.0
        }

        // Resize window 1 and verify osd-width / osd-height track the new Metal layer pixel dimensions.
        window1.setContentSize(CGSize(width: 640, height: 360))
        window1.layoutIfNeeded()
        try await waitUntil("osd dimensions update after resize", timeout: .seconds(3)) {
            let width = backend.readPropertySync("osd-width")?.doubleValue ?? 0
            let height = backend.readPropertySync("osd-height")?.doubleValue ?? 0
            return abs(width - 640.0 * scale1) <= 2.0 && abs(height - 360.0 * scale1) <= 2.0
        }

        // Reparent the same MetalVideoView to window 2 and verify vo-configured stays true and size updates.
        let window2 = makeTestWindow(size: CGSize(width: 480, height: 270), origin: CGPoint(x: 500, y: 120))
        let host2 = NSView(frame: NSRect(origin: .zero, size: CGSize(width: 480, height: 270)))
        window2.contentView = host2
        window2.orderFront(nil)

        videoView.embed(in: host2)
        window2.layoutIfNeeded()

        let scale2 = max(window2.backingScaleFactor, 1.0)
        XCTAssertTrue(player.isShowingVideo)
        XCTAssertTrue(videoView.isShowingVideo)
        XCTAssertEqual(NSApp.windows.count, baselineWindows + 2, "reparenting must not spawn an mpv window")

        try await waitUntil("osd dimensions update after reparenting to window 2", timeout: .seconds(3)) {
            let width = backend.readPropertySync("osd-width")?.doubleValue ?? 0
            let height = backend.readPropertySync("osd-height")?.doubleValue ?? 0
            return abs(width - 480.0 * scale2) <= 2.0 && abs(height - 270.0 * scale2) <= 2.0
        }

        // Exercise pause/playback, time-pos updates, and clean close + whenFileEnds teardown.
        reports.removeAll()
        player.run(.playback(.pause))
        try await waitUntil("playback unpause answered", timeout: .seconds(3)) {
            reports.contains {
                if case let .played(state) = $0 { return !state.paused }
                return false
            }
        }
        XCTAssertFalse(player.isPaused)

        try await waitUntil("time-pos updates while playing", timeout: .seconds(3)) {
            !player.clockText.isEmpty
        }

        reports.removeAll()
        player.run(.close)
        try await waitUntil("close clears vo-configured", timeout: .seconds(3)) {
            !player.isShowingVideo && !videoView.isShowingVideo && !reports.isEmpty
        }

        player.release()
        let endExpectation = expectation(description: "whenFileEnds returns true after close")
        player.whenFileEnds(within: .seconds(2)) { ended in
            XCTAssertTrue(ended)
            endExpectation.fulfill()
        }
        await fulfillment(of: [endExpectation], timeout: 3.0)
        backend.shutdown()
    }

    func testPopOutVideoWindowControllerLifecycleAndEditingFocus() async {
        let mainWindow = makeTestWindow(size: CGSize(width: 1000, height: 700), origin: CGPoint(x: 100, y: 100))
        let mainHost = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 225))
        mainWindow.contentView = mainHost
        mainWindow.makeKeyAndOrderFront(nil)

        let videoView = MetalVideoView(frame: mainHost.bounds)
        videoView.embed(in: mainHost)
        let originalLayer = videoView.metalLayer

        let defaults = UserDefaults(suiteName: defaultsSuiteName)!
        let geometryStore = WindowGeometryStore(defaults: defaults)

        @MainActor final class EditState {
            var value = false
        }
        let editState = EditState()
        var popInCount = 0
        let controller = PopOutVideoWindowController(
            videoView: videoView,
            geometryStore: geometryStore,
            isEditing: { editState.value },
            onPopIn: {
                popInCount += 1
                videoView.embed(in: mainHost)
            }
        )
        defer {
            controller.hideWindow()
        }

        XCTAssertEqual(controller.window?.title, "subcheck")
        controller.updateTitle(episodeLabel: "Episode 01", isShowingVideo: false)
        XCTAssertEqual(controller.window?.title, "subcheck")
        controller.updateTitle(episodeLabel: "Episode 01", isShowingVideo: true)
        XCTAssertEqual(controller.window?.title, "Episode 01 · subcheck")

        // Pop out into paired window.
        controller.popOut(from: mainWindow)
        XCTAssertTrue(controller.isPoppedOut)
        XCTAssertTrue(videoView.metalLayer === originalLayer)
        XCTAssertTrue(videoView.superview !== mainHost)
        XCTAssertEqual(controller.window?.parent, mainWindow)
        XCTAssertEqual(
            controller.window?.frame.size ?? .zero,
            WindowGeometryStore.defaultPopOutSize
        )

        // Installing optional bottom control bar view keeps video pinned above it,
        // and installing an optional overlay view keeps it non-hit-testing above videoSlot.
        let controlBar = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 36))
        controlBar.translatesAutoresizingMaskIntoConstraints = false
        controlBar.heightAnchor.constraint(equalToConstant: 36).isActive = true
        controller.setControlBarView(controlBar)
        let overlay = NSView(frame: .zero)
        controller.setOverlayView(overlay)
        controller.window?.layoutIfNeeded()
        XCTAssertTrue(controlBar.superview != nil)
        XCTAssertTrue(overlay.superview != nil)
        XCTAssertEqual(overlay.frame.size.width, videoView.frame.size.width, accuracy: 0.5)
        XCTAssertEqual(overlay.frame.size.height, videoView.frame.size.height, accuracy: 0.5)
        let contentHit = controller.window?.contentView?.hitTest(CGPoint(x: 160, y: 160))
        XCTAssertTrue(contentHit === videoView || contentHit === videoView.superview)
        XCTAssertFalse(contentHit === overlay || (contentHit?.isDescendant(of: overlay) ?? false))

        // While editing is false, pop-out window can become key.
        XCTAssertTrue(controller.window?.canBecomeKey ?? false)

        // Closing via close button / Cmd+W triggers popIn() and rejects destructive close.
        let shouldClose = controller.windowShouldClose(controller.window!)
        XCTAssertFalse(shouldClose)
        XCTAssertFalse(controller.isPoppedOut)
        XCTAssertEqual(popInCount, 1)
        XCTAssertTrue(videoView.superview === mainHost)
        XCTAssertNotNil(geometryStore.savedFrame(for: .video))

        // While editing, popping out refuses key focus on pop-out and activates mainWindow.
        let keyCallsBeforeEditingPopOut = mainWindow.makeKeyAndOrderFrontCount
        editState.value = true
        controller.popOut(from: mainWindow)
        XCTAssertTrue(controller.isPoppedOut)
        XCTAssertFalse(controller.window?.canBecomeKey ?? true)
        XCTAssertFalse(controller.window?.isKeyWindow ?? true)
        XCTAssertGreaterThan(mainWindow.makeKeyAndOrderFrontCount, keyCallsBeforeEditingPopOut)

        // Even if windowDidBecomeKey fires while editing, activation returns to mainWindow.
        let keyCallsBeforeBecomeKey = mainWindow.makeKeyAndOrderFrontCount
        controller.windowDidBecomeKey(Notification(name: NSWindow.didBecomeKeyNotification, object: controller.window))
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertGreaterThan(mainWindow.makeKeyAndOrderFrontCount, keyCallsBeforeBecomeKey)
    }

    func testVideoHostViewEmbedsAndPreservesPopOutOwnership() {
        let embeddedContainer = NSView(frame: NSRect(x: 0, y: 0, width: 320, height: 180))
        let popOutContainer = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 360))
        let videoView = MetalVideoView(frame: embeddedContainer.bounds)

        let hosting = NSHostingView(rootView: VideoHostView(videoView: videoView, isEmbedded: true))
        hosting.frame = embeddedContainer.bounds
        embeddedContainer.addSubview(hosting)
        embeddedContainer.layoutSubtreeIfNeeded()

        XCTAssertNotNil(videoView.superview)
        XCTAssertTrue(videoView.isDescendant(of: hosting))

        // Simulate PopOutVideoWindowController moving videoView elsewhere before SwiftUI toggles isEmbedded = false.
        videoView.embed(in: popOutContainer)
        hosting.rootView = VideoHostView(videoView: videoView, isEmbedded: false)
        embeddedContainer.layoutSubtreeIfNeeded()
        XCTAssertTrue(videoView.superview === popOutContainer)

        // Toggling back to embedded attaches videoView back into the SwiftUI host.
        hosting.rootView = VideoHostView(videoView: videoView, isEmbedded: true)
        embeddedContainer.layoutSubtreeIfNeeded()
        XCTAssertTrue(videoView.isDescendant(of: hosting))
    }

    private static func isMissingVulkanDevice(report: PlayerReport?, logs: [String]) -> Bool {
        if MTLCreateSystemDefaultDevice() == nil {
            return true
        }
        let joined = logs.joined(separator: "\n").lowercased()
        let gpuMissingMarkers = [
            "0 physical",
            "no vulkan",
            "vk_error_incompatible_driver",
            "failed creating vulkan",
            "no metal device",
        ]
        if gpuMissingMarkers.contains(where: { joined.contains($0) }) {
            return true
        }
        if case .openFailed = report,
           ProcessInfo.processInfo.environment["CI"] != nil,
           joined.contains("vulkan") || joined.contains("macvk") {
            return true
        }
        return false
    }
}
