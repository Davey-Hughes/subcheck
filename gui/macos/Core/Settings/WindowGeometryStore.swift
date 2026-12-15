import AppKit
import CoreGraphics
import Foundation

/// Persists and restores window frames (clamped onto visible screens) and split-pane widths.
@MainActor
public final class WindowGeometryStore {
    public enum WindowKind: Equatable, Hashable, Sendable {
        case main
        case video
        case toolVideo
        case report(String)

        fileprivate var frameKey: String {
            switch self {
            case .main:
                return "window/frame"
            case .video:
                return "video/frame"
            case .toolVideo:
                return "tools/videoFrame"
            case let .report(toolKey):
                let normalized = toolKey.isEmpty ? "timing" : toolKey
                return normalized == "timing"
                    ? "tools/reportFrame"
                    : "tools/\(normalized)ReportFrame"
            }
        }
    }

    public static let defaultMainSize = CGSize(width: 1280, height: 800)
    public static let defaultPopOutSize = CGSize(width: 960, height: 540)
    public static let defaultToolVideoSize = CGSize(width: 800, height: 500)
    public static let defaultReportSize = CGSize(width: 960, height: 620)

    public static let defaultSidebarWidth: CGFloat = 220
    public static let defaultDetailsWidth: CGFloat = 480
    public static let defaultOneByOneListWidth: CGFloat = 260
    public static let defaultReportListWidth: CGFloat = 340
    public static let minReportListWidth: CGFloat = 220
    public static let maxReportListWidth: CGFloat = 900

    private enum Key {
        static let sidebarWidth = "columns/sidebar"
        static let detailsWidth = "columns/details"
        static let oneByOneListWidth = "columns/list"
        static let reportListWidth = "tools/reportListWidth"
    }

    private let defaults: UserDefaults

    public var sidebarWidth: CGFloat {
        get { readWidth(forKey: Key.sidebarWidth, fallback: Self.defaultSidebarWidth) }
        set { defaults.set(Double(newValue), forKey: Key.sidebarWidth) }
    }

    public var detailsWidth: CGFloat {
        get { readWidth(forKey: Key.detailsWidth, fallback: Self.defaultDetailsWidth) }
        set { defaults.set(Double(newValue), forKey: Key.detailsWidth) }
    }

    public var oneByOneListWidth: CGFloat {
        get { readWidth(forKey: Key.oneByOneListWidth, fallback: Self.defaultOneByOneListWidth) }
        set { defaults.set(Double(newValue), forKey: Key.oneByOneListWidth) }
    }

    public var reportListWidth: CGFloat {
        get {
            let raw = readWidth(forKey: Key.reportListWidth, fallback: Self.defaultReportListWidth)
            return Self.clampReportListWidth(raw)
        }
        set {
            defaults.set(Double(Self.clampReportListWidth(newValue)), forKey: Key.reportListWidth)
        }
    }

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// Returns the visible screen frames reported by AppKit.
    public static func systemVisibleScreens() -> [CGRect] {
        NSScreen.screens.map(\.visibleFrame)
    }

    /// Persists `frame` for `kind` in `UserDefaults`.
    public func saveFrame(_ frame: CGRect, for kind: WindowKind) {
        guard frame.width > 0, frame.height > 0 else {
            return
        }
        defaults.set(NSStringFromRect(frame), forKey: kind.frameKey)
    }

    /// Returns the raw stored `CGRect` for `kind`, or `nil` when unset or invalid.
    public func savedFrame(for kind: WindowKind) -> CGRect? {
        guard let raw = defaults.string(forKey: kind.frameKey) else {
            return nil
        }
        let rect = NSRectFromString(raw)
        guard rect.width > 0, rect.height > 0 else {
            return nil
        }
        return rect
    }

    /// Restores a saved frame clamped to `visibleScreens`, or builds a centered default frame on the
    /// screen holding `mainFrame` (or the primary screen).
    public func restoreFrame(
        for kind: WindowKind,
        defaultSize: CGSize? = nil,
        minimumSize: CGSize = .zero,
        mainFrame: CGRect? = nil,
        visibleScreens: [CGRect] = WindowGeometryStore.systemVisibleScreens()
    ) -> CGRect {
        if let saved = savedFrame(for: kind) {
            return Self.clampRect(saved, onto: visibleScreens, minimumSize: minimumSize)
        }

        let fallbackSize = defaultSize ?? Self.defaultSize(for: kind)
        guard let screen = Self.preferredScreen(for: mainFrame, in: visibleScreens) else {
            return CGRect(
                origin: .zero,
                size: CGSize(
                    width: max(fallbackSize.width, minimumSize.width),
                    height: max(fallbackSize.height, minimumSize.height)
                )
            )
        }

        let boundedWidth = max(min(fallbackSize.width, screen.width), minimumSize.width)
        let boundedHeight = max(min(fallbackSize.height, screen.height), minimumSize.height)
        let size = CGSize(width: boundedWidth, height: boundedHeight)
        let originX = screen.minX + max(0, (screen.width - size.width) / 2)
        let originY = size.height <= screen.height
            ? screen.minY + (screen.height - size.height) / 2
            : screen.maxY - size.height
        return CGRect(origin: CGPoint(x: originX, y: originY), size: size)
    }

