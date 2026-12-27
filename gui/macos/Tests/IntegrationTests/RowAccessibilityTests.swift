import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

/// The findings and sidebar rows as an assistive app meets them: found and pressed through the
/// accessibility tree, never by a click.
@MainActor
final class RowAccessibilityTests: IsolatedBridgeTestCase {
    private var window: NSWindow?

    override func setUp() async throws {
        try await super.setUp()
        TestAccessibility.setEnhancedUI(true)
    }

    override func tearDown() async throws {
        window?.close()
        window = nil
        TestAccessibility.setEnhancedUI(false)
        try await super.tearDown()
    }

    func testPressingARowActsAsAClickOnItDoes() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("grouped findings loaded") { bridge.findings.rows.count == 2 }
        XCTAssertEqual(bridge.selected, 0)

        var sent: [Action] = []
        bridge.actionInterceptor = { action in
            sent.append(action)
            return false
        }

        for style in [RowStyle.compact, .twoLines, .rich] {
            sent.removeAll()
            settings.rowStyle = style
            let host = show(
                FindingsListView(
                    bridge: bridge,
                    settings: settings,
                    keysToReview: true,
                    onEditWording: {},
                    onPageRowsChanged: { _ in }
                )
            )
            let place = bridge.findings.rows.map { style == .compact ? $0.shortPlace : $0.place }
            try await waitUntil("\(style) rows in the accessibility tree") {
                place.allSatisfy { !Self.buttons(in: host, labelled: $0).isEmpty }
            }
            let rows = Self.rowButtons(in: host)
            XCTAssertEqual(rows.count, 2, "\(style)")
            XCTAssertEqual(rows.map { Self.flag("isAccessibilitySelected", of: $0) }, [true, false], "\(style)")
            let second = try XCTUnwrap(rows.last)
            XCTAssertTrue(Self.flag("accessibilityPerformPress", of: second), "\(style)")
            XCTAssertEqual(sent, [.select(key: bridge.findings.rows[1].key)], "\(style)")
        }

        let filter = try XCTUnwrap(bridge.sidebar.filters.first { !$0.isCurrent })
        for enabled in [true, false] {
            sent.removeAll()
            let host = show(
                SidebarView(bridge: bridge, keysToReview: enabled, windowTextSize: nil, onCheckFolder: {})
            )
            let label = "\(filter.label), \(filter.count)"
            try await waitUntil("filter row in the accessibility tree") {
                !Self.buttons(in: host, labelled: label).isEmpty
            }
            let row = try XCTUnwrap(Self.buttons(in: host, labelled: label).first)
            _ = Self.flag("accessibilityPerformPress", of: row)
            XCTAssertEqual(sent, enabled ? [.setFilter(filter: filter.filter)] : [])
        }

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("row press quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    private func show(_ view: some View) -> NSView {
        window?.close()
        let frame = NSRect(x: 0, y: 0, width: 700, height: 500)
        let host = NSHostingView(rootView: view.frame(width: frame.width, height: frame.height))
        let shown = NSWindow(contentRect: frame, styleMask: [.titled], backing: .buffered, defer: false)
        shown.isReleasedWhenClosed = false
        shown.contentView = host
        shown.orderFront(nil)
        host.layoutSubtreeIfNeeded()
        window = shown
        return host
    }

    private static func rowButtons(in root: NSObject) -> [NSObject] {
        buttons(in: root, labelled: ", ")
    }

    private static func buttons(in root: NSObject, labelled part: String) -> [NSObject] {
        TestAccessibility.elements(in: root) { element in
            TestAccessibility.text("accessibilityRole", of: element) == NSAccessibility.Role.button.rawValue
                && TestAccessibility.text("accessibilityLabel", of: element)?.contains(part) == true
        }
    }

    private static func flag(_ name: String, of element: NSObject) -> Bool {
        let selector = NSSelectorFromString(name)
        guard element.responds(to: selector) else {
            return false
        }
        typealias Getter = @convention(c) (NSObject, Selector) -> Bool
        return unsafeBitCast(element.method(for: selector), to: Getter.self)(element, selector)
    }
}
