import AppKit
import Foundation
import Observation
import SubcheckCore
import SwiftUI

/// Pure title-formatting helpers shared between tool report jump requests and `ToolVideoWindowController`.
enum ToolVideoFormatting {
    static func title(for row: ToolReportRow) -> String {
        row.trackName.isEmpty
            ? "\(row.label) · Track \(row.trackId ?? 0)"
            : "\(row.label) · Track \(row.trackId ?? 0) (\(row.trackName))"
    }

    static func windowTitle(for titleText: String) -> String {
        titleText.isEmpty ? "Video Preview · subcheck" : "\(titleText) · subcheck"
    }
}

/// Local keyboard shortcuts handled by `ToolVideoWindow` while key.
enum ToolVideoKeyAction: Equatable, Sendable {
    case togglePlayPause
    case seekBack5
    case seekForward5
    case seekBack1
    case seekForward1
    case previousFrame
    case nextFrame
    case close
}

/// Non-modal video preview `NSWindow` routing local playback and close shortcuts outside text fields, sheets, and open menus.
final class ToolVideoWindow: NSWindow {
    var hasFile: @MainActor () -> Bool = { false }
    var onKeyAction: @MainActor (ToolVideoKeyAction) -> Bool = { _ in false }

    private let menuTracker = OpenMenuTracker()

    isolated deinit {
        menuTracker.stop()
    }

    var isMenuOpen: Bool {
        menuTracker.isMenuOpen
    }

    /// Classifies unmodified `keyDown` events for Tools Video Preview; `Escape` still closes when `!hasFile`.
    static func action(
        for event: NSEvent,
        isEditingText: Bool,
        hasSheet: Bool,
        isMenuOpen: Bool,
        hasFile: Bool
    ) -> ToolVideoKeyAction? {
        guard event.type == .keyDown,
              !isEditingText,
              !hasSheet,
              !isMenuOpen
        else {
            return nil
        }

        let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
        guard mods.isEmpty else {
            return nil
        }

        let chars = event.charactersIgnoringModifiers ?? ""
        let scalar = chars.unicodeScalars.first?.value

        if event.keyCode == 53 || chars == "\u{1B}" {
            return .close
        }

        guard hasFile else {
            return nil
        }

        if event.keyCode == 49 || chars == " " {
            return .togglePlayPause
        }
        if event.keyCode == 123 || scalar == UInt32(NSLeftArrowFunctionKey) {
            return .seekBack5
        }
        if event.keyCode == 124 || scalar == UInt32(NSRightArrowFunctionKey) {
            return .seekForward5
        }

        switch chars {
        case ",":
            return .seekBack1
        case ".":
            return .seekForward1
        case "[":
            return .previousFrame
        case "]":
            return .nextFrame
        default:
            return nil
        }
    }

    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown {
            let responder = firstResponder
            let isEditingText = (responder is NSText) || (responder is NSTextField)
            let hasSheet = (attachedSheet != nil) || (sheetParent != nil) || (NSApp.modalWindow != nil)
            if let action = Self.action(
                for: event,
                isEditingText: isEditingText,
                hasSheet: hasSheet,
                isMenuOpen: isMenuOpen,
                hasFile: hasFile()
            ), onKeyAction(action) {
                return
            }
        }
        super.sendEvent(event)
    }
}

/// Non-hit-testing status overlays hosted above `videoSlot` inside `ToolVideoWindowController`.
struct ToolVideoOverlayView: View {
    let bridge: ToolVideoBridge
    let settings: AppSettings

    @MainActor
    static func makeHostingView(
        bridge: ToolVideoBridge,
        settings: AppSettings
    ) -> NSView {
        let hostingView = NonHitTestingOverlayHostingView(
            rootView: ToolVideoOverlayView(bridge: bridge, settings: settings)
        )
        hostingView.sizingOptions = []
        hostingView.wantsLayer = true
        hostingView.layer?.backgroundColor = NSColor.clear.cgColor
        hostingView.setContentHuggingPriority(.defaultLow, for: .horizontal)
        hostingView.setContentHuggingPriority(.defaultLow, for: .vertical)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        return hostingView
    }

