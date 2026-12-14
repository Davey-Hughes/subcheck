import AppKit
import Foundation
import SubcheckCore
import SwiftUI

private final class PopOutWindow: NSWindow {
    var shouldAllowKey: (() -> Bool)?
    var onPointerDown: (() -> Void)?

    override var canBecomeKey: Bool {
        shouldAllowKey?() ?? true
    }

    override func sendEvent(_ event: NSEvent) {
        if event.type == .leftMouseDown {
            onPointerDown?()
        }
        super.sendEvent(event)
    }
}

private final class NonHitTestingView: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}

/// Reparents the single shared `MetalVideoView` into a paired pop-out `NSWindow` and back.
@MainActor
final class PopOutVideoWindowController: NSWindowController, NSWindowDelegate {
    private static let defaultContentMinSize = CGSize(width: 420, height: 270)

    private let videoView: MetalVideoView
    private let geometryStore: WindowGeometryStore
    private let isEditing: @MainActor () -> Bool
    private let onPopIn: (@MainActor () -> Void)?
    private let windowTextSize: @MainActor () -> Double?

    private weak var mainWindow: NSWindow?
    private let rootView = ScanDropContainerView(frame: .zero)
    private let videoSlot = NSView(frame: .zero)
    private let overlaySlot = NonHitTestingView(frame: .zero)
    private let controlBarSlot = NSView(frame: .zero)
    private let dropOverlaySlot = NonHitTestingView(frame: .zero)
    private let dropOverlayHostingView: NSHostingView<ScanDropOverlayView>
    private var emptyBarHeightConstraint: NSLayoutConstraint!
    private var controlBarView: NSView?
    private var overlayView: NSView?
    private var suppressNextCloseCallback = false

    private(set) var isPoppedOut = false

    var isDropTargeted: Bool {
        rootView.dropHandler.isTargeted
    }

    internal var dropContainerView: ScanDropContainerView {
        rootView
    }

