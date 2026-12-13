import AppKit
import QuartzCore

/// `CAMetalLayer` subclass guarding against transient `1×1` or invalid `drawableSize` values
/// emitted during MoltenVK swapchain setup or AppKit view reparenting.
final class SafeMetalLayer: CAMetalLayer {
    override var drawableSize: CGSize {
        get { super.drawableSize }
        set {
            guard newValue.width.isFinite, newValue.height.isFinite else {
                return
            }
            if newValue.width <= 1 || newValue.height <= 1 {
                if super.drawableSize.width > 1 && super.drawableSize.height > 1 {
                    return
                }
                let scale = contentsScale > 0 ? contentsScale : 1
                let fallback = CGSize(
                    width: (bounds.width * scale).rounded(),
                    height: (bounds.height * scale).rounded()
                )
                if fallback.width > 1 && fallback.height > 1 {
                    super.drawableSize = fallback
                }
                return
            }
            super.drawableSize = newValue
        }
    }

    override class func defaultAction(forKey event: String) -> (any CAAction)? {
        nil
    }
}

/// Persistent `NSView` owning the single `SafeMetalLayer` bound to `libmpv`'s `macvk` `wid`.
@MainActor
final class MetalVideoView: NSView {
    let metalLayer = SafeMetalLayer()
    private let blackOverlayLayer = CALayer()
    private var screenObserver: (any NSObjectProtocol)?

    /// Whether `libmpv` currently reports `vo-configured == true`; `false` covers the layer in black.
    var isShowingVideo = false {
        didSet {
            guard isShowingVideo != oldValue else { return }
            updateOverlayVisibility()
        }
    }

    /// Raw `CAMetalLayer` pointer passed as `libmpv`'s `wid` option.
    var windowID: Int64 {
        Int64(Int(bitPattern: Unmanaged.passUnretained(metalLayer).toOpaque()))
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        configureView()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    isolated deinit {
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
        }
    }

    override func makeBackingLayer() -> CALayer {
        let root = CALayer()
        root.backgroundColor = CGColor.black
        root.isOpaque = true
        return root
    }

    override func layout() {
        super.layout()
        syncLayerGeometry()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        syncLayerGeometry()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        syncLayerGeometry()
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
            self.screenObserver = nil
        }
        super.viewWillMove(toWindow: newWindow)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window {
            screenObserver = NotificationCenter.default.addObserver(
                forName: NSWindow.didChangeScreenNotification,
                object: window,
                queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.syncLayerGeometry()
                }
            }
        }
        syncLayerGeometry()
    }

    /// Reparents this view into `container` with edge constraints, preserving the underlying `SafeMetalLayer`.
    func embed(in container: NSView) {
        if superview !== container {
            removeFromSuperview()
            translatesAutoresizingMaskIntoConstraints = false
            container.addSubview(self)
            NSLayoutConstraint.activate([
                leadingAnchor.constraint(equalTo: container.leadingAnchor),
                trailingAnchor.constraint(equalTo: container.trailingAnchor),
                topAnchor.constraint(equalTo: container.topAnchor),
                bottomAnchor.constraint(equalTo: container.bottomAnchor),
            ])
        }
        container.layoutSubtreeIfNeeded()
        syncLayerGeometry()
    }

    private func configureView() {
        wantsLayer = true
        layerContentsRedrawPolicy = .never

        metalLayer.backgroundColor = CGColor.black
        metalLayer.isOpaque = true
        metalLayer.autoresizingMask = []

        blackOverlayLayer.backgroundColor = CGColor.black
        blackOverlayLayer.isOpaque = true
        blackOverlayLayer.zPosition = 1
        blackOverlayLayer.isHidden = isShowingVideo

        if let root = layer {
            root.addSublayer(metalLayer)
            root.addSublayer(blackOverlayLayer)
        }
        syncLayerGeometry()
    }

    private func updateOverlayVisibility() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        blackOverlayLayer.isHidden = isShowingVideo
        CATransaction.commit()
    }

    private func syncLayerGeometry() {
        let scale = max(window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 1.0, 1.0)
        let currentBounds = bounds

        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer?.contentsScale = scale
        metalLayer.frame = currentBounds
        metalLayer.contentsScale = scale
        let pixelWidth = (currentBounds.width * scale).rounded()
        let pixelHeight = (currentBounds.height * scale).rounded()
        if pixelWidth > 1 && pixelHeight > 1 {
            metalLayer.drawableSize = CGSize(width: pixelWidth, height: pixelHeight)
        }
        blackOverlayLayer.frame = currentBounds
        blackOverlayLayer.contentsScale = scale
        blackOverlayLayer.isHidden = isShowingVideo
        CATransaction.commit()
    }
}
