import AppKit
import SubcheckCore
import SwiftUI

/// Coordinates AppKit drag-and-drop validation, hover targeting state, and path delivery for scan targets.
@MainActor
final class ScanDropHandler {
    var canAcceptDrop: @MainActor () -> Bool
    var onTargetedChange: @MainActor (Bool) -> Void
    var onDropPaths: @MainActor ([String]) -> Void

    private(set) var isTargeted: Bool = false
    private var cachedDragValidation: (sequenceNumber: Int, hasValidPaths: Bool)?

    init(
        canAcceptDrop: @escaping @MainActor () -> Bool = { false },
        onTargetedChange: @escaping @MainActor (Bool) -> Void = { _ in },
        onDropPaths: @escaping @MainActor ([String]) -> Void = { _ in }
    ) {
        self.canAcceptDrop = canAcceptDrop
        self.onTargetedChange = onTargetedChange
        self.onDropPaths = onDropPaths
    }

    static func fileURLs(from sender: any NSDraggingInfo) -> [URL] {
        sender.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
    }

    func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        cachedDragValidation = nil
        return evaluateHover(sender)
    }

    func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        evaluateHover(sender)
    }

    func draggingExited(_ sender: (any NSDraggingInfo)?) {
        cachedDragValidation = nil
        setTargeted(false)
    }

    func draggingEnded(_ sender: any NSDraggingInfo) {
        cachedDragValidation = nil
        setTargeted(false)
    }

    func prepareForDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        let acceptable = !droppablePaths(from: sender).isEmpty
        if !acceptable {
            setTargeted(false)
        }
        return acceptable
    }

    func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        cachedDragValidation = nil
        let paths = droppablePaths(from: sender)
        setTargeted(false)
        guard !paths.isEmpty else {
            return false
        }
        onDropPaths(paths)
        return true
    }

    private func evaluateHover(_ sender: any NSDraggingInfo) -> NSDragOperation {
        guard canAcceptDrop() else {
            setTargeted(false)
            return []
        }
        if hasValidPaths(for: sender) {
            setTargeted(true)
            return .copy
        }
        setTargeted(false)
        return []
    }

    private func hasValidPaths(for sender: any NSDraggingInfo) -> Bool {
        let sequenceNumber = sender.draggingSequenceNumber
        if let cachedDragValidation, cachedDragValidation.sequenceNumber == sequenceNumber {
            return cachedDragValidation.hasValidPaths
        }
        let hasValid = !SessionBridge.filterDroppableScanPaths(Self.fileURLs(from: sender)).isEmpty
        cachedDragValidation = (sequenceNumber: sequenceNumber, hasValidPaths: hasValid)
        return hasValid
    }

    private func droppablePaths(from sender: any NSDraggingInfo) -> [String] {
        guard canAcceptDrop() else {
            return []
        }
        return SessionBridge.filterDroppableScanPaths(Self.fileURLs(from: sender))
    }

    private func setTargeted(_ next: Bool) {
        guard next != isTargeted else {
            return
        }
        isTargeted = next
        onTargetedChange(next)
    }
}

/// `NSWindow` subclass accepting dragged folders and `.mkv` files via `ScanDropHandler`.
@MainActor
final class ScanDropWindow: NSWindow, NSDraggingDestination {
    let dropHandler = ScanDropHandler()

    override init(
        contentRect: NSRect,
        styleMask style: NSWindow.StyleMask,
        backing backingStoreType: NSWindow.BackingStoreType,
        defer flag: Bool
    ) {
        super.init(
            contentRect: contentRect,
            styleMask: style,
            backing: backingStoreType,
            defer: flag
        )
        registerForDraggedTypes([.fileURL])
    }

    func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        dropHandler.draggingEntered(sender)
    }

    func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        dropHandler.draggingUpdated(sender)
    }

    func draggingExited(_ sender: (any NSDraggingInfo)?) {
        dropHandler.draggingExited(sender)
    }

    func draggingEnded(_ sender: any NSDraggingInfo) {
        dropHandler.draggingEnded(sender)
    }

    func prepareForDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        dropHandler.prepareForDragOperation(sender)
    }

    func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        dropHandler.performDragOperation(sender)
    }
}