    var body: some View {
        let palette = PaletteColors.adaptive(for: settings.palette)

        ZStack {
            if bridge.showing {
                playStatePill
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                    .padding(8)
                    .allowsHitTesting(false)
            }

            if bridge.videoLoading {
                loadingOverlay
                    .allowsHitTesting(false)
            }

            if !bridge.errorText.isEmpty {
                errorBanner(text: bridge.errorText, errorColor: palette.error)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                    .padding(8)
                    .allowsHitTesting(false)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .allowsHitTesting(false)
    }

    private var playStatePill: some View {
        let isPaused = bridge.showsPlay
        return ZStack {
            RoundedRectangle(cornerRadius: 4)
                .fill(Color.black.opacity(0.55))

            Image(systemName: isPaused ? "pause.fill" : "play.fill")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: 28, height: 28)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(isPaused ? "Paused" : "Playing")
    }

    private var loadingOverlay: some View {
        ProgressView()
            .progressViewStyle(.circular)
            .controlSize(.regular)
            .padding(8)
            .background(
                RoundedRectangle(cornerRadius: 6)
                    .fill(Color(nsColor: .windowBackgroundColor).opacity(0.85))
            )
            .accessibilityLabel("Loading video")
    }

    private func errorBanner(text: String, errorColor: Color) -> some View {
        Text(text)
            .font(FindingRowFormatting.font(size: settings.windowTextSize))
            .foregroundStyle(errorColor)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: 4)
                    .fill(Color(nsColor: .windowBackgroundColor).opacity(0.92))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 4)
                    .stroke(errorColor, lineWidth: 1)
            )
    }
}

/// Adaptive bottom transport bar hosted in `WrappingHostingView` inside `ToolVideoWindowController`.
struct ToolVideoTransportBarView: View {
    let bridge: ToolVideoBridge
    let settings: AppSettings

    private static let emptyClockDashes = "‒:‒‒:‒‒.‒‒‒"

    @MainActor
    static func makeHostingView(
        bridge: ToolVideoBridge,
        settings: AppSettings
    ) -> NSView {
        WrappingHostingView(
            rootView: ToolVideoTransportBarView(
                bridge: bridge,
                settings: settings
            )
        )
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let barFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let metrics = ControlBarMetrics.measure(
            windowTextSize: settings.windowTextSize,
            isPoppedOut: false,
            embedded: false
        )
        let clockText = bridge.clockText
        let hasClock = !clockText.isEmpty

        VStack(spacing: 0) {
            Divider()

            FlowGroupsLayout(spacing: ControlBarMetrics.groupSpacing) {
                HStack(spacing: ControlBarMetrics.clockLeadingGap) {
                    Button {
                        bridge.togglePlayPause()
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: bridge.showsPlay ? "play.fill" : "pause.fill")
                                .font(.system(size: max(8.0, pointSize * 0.82), weight: .semibold))
                                .frame(
                                    width: ceil(pointSize * ControlBarMetrics.playPauseSymbolReserveFactor),
                                    alignment: .center
                                )

                            Text(bridge.showsPlay ? "Play" : "Pause")
                                .font(barFont)
                                .lineLimit(1)
                                .frame(width: metrics.playWordWidth, alignment: .leading)
                        }
                    }
                    .buttonStyle(ControlBarButtonStyle())
                    .disabled(!bridge.hasFile)
                    .focusable(false)
                    .accessibilityLabel("Play/Pause")
                    .accessibilityValue(bridge.showsPlay ? "Play" : "Pause")

                    Text(hasClock ? clockText : Self.emptyClockDashes)
                        .font(barFont.monospacedDigit())
                        .opacity(hasClock ? 1.0 : 0.7)
                        .lineLimit(1)
                        .frame(width: metrics.clockWidth, alignment: .leading)
                        .accessibilityLabel(
                            hasClock
                                ? clockText
                                : (bridge.player.isOpening ? "Opening video" : "No video")
                        )
                }
                .fixedSize()

                HStack(spacing: ControlBarMetrics.buttonSpacing) {
                    Button("−5 s") {
                        bridge.seek(by: -5)
                    }
                    .font(barFont)
                    .buttonStyle(ControlBarButtonStyle())
                    .disabled(!bridge.hasFile)
                    .focusable(false)
                    .accessibilityLabel("Back 5 s")

                    Button("‹ Frame") {
                        bridge.stepFrame(-1)
                    }
                    .font(barFont)
                    .buttonStyle(ControlBarButtonStyle())
                    .disabled(!bridge.hasFile)
                    .focusable(false)
                    .accessibilityLabel("Previous Frame")

                    Button("Frame ›") {
                        bridge.stepFrame(1)
                    }
                    .font(barFont)
                    .buttonStyle(ControlBarButtonStyle())
                    .disabled(!bridge.hasFile)
                    .focusable(false)
                    .accessibilityLabel("Next Frame")

                    Button("+5 s") {
                        bridge.seek(by: 5)
                    }
                    .font(barFont)
                    .buttonStyle(ControlBarButtonStyle())
                    .disabled(!bridge.hasFile)
                    .focusable(false)
                    .accessibilityLabel("Forward 5 s")
                }
                .fixedSize()

                if bridge.audioChoices.count > 1 {
                    let selectedAid = bridge.currentAid ?? bridge.audioChoices.first?.aid ?? 0
                    HStack(spacing: 6) {
                        Text("Audio:")
                            .font(barFont)
                            .fixedSize()

                        Picker(
                            "Audio track",
                            selection: Binding(
                                get: { selectedAid },
                                set: { newAid in
                                    bridge.selectAudioTrack(newAid)
                                }
                            )
                        ) {
                            ForEach(bridge.audioChoices) { choice in
                                Text(choice.label)
                                    .font(barFont)
                                    .tag(choice.aid)
                            }
                        }
                        .font(barFont)
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .disabled(!bridge.hasFile)
                        .focusable(false)
                        .frame(maxWidth: 260)
                        .accessibilityLabel("Audio track")
                    }
                    .fixedSize()
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .windowBackgroundColor))
        }
    }
}