    init(
        videoView: MetalVideoView,
        geometryStore: WindowGeometryStore,
        isEditing: @escaping @MainActor () -> Bool = { false },
        controlBarView: NSView? = nil,
        overlayView: NSView? = nil,
        onPopIn: (@MainActor () -> Void)? = nil,
        canAcceptDrop: @escaping @MainActor () -> Bool = { false },
        windowTextSize: @escaping @MainActor () -> Double? = { nil },
        onPathsDropped: (@MainActor ([String]) -> Void)? = nil
    ) {
        self.videoView = videoView
        self.geometryStore = geometryStore
        self.isEditing = isEditing
        self.onPopIn = onPopIn
        self.windowTextSize = windowTextSize
        self.dropOverlayHostingView = Self.makeDropOverlayHostingView(windowTextSize: windowTextSize())

        let initialRect = NSRect(origin: .zero, size: WindowGeometryStore.defaultPopOutSize)
        let window = PopOutWindow(
            contentRect: initialRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = Self.windowTitle(episodeLabel: nil, isShowingVideo: false)
        window.isReleasedWhenClosed = false
        window.backgroundColor = .black
        window.contentMinSize = Self.defaultContentMinSize

        super.init(window: window)
        window.delegate = self
        window.shouldAllowKey = { [weak self] in
            !(self?.isEditing() ?? false)
        }
        window.onPointerDown = { [weak self] in
            self?.returnActivationIfEditing()
        }

        rootView.dropHandler.canAcceptDrop = canAcceptDrop
        rootView.dropHandler.onTargetedChange = { [weak self] targeted in
            self?.updateDropOverlay(targeted: targeted)
        }
        rootView.dropHandler.onDropPaths = { [weak self] paths in
            self?.mainWindow?.makeKeyAndOrderFront(nil)
            onPathsDropped?(paths)
        }

        configureLayout(in: window)
        if let controlBarView {
            setControlBarView(controlBarView)
        }
        if let overlayView {
            setOverlayView(overlayView)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    static func windowTitle(episodeLabel: String?, isShowingVideo: Bool) -> String {
        if isShowingVideo, let episodeLabel, !episodeLabel.isEmpty {
            return "\(episodeLabel) · subcheck"
        }
        return "subcheck"
    }

    func updateTitle(episodeLabel: String?, isShowingVideo: Bool) {
        window?.title = Self.windowTitle(episodeLabel: episodeLabel, isShowingVideo: isShowingVideo)
    }

    func setControlBarView(_ view: NSView?) {
        controlBarView?.removeFromSuperview()
        controlBarView = view

        if let view {
            emptyBarHeightConstraint.isActive = false
            view.translatesAutoresizingMaskIntoConstraints = false
            controlBarSlot.addSubview(view)
            NSLayoutConstraint.activate([
                view.leadingAnchor.constraint(equalTo: controlBarSlot.leadingAnchor),
                view.trailingAnchor.constraint(equalTo: controlBarSlot.trailingAnchor),
                view.topAnchor.constraint(equalTo: controlBarSlot.topAnchor),
                view.bottomAnchor.constraint(equalTo: controlBarSlot.bottomAnchor),
            ])
        } else {
            emptyBarHeightConstraint.isActive = true
        }
        updateMinimumSize()
    }

    func setOverlayView(_ view: NSView?) {
        overlayView?.removeFromSuperview()
        overlayView = view

        guard let view else { return }
        view.translatesAutoresizingMaskIntoConstraints = false
        overlaySlot.addSubview(view)
        NSLayoutConstraint.activate([
            view.leadingAnchor.constraint(equalTo: overlaySlot.leadingAnchor),
            view.trailingAnchor.constraint(equalTo: overlaySlot.trailingAnchor),
            view.topAnchor.constraint(equalTo: overlaySlot.topAnchor),
            view.bottomAnchor.constraint(equalTo: overlaySlot.bottomAnchor),
        ])
    }

    func updateMinimumSize(minWidth: CGFloat? = nil, minBarHeight: CGFloat? = nil) {
        guard let window else { return }
        let width = max(minWidth ?? Self.defaultContentMinSize.width, 320)
        let barHeight = minBarHeight ?? controlBarView?.fittingSize.height ?? 0
        let videoHeight = (width * 9.0 / 16.0).rounded(.up)
        window.contentMinSize = CGSize(width: width.rounded(.up), height: videoHeight + barHeight)
    }

    /// Shows the pop-out window and reparents `MetalVideoView` into it without interrupting `libmpv`.
    func popOut(from mainWindow: NSWindow?) {
        guard let window else { return }
        self.mainWindow = mainWindow

        if isPoppedOut {
            focusAfterPopOut()
            return
        }

        let minFrameSize = window.frameRect(
            forContentRect: NSRect(origin: .zero, size: window.contentMinSize)
        ).size
        let restoredFrame = geometryStore.restoreFrame(
            for: .video,
            defaultSize: WindowGeometryStore.defaultPopOutSize,
            minimumSize: minFrameSize,
            mainFrame: mainWindow?.frame
        )
        window.setFrame(restoredFrame, display: false)
        isPoppedOut = true
        videoView.embed(in: videoSlot)

        if let mainWindow, window.parent !== mainWindow {
            mainWindow.addChildWindow(window, ordered: .above)
        }
        focusAfterPopOut()
    }

    /// Persists geometry, hides the pop-out window, and invokes `onPopIn` to re-embed `MetalVideoView`.
    func popIn() {
        guard isPoppedOut else { return }
        rootView.dropHandler.draggingExited(nil)
        if let window {
            if !window.isMiniaturized {
                geometryStore.saveFrame(window.frame, for: .video)
            }
            window.parent?.removeChildWindow(window)
            suppressNextCloseCallback = true
            window.orderOut(nil)
            suppressNextCloseCallback = false
        }
        isPoppedOut = false
        onPopIn?()
        if let mainWindow, mainWindow.isVisible {
            mainWindow.makeKeyAndOrderFront(nil)
        }
    }

    /// Hides the pop-out window unconditionally during fatal error or app termination.
    func hideWindow() {
        rootView.dropHandler.draggingExited(nil)
        guard let window else { return }
        if isPoppedOut, !window.isMiniaturized {
            geometryStore.saveFrame(window.frame, for: .video)
        }
        window.parent?.removeChildWindow(window)
        suppressNextCloseCallback = true
        window.orderOut(nil)
        suppressNextCloseCallback = false
        isPoppedOut = false
    }

    /// Returns key window focus to `mainWindow` whenever inline editing is active.
    func returnActivationIfEditing() {
        guard isPoppedOut, isEditing(), let mainWindow, mainWindow.isVisible else {
            return
        }
        mainWindow.makeKeyAndOrderFront(nil)
    }

    // MARK: - NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if suppressNextCloseCallback {
            return true
        }
        popIn()
        return false
    }

    func windowDidBecomeKey(_ notification: Notification) {
        if isPoppedOut, isEditing() {
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated {
                    self?.returnActivationIfEditing()
                }
            }
        }
    }

    func windowDidResize(_ notification: Notification) {
        persistFrameIfVisible()
    }