/// `NSView` container accepting dragged folders and `.mkv` files via `ScanDropHandler`.
@MainActor
final class ScanDropContainerView: NSView {
    let dropHandler = ScanDropHandler()
    var intrinsicContentSizeProvider: (() -> NSSize)?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        registerForDraggedTypes([.fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    override var intrinsicContentSize: NSSize {
        intrinsicContentSizeProvider?() ?? super.intrinsicContentSize
    }

    override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        dropHandler.draggingEntered(sender)
    }

    override func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        dropHandler.draggingUpdated(sender)
    }

    override func draggingExited(_ sender: (any NSDraggingInfo)?) {
        dropHandler.draggingExited(sender)
    }

    override func draggingEnded(_ sender: any NSDraggingInfo) {
        dropHandler.draggingEnded(sender)
    }

    override func prepareForDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        dropHandler.prepareForDragOperation(sender)
    }

    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        dropHandler.performDragOperation(sender)
    }
}

/// Hosts SwiftUI content inside a `ScanDropContainerView` while tracking dynamic intrinsic sizing.
struct ScanDropHost<Content: View>: View {
    let canAcceptDrop: @MainActor () -> Bool
    let onTargetedChange: @MainActor (Bool) -> Void
    let onDropPaths: @MainActor ([String]) -> Void
    @ViewBuilder let content: () -> Content

    @SwiftUI.State private var contentSize: CGSize = .zero

    init(
        canAcceptDrop: @escaping @MainActor () -> Bool,
        onTargetedChange: @escaping @MainActor (Bool) -> Void,
        onDropPaths: @escaping @MainActor ([String]) -> Void,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.canAcceptDrop = canAcceptDrop
        self.onTargetedChange = onTargetedChange
        self.onDropPaths = onDropPaths
        self.content = content
    }

    var body: some View {
        ScanDropRepresentable(
            canAcceptDrop: canAcceptDrop,
            onTargetedChange: onTargetedChange,
            onDropPaths: onDropPaths,
            contentSize: contentSize
        ) {
            content()
                .onGeometryChange(for: CGSize.self) { proxy in
                    proxy.size
                } action: { newSize in
                    if abs(newSize.width - contentSize.width) > 0.5
                        || abs(newSize.height - contentSize.height) > 0.5
                    {
                        contentSize = newSize
                    }
                }
        }
    }
}

private struct ScanDropRepresentable<Content: View>: NSViewRepresentable {
    let canAcceptDrop: @MainActor () -> Bool
    let onTargetedChange: @MainActor (Bool) -> Void
    let onDropPaths: @MainActor ([String]) -> Void
    let contentSize: CGSize
    @ViewBuilder let content: () -> Content

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> ScanDropContainerView {
        let container = ScanDropContainerView(frame: .zero)
        let hostingController = NSHostingController(rootView: content())
        hostingController.sizingOptions = []

        let hostedView = hostingController.view
        hostedView.translatesAutoresizingMaskIntoConstraints = false
        hostedView.setContentHuggingPriority(.defaultLow, for: .horizontal)
        hostedView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        hostedView.setContentHuggingPriority(.defaultLow, for: .vertical)
        hostedView.setContentCompressionResistancePriority(.defaultLow, for: .vertical)

        container.addSubview(hostedView)
        NSLayoutConstraint.activate([
            hostedView.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            hostedView.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            hostedView.topAnchor.constraint(equalTo: container.topAnchor),
            hostedView.bottomAnchor.constraint(equalTo: container.bottomAnchor),
        ])

        container.setContentHuggingPriority(.defaultLow, for: .horizontal)
        container.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        container.setContentHuggingPriority(.defaultLow, for: .vertical)
        container.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        container.intrinsicContentSizeProvider = { [weak hostingController] in
            guard let hostingController else {
                return NSSize(width: NSView.noIntrinsicMetric, height: NSView.noIntrinsicMetric)
            }
            let fitted = hostingController.sizeThatFits(
                in: CGSize(
                    width: CGFloat.greatestFiniteMagnitude,
                    height: CGFloat.greatestFiniteMagnitude
                )
            )
            return NSSize(
                width: fitted.width > 1_000_000 || !fitted.width.isFinite
                    ? NSView.noIntrinsicMetric
                    : ceil(fitted.width),
                height: fitted.height > 1_000_000 || !fitted.height.isFinite
                    ? NSView.noIntrinsicMetric
                    : ceil(fitted.height)
            )
        }

        context.coordinator.hostingController = hostingController
        context.coordinator.lastContentSize = contentSize
        wireDropHandler(on: container)
        return container
    }