/// Dedicated non-modal Tools Video Preview window lazily creating its `MetalVideoView` and `MpvBackend` on first open.
@MainActor
final class ToolVideoWindowController: NSWindowController, NSWindowDelegate {
    static let minimumContentSize = CGSize(width: 480, height: 320)

    let bridge: ToolVideoBridge

    private let settings: AppSettings
    private let geometryStore: WindowGeometryStore
    private let makeBackend: @MainActor (MetalVideoView) -> any MpvBackend
    private let shutdownBackend: @MainActor (any MpvBackend) -> Void

    private let rootView = NSView(frame: .zero)
    private let videoSlot = NSView(frame: .zero)
    private let overlaySlot = NonHitTestingView(frame: .zero)
    private let transportBarSlot = NSView(frame: .zero)
    private let overlayHostingView: NSView
    private let transportBarHostingView: NSView

    private(set) var hasInitializedPlayer = false
    private(set) var metalVideoView: MetalVideoView?
    private var backend: (any MpvBackend)?
    private var suppressGeometrySave = false
    private var isShutDown = false

    var isKeyWindow: Bool {
        window?.isKeyWindow ?? false
    }

    var isVisible: Bool {
        window?.isVisible ?? false
    }

    init(
        bridge: ToolVideoBridge,
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        makeBackend: @escaping @MainActor (MetalVideoView) -> any MpvBackend = { LibMpvBackend(videoView: $0) },
        shutdownBackend: @escaping @MainActor (any MpvBackend) -> Void = { ($0 as? LibMpvBackend)?.shutdown() }
    ) {
        self.bridge = bridge
        self.settings = settings
        self.geometryStore = geometryStore
        self.makeBackend = makeBackend
        self.shutdownBackend = shutdownBackend
        self.overlayHostingView = ToolVideoOverlayView.makeHostingView(bridge: bridge, settings: settings)
        self.transportBarHostingView = ToolVideoTransportBarView.makeHostingView(bridge: bridge, settings: settings)

        let initialRect = NSRect(origin: .zero, size: WindowGeometryStore.defaultToolVideoSize)
        let window = ToolVideoWindow(
            contentRect: initialRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = ToolVideoFormatting.windowTitle(for: bridge.titleText)
        window.isReleasedWhenClosed = false
        window.backgroundColor = .black
        window.contentMinSize = Self.minimumContentSize

        super.init(window: window)
        window.delegate = self
        window.hasFile = { [weak bridge] in
            bridge?.hasFile ?? false
        }
        window.onKeyAction = { [weak self] action in
            self?.handleKeyAction(action) ?? false
        }

        configureLayout(in: window)
        observeTitle()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    isolated deinit {
        shutdown()
    }

    /// Lazily initializes video rendering on first use, opens `request`, restores saved frame, and focuses the window.
    func openPreview(_ request: ToolVideoRequest, relativeTo mainWindow: NSWindow? = nil) {
        guard !isShutDown, let window else {
            return
        }
        if !window.isVisible {
            suppressGeometrySave = true
            let minFrameSize = window.frameRect(
                forContentRect: NSRect(origin: .zero, size: Self.minimumContentSize)
            ).size
            let restored = geometryStore.restoreFrame(
                for: .toolVideo,
                defaultSize: WindowGeometryStore.defaultToolVideoSize,
                minimumSize: minFrameSize,
                mainFrame: mainWindow?.frame
            )
            window.setFrame(restored, display: true)
            suppressGeometrySave = false
        }
        window.layoutIfNeeded()
        ensurePlayerInitialized()
        bridge.openPreview(request)
        syncWindowTitle()
        if window.isMiniaturized {
            window.deminiaturize(nil)
        }
        window.makeKeyAndOrderFront(nil)
        window.layoutIfNeeded()
        NSApp.activate()
    }

    /// Triggers standard window close (`⌘W` / `Esc`), stopping playback and hiding the window.
    func performCloseWindow() {
        window?.performClose(nil)
    }

    /// Saves frame if visible, stops preview playback if active/open, and hides the window without quitting.
    func closeTool() {
        saveFrameIfVisible()
        if isVisible || bridge.hasFile {
            bridge.closePreview()
        }
        guard let window else {
            return
        }
        suppressGeometrySave = true
        window.orderOut(nil)
        suppressGeometrySave = false
    }

    /// Releases the dedicated tool player ahead of hung-mount `endWindows(...)` teardown.
    func releasePlayer() {
        bridge.release()
    }

    /// Stops title observation, releases the bridge/player, and tears down any lazily created backend.
    func shutdown() {
        guard !isShutDown else {
            return
        }
        isShutDown = true
        bridge.release()
        if let backend {
            self.backend = nil
            shutdownBackend(backend)
        }
        metalVideoView?.removeFromSuperview()
        metalVideoView = nil
    }

    /// Persists the window frame under `.toolVideo` when visible and not miniaturized.
    func saveFrameIfVisible() {
        guard !suppressGeometrySave,
              let window,
              window.isVisible,
              !window.isMiniaturized
        else {
            return
        }
        geometryStore.saveFrame(window.frame, for: .toolVideo)
    }

    // MARK: - NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        saveFrameIfVisible()
        bridge.closePreview()
        suppressGeometrySave = true
        sender.orderOut(nil)
        suppressGeometrySave = false
        return false
    }

    func windowDidResize(_ notification: Notification) {
        saveFrameIfVisible()
    }

    func windowDidMove(_ notification: Notification) {
        saveFrameIfVisible()
    }

    // MARK: - Private Helpers

    private func ensurePlayerInitialized() {
        guard !hasInitializedPlayer else {
            return
        }
        let view = MetalVideoView(frame: videoSlot.bounds)
        view.embed(in: videoSlot)
        let createdBackend = makeBackend(view)
        bridge.player.attach(createdBackend)
        metalVideoView = view
        backend = createdBackend
        hasInitializedPlayer = true
    }

    private func observeTitle() {
        guard !isShutDown else {
            return
        }
        let currentTitle = withObservationTracking {
            bridge.titleText
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.isShutDown else {
                    return
                }
                self.syncWindowTitle()
                self.observeTitle()
            }
        }
        let nextTitle = ToolVideoFormatting.windowTitle(for: currentTitle)
        if window?.title != nextTitle {
            window?.title = nextTitle
        }
    }