    /// Clamps `rect` onto `visibleScreens`, preserving rects that already lie completely inside the
    /// combined visible screens and keeping the top-left corner visible when larger than its screen.
    public static func clampRect(
        _ rect: CGRect,
        onto visibleScreens: [CGRect],
        minimumSize: CGSize = .zero
    ) -> CGRect {
        guard !visibleScreens.isEmpty else {
            return rect
        }

        let size = CGSize(
            width: max(rect.width, minimumSize.width),
            height: max(rect.height, minimumSize.height)
        )
        let adjusted = CGRect(origin: rect.origin, size: size)
        if isCovered(adjusted, by: visibleScreens) {
            return adjusted
        }

        let target = targetScreen(for: adjusted, in: visibleScreens)
        let clampedSize = CGSize(
            width: max(min(size.width, target.width), minimumSize.width),
            height: max(min(size.height, target.height), minimumSize.height)
        )
        // AppKit coordinates are Y-up: keep minX (left) and maxY (title bar) inside `target`.
        let clampedX = max(target.minX, min(adjusted.minX, target.maxX - clampedSize.width))
        let clampedY = min(max(adjusted.minY, target.minY), target.maxY - clampedSize.height)
        return CGRect(origin: CGPoint(x: clampedX, y: clampedY), size: clampedSize)
    }

    private static func defaultSize(for kind: WindowKind) -> CGSize {
        switch kind {
        case .main:
            defaultMainSize
        case .video:
            defaultPopOutSize
        case .toolVideo:
            defaultToolVideoSize
        case .report:
            defaultReportSize
        }
    }

    private static func clampReportListWidth(_ width: CGFloat) -> CGFloat {
        min(max(width, minReportListWidth), maxReportListWidth)
    }

    private func readWidth(forKey key: String, fallback: CGFloat) -> CGFloat {
        guard let number = defaults.object(forKey: key) as? NSNumber else {
            return fallback
        }
        let value = CGFloat(number.doubleValue)
        guard value.isFinite, value > 0 else {
            return fallback
        }
        return value
    }

    private static func preferredScreen(for mainFrame: CGRect?, in screens: [CGRect]) -> CGRect? {
        guard let mainFrame, !screens.isEmpty else {
            return screens.first
        }
        return targetScreen(for: mainFrame, in: screens)
    }

    private static func targetScreen(for rect: CGRect, in screens: [CGRect]) -> CGRect {
        var bestByArea: CGRect?
        var bestArea: CGFloat = 0
        for screen in screens {
            let intersection = screen.intersection(rect)
            if !intersection.isNull {
                let area = intersection.width * intersection.height
                if area > bestArea {
                    bestArea = area
                    bestByArea = screen
                }
            }
        }
        if let bestByArea {
            return bestByArea
        }

        let center = CGPoint(x: rect.midX, y: rect.midY)
        return screens.min { lhs, rhs in
            distanceSquared(center, to: lhs) < distanceSquared(center, to: rhs)
        } ?? screens[0]
    }

    private static func distanceSquared(_ point: CGPoint, to rect: CGRect) -> CGFloat {
        let dx = max(rect.minX - point.x, 0, point.x - rect.maxX)
        let dy = max(rect.minY - point.y, 0, point.y - rect.maxY)
        return dx * dx + dy * dy
    }

    private static func isCovered(_ rect: CGRect, by screens: [CGRect]) -> Bool {
        var uncovered = [rect]
        for screen in screens {
            var next: [CGRect] = []
            for piece in uncovered {
                next.append(contentsOf: subtract(screen, from: piece))
            }
            uncovered = next
            if uncovered.isEmpty {
                return true
            }
        }
        return false
    }

    private static func subtract(_ cut: CGRect, from rect: CGRect) -> [CGRect] {
        let overlap = rect.intersection(cut)
        guard !overlap.isNull, overlap.width > 0, overlap.height > 0 else {
            return [rect]
        }
        var pieces: [CGRect] = []
        if overlap.minX > rect.minX {
            pieces.append(CGRect(
                x: rect.minX,
                y: rect.minY,
                width: overlap.minX - rect.minX,
                height: rect.height
            ))
        }
        if overlap.maxX < rect.maxX {
            pieces.append(CGRect(
                x: overlap.maxX,
                y: rect.minY,
                width: rect.maxX - overlap.maxX,
                height: rect.height
            ))
        }
        if overlap.minY > rect.minY {
            pieces.append(CGRect(
                x: overlap.minX,
                y: rect.minY,
                width: overlap.width,
                height: overlap.minY - rect.minY
            ))
        }
        if overlap.maxY < rect.maxY {
            pieces.append(CGRect(
                x: overlap.minX,
                y: overlap.maxY,
                width: overlap.width,
                height: rect.maxY - overlap.maxY
            ))
        }
        return pieces
    }
}