    func windowDidMove(_ notification: Notification) {
        persistFrameIfVisible()
    }

    // MARK: - Private Helpers

    private func configureLayout(in window: NSWindow) {
        rootView.wantsLayer = true
        rootView.layer?.backgroundColor = CGColor.black

        videoSlot.wantsLayer = true
        videoSlot.layer?.backgroundColor = CGColor.black
        videoSlot.translatesAutoresizingMaskIntoConstraints = false

        overlaySlot.wantsLayer = true
        overlaySlot.translatesAutoresizingMaskIntoConstraints = false

        controlBarSlot.translatesAutoresizingMaskIntoConstraints = false

        dropOverlaySlot.wantsLayer = true
        dropOverlaySlot.translatesAutoresizingMaskIntoConstraints = false
        dropOverlaySlot.isHidden = true

        dropOverlayHostingView.translatesAutoresizingMaskIntoConstraints = false
        dropOverlaySlot.addSubview(dropOverlayHostingView)

        rootView.addSubview(videoSlot)
        rootView.addSubview(overlaySlot)
        rootView.addSubview(controlBarSlot)
        rootView.addSubview(dropOverlaySlot)

        emptyBarHeightConstraint = controlBarSlot.heightAnchor.constraint(equalToConstant: 0)
        NSLayoutConstraint.activate([
            videoSlot.leadingAnchor.constraint(equalTo: rootView.leadingAnchor),
            videoSlot.trailingAnchor.constraint(equalTo: rootView.trailingAnchor),
            videoSlot.topAnchor.constraint(equalTo: rootView.topAnchor),
            videoSlot.bottomAnchor.constraint(equalTo: controlBarSlot.topAnchor),

            overlaySlot.leadingAnchor.constraint(equalTo: videoSlot.leadingAnchor),
            overlaySlot.trailingAnchor.constraint(equalTo: videoSlot.trailingAnchor),
            overlaySlot.topAnchor.constraint(equalTo: videoSlot.topAnchor),
            overlaySlot.bottomAnchor.constraint(equalTo: videoSlot.bottomAnchor),

            controlBarSlot.leadingAnchor.constraint(equalTo: rootView.leadingAnchor),
            controlBarSlot.trailingAnchor.constraint(equalTo: rootView.trailingAnchor),
            controlBarSlot.bottomAnchor.constraint(equalTo: rootView.bottomAnchor),
            emptyBarHeightConstraint,

            dropOverlaySlot.leadingAnchor.constraint(equalTo: rootView.leadingAnchor),
            dropOverlaySlot.trailingAnchor.constraint(equalTo: rootView.trailingAnchor),
            dropOverlaySlot.topAnchor.constraint(equalTo: rootView.topAnchor),
            dropOverlaySlot.bottomAnchor.constraint(equalTo: rootView.bottomAnchor),

            dropOverlayHostingView.leadingAnchor.constraint(equalTo: dropOverlaySlot.leadingAnchor),
            dropOverlayHostingView.trailingAnchor.constraint(equalTo: dropOverlaySlot.trailingAnchor),
            dropOverlayHostingView.topAnchor.constraint(equalTo: dropOverlaySlot.topAnchor),
            dropOverlayHostingView.bottomAnchor.constraint(equalTo: dropOverlaySlot.bottomAnchor),
        ])

        window.contentView = rootView
    }

    private func updateDropOverlay(targeted: Bool) {
        if targeted {
            dropOverlayHostingView.rootView = ScanDropOverlayView(windowTextSize: windowTextSize())
        }
        dropOverlaySlot.isHidden = !targeted
    }

    private static func makeDropOverlayHostingView(windowTextSize: Double?) -> NSHostingView<ScanDropOverlayView> {
        let hostingView = NSHostingView(rootView: ScanDropOverlayView(windowTextSize: windowTextSize))
        hostingView.sizingOptions = []
        hostingView.wantsLayer = true
        hostingView.layer?.backgroundColor = NSColor.clear.cgColor
        hostingView.setContentHuggingPriority(.defaultLow, for: .horizontal)
        hostingView.setContentHuggingPriority(.defaultLow, for: .vertical)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        return hostingView
    }

    private func focusAfterPopOut() {
        guard let window else { return }
        if isEditing() {
            window.orderFront(nil)
            returnActivationIfEditing()
        } else {
            window.makeKeyAndOrderFront(nil)
        }
    }

    private func persistFrameIfVisible() {
        guard isPoppedOut, let window, window.isVisible, !window.isMiniaturized else { return }
        geometryStore.saveFrame(window.frame, for: .video)
    }
}