    private func syncWindowTitle() {
        let nextTitle = ToolVideoFormatting.windowTitle(for: bridge.titleText)
        if window?.title != nextTitle {
            window?.title = nextTitle
        }
    }

    private func handleKeyAction(_ action: ToolVideoKeyAction) -> Bool {
        switch action {
        case .togglePlayPause:
            guard bridge.hasFile else { return false }
            bridge.togglePlayPause()
            return true
        case .seekBack5:
            guard bridge.hasFile else { return false }
            bridge.seek(by: -5)
            return true
        case .seekForward5:
            guard bridge.hasFile else { return false }
            bridge.seek(by: 5)
            return true
        case .seekBack1:
            guard bridge.hasFile else { return false }
            bridge.seek(by: -1)
            return true
        case .seekForward1:
            guard bridge.hasFile else { return false }
            bridge.seek(by: 1)
            return true
        case .previousFrame:
            guard bridge.hasFile else { return false }
            bridge.stepFrame(-1)
            return true
        case .nextFrame:
            guard bridge.hasFile else { return false }
            bridge.stepFrame(1)
            return true
        case .close:
            performCloseWindow()
            return true
        }
    }

    private func configureLayout(in window: NSWindow) {
        rootView.wantsLayer = true
        rootView.layer?.backgroundColor = CGColor.black

        videoSlot.wantsLayer = true
        videoSlot.layer?.backgroundColor = CGColor.black
        videoSlot.translatesAutoresizingMaskIntoConstraints = false

        overlaySlot.wantsLayer = true
        overlaySlot.translatesAutoresizingMaskIntoConstraints = false

        transportBarSlot.translatesAutoresizingMaskIntoConstraints = false

        overlayHostingView.translatesAutoresizingMaskIntoConstraints = false
        overlaySlot.addSubview(overlayHostingView)

        transportBarHostingView.translatesAutoresizingMaskIntoConstraints = false
        transportBarSlot.addSubview(transportBarHostingView)

        rootView.addSubview(videoSlot)
        rootView.addSubview(overlaySlot)
        rootView.addSubview(transportBarSlot)

        NSLayoutConstraint.activate([
            videoSlot.leadingAnchor.constraint(equalTo: rootView.leadingAnchor),
            videoSlot.trailingAnchor.constraint(equalTo: rootView.trailingAnchor),
            videoSlot.topAnchor.constraint(equalTo: rootView.topAnchor),
            videoSlot.bottomAnchor.constraint(equalTo: transportBarSlot.topAnchor),

            overlaySlot.leadingAnchor.constraint(equalTo: videoSlot.leadingAnchor),
            overlaySlot.trailingAnchor.constraint(equalTo: videoSlot.trailingAnchor),
            overlaySlot.topAnchor.constraint(equalTo: videoSlot.topAnchor),
            overlaySlot.bottomAnchor.constraint(equalTo: videoSlot.bottomAnchor),

            overlayHostingView.leadingAnchor.constraint(equalTo: overlaySlot.leadingAnchor),
            overlayHostingView.trailingAnchor.constraint(equalTo: overlaySlot.trailingAnchor),
            overlayHostingView.topAnchor.constraint(equalTo: overlaySlot.topAnchor),
            overlayHostingView.bottomAnchor.constraint(equalTo: overlaySlot.bottomAnchor),

            transportBarSlot.leadingAnchor.constraint(equalTo: rootView.leadingAnchor),
            transportBarSlot.trailingAnchor.constraint(equalTo: rootView.trailingAnchor),
            transportBarSlot.bottomAnchor.constraint(equalTo: rootView.bottomAnchor),

            transportBarHostingView.leadingAnchor.constraint(equalTo: transportBarSlot.leadingAnchor),
            transportBarHostingView.trailingAnchor.constraint(equalTo: transportBarSlot.trailingAnchor),
            transportBarHostingView.topAnchor.constraint(equalTo: transportBarSlot.topAnchor),
            transportBarHostingView.bottomAnchor.constraint(equalTo: transportBarSlot.bottomAnchor),
        ])

        window.contentView = rootView
    }
}