    func updateNSView(_ nsView: ScanDropContainerView, context: Context) {
        context.coordinator.hostingController?.rootView = content()
        wireDropHandler(on: nsView)

        if abs(context.coordinator.lastContentSize.width - contentSize.width) > 0.5
            || abs(context.coordinator.lastContentSize.height - contentSize.height) > 0.5
        {
            context.coordinator.lastContentSize = contentSize
            nsView.invalidateIntrinsicContentSize()
            nsView.needsLayout = true
            nsView.superview?.needsLayout = true
        }
    }

    func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView: ScanDropContainerView,
        context: Context
    ) -> CGSize? {
        guard let hostingController = context.coordinator.hostingController else {
            return nil
        }
        let targetSize = CGSize(
            width: Self.targetDimension(proposal.width),
            height: Self.targetDimension(proposal.height)
        )
        let fitted = hostingController.sizeThatFits(in: targetSize)
        return CGSize(
            width: Self.resolvedDimension(fitted.width, proposed: proposal.width, fallback: contentSize.width),
            height: Self.resolvedDimension(fitted.height, proposed: proposal.height, fallback: contentSize.height)
        )
    }

    private func wireDropHandler(on container: ScanDropContainerView) {
        container.dropHandler.canAcceptDrop = canAcceptDrop
        container.dropHandler.onTargetedChange = onTargetedChange
        container.dropHandler.onDropPaths = onDropPaths
    }

    private static func targetDimension(_ proposed: CGFloat?) -> CGFloat {
        guard let proposed, proposed.isFinite else {
            return CGFloat.greatestFiniteMagnitude
        }
        return max(0, proposed)
    }

    private static func resolvedDimension(_ fitted: CGFloat, proposed: CGFloat?, fallback: CGFloat) -> CGFloat {
        if !fitted.isFinite || fitted > 1_000_000 {
            if let proposed, proposed.isFinite {
                return max(0, ceil(proposed))
            }
            return fallback > 0 ? ceil(fallback) : 0
        }
        return ceil(fitted)
    }

    @MainActor
    final class Coordinator {
        var hostingController: NSHostingController<Content>?
        var lastContentSize: CGSize = .zero
    }
}

/// Full-window translucent scrim and centered badge shown when dragging valid scan targets over a window.
struct ScanDropOverlayView: View {
    var windowTextSize: Double? = nil

    var body: some View {
        let pointSize = windowTextSize ?? Double(NSFont.systemFontSize)
        let badgeFont = FindingRowFormatting.font(size: pointSize + 2.0, weight: .semibold)

        ZStack {
            Color(nsColor: .windowBackgroundColor)
                .opacity(0.72)

            Label("Drop folders or MKV files to check", systemImage: "square.and.arrow.down")
                .font(badgeFont)
                .foregroundStyle(.primary)
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .stroke(Color.accentColor.opacity(0.85), lineWidth: 2)
                )
                .shadow(color: .black.opacity(0.18), radius: 12, y: 4)
                .padding(24)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Drop folders or MKV files to check")
    }
}

/// Subtle accent highlight border shown inside sheets when dragging valid scan targets.
struct ScanDropHighlightOverlay: View {
    var cornerRadius: CGFloat = 10

    var body: some View {
        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
            .fill(Color.accentColor.opacity(0.08))
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .stroke(Color.accentColor, lineWidth: 2)
            )
            .padding(2)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}
