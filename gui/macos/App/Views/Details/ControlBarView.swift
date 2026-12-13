import AppKit
import SubcheckCore
import SwiftUI

/// Exact geometry calculations for `ControlBarView` groups and wrapped line heights.
struct ControlBarMetrics: Equatable, Sendable {
    static let groupSpacing: CGFloat = 6
    static let buttonSpacing: CGFloat = 2
    static let clockLeadingGap: CGFloat = 4
    static let buttonHorizontalPadding: CGFloat = 6
    static let buttonVerticalPadding: CGFloat = 3
    static let playPauseSymbolReserveFactor: CGFloat = 0.9

    let playWordWidth: CGFloat
    let clockWidth: CGFloat
    let playGroupWidth: CGFloat
    let seekGroupWidth: CGFloat
    let popGroupWidth: CGFloat
    let groupHeight: CGFloat
    let horizontalPadding: CGFloat
    let verticalPadding: CGFloat

    var leastWidth: CGFloat {
        ceil(max(playGroupWidth, seekGroupWidth, popGroupWidth)) + horizontalPadding
    }

    var oneLineWidth: CGFloat {
        ceil(playGroupWidth + seekGroupWidth + popGroupWidth + 2 * Self.groupSpacing) + horizontalPadding
    }

    func height(atWidth width: CGFloat) -> CGFloat {
        let room = max(0, width - horizontalPadding)
        let groups = [playGroupWidth, seekGroupWidth, popGroupWidth]
        var totalHeight: CGFloat = 0
        var lineHeight: CGFloat = 0
        var x: CGFloat = 0

        for groupWidth in groups {
            if x > 0 && x + groupWidth > room {
                totalHeight += lineHeight + Self.groupSpacing
                lineHeight = 0
                x = 0
            }
            x += groupWidth + Self.groupSpacing
            lineHeight = max(lineHeight, groupHeight)
        }
        return ceil(totalHeight + lineHeight + verticalPadding)
    }

    @MainActor
    static func measure(windowTextSize: Double?, isPoppedOut: Bool, embedded: Bool) -> ControlBarMetrics {
        let pointSize = windowTextSize ?? Double(NSFont.systemFontSize)
        let font = NSFont.systemFont(ofSize: pointSize)
        let clockFont = NSFont.monospacedDigitSystemFont(ofSize: pointSize, weight: .regular)
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: font))

        let playW = measureTextWidth("Play", font: font)
        let pauseW = measureTextWidth("Pause", font: font)
        let playWordWidth = ceil(max(playW, pauseW))

        let iconWidth = ceil(pointSize * playPauseSymbolReserveFactor)
        let playButtonWidth = iconWidth + 4 + playWordWidth + 2 * buttonHorizontalPadding

        let clockRoom = measureTextWidth("0:00:00.000", font: clockFont)
        let dashesRoom = measureTextWidth("‒:‒‒:‒‒.‒‒‒", font: clockFont)
        let clockWidth = ceil(max(clockRoom, dashesRoom))

        let playGroupWidth = ceil(playButtonWidth + clockLeadingGap + clockWidth)

        let seekTitles = ["−5 s", "‹ Frame", "Frame ›", "+5 s"]
        let seekButtonsTotal = seekTitles.reduce(CGFloat(0)) { partial, title in
            partial + ceil(measureTextWidth(title, font: font)) + 2 * buttonHorizontalPadding
        }
        let seekGroupWidth = ceil(seekButtonsTotal + CGFloat(seekTitles.count - 1) * buttonSpacing)

        let popTitle = isPoppedOut ? "Pop In" : "Pop Out"
        let popGroupWidth = ceil(measureTextWidth(popTitle, font: font)) + 2 * buttonHorizontalPadding

        let groupHeight = ceil(lineHeight + 2 * buttonVerticalPadding)
        let horizontalPadding: CGFloat = embedded ? 0 : 16
        let verticalPadding: CGFloat = embedded ? 0 : 12

        return ControlBarMetrics(
            playWordWidth: playWordWidth,
            clockWidth: clockWidth,
            playGroupWidth: playGroupWidth,
            seekGroupWidth: seekGroupWidth,
            popGroupWidth: popGroupWidth,
            groupHeight: groupHeight,
            horizontalPadding: horizontalPadding,
            verticalPadding: verticalPadding
        )
    }

    static func measureTextWidth(_ text: String, font: NSFont) -> CGFloat {
        let size = (text as NSString).size(withAttributes: [.font: font])
        return ceil(size.width)
    }
}

/// Flow layout wrapping whole groups between lines without ever splitting inside a group.
struct FlowGroupsLayout: Layout {
    var spacing: CGFloat = ControlBarMetrics.groupSpacing

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        let availableWidth = proposal.width ?? .infinity

        var totalHeight: CGFloat = 0
        var maxLineWidth: CGFloat = 0
        var currentLineWidth: CGFloat = 0
        var currentLineHeight: CGFloat = 0

        for size in sizes {
            if currentLineWidth > 0 && currentLineWidth + spacing + size.width > availableWidth {
                maxLineWidth = max(maxLineWidth, currentLineWidth)
                totalHeight += currentLineHeight + spacing
                currentLineWidth = size.width
                currentLineHeight = size.height
            } else {
                currentLineWidth = currentLineWidth > 0
                    ? currentLineWidth + spacing + size.width
                    : size.width
                currentLineHeight = max(currentLineHeight, size.height)
            }
        }

        maxLineWidth = max(maxLineWidth, currentLineWidth)
        totalHeight += currentLineHeight

        let resolvedWidth = proposal.width ?? ceil(maxLineWidth)
        return CGSize(width: ceil(resolvedWidth), height: ceil(totalHeight))
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        var x = bounds.minX
        var y = bounds.minY
        var lineHeight: CGFloat = 0

        for (index, subview) in subviews.enumerated() {
            let size = sizes[index]
            if x > bounds.minX && x + size.width > bounds.maxX + 0.5 {
                x = bounds.minX
                y += lineHeight + spacing
                lineHeight = 0
            }
            lineHeight = max(lineHeight, size.height)
            subview.place(
                at: CGPoint(x: x, y: y),
                anchor: .topLeading,
                proposal: ProposedViewSize(size)
            )
            x += size.width + spacing
        }
    }
}

/// Compact hover-highlighted button style matching Qt's `ToolButton` in the video control bar.
private struct ControlBarButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled
    @SwiftUI.State private var isHovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, ControlBarMetrics.buttonHorizontalPadding)
            .padding(.vertical, ControlBarMetrics.buttonVerticalPadding)
            .background(
                RoundedRectangle(cornerRadius: 5)
                    .fill(backgroundColor(isPressed: configuration.isPressed))
            )
            .foregroundStyle(isEnabled ? Color.primary : Color.secondary.opacity(0.6))
            .contentShape(RoundedRectangle(cornerRadius: 5))
            .onHover { hovering in
                isHovered = hovering
            }
    }

    private func backgroundColor(isPressed: Bool) -> Color {
        guard isEnabled else {
            return .clear
        }
        if isPressed {
            return Color.primary.opacity(0.14)
        }
        if isHovered {
            return Color.primary.opacity(0.08)
        }
        return .clear
    }
}

/// Reusable three-group video control bar embedded in `DetailsPanelView` or hosted in `PopOutVideoWindowController`.
struct ControlBarView: View {
    let bridge: SessionBridge
    let isPoppedOut: Bool
    let canPopOut: Bool
    let keysToReview: Bool
    let windowTextSize: Double?
    let embedded: Bool
    let onPopAction: () -> Void

    private static let emptyClockDashes = "‒:‒‒:‒‒.‒‒‒"

    var body: some View {
        let pointSize = windowTextSize ?? Double(NSFont.systemFontSize)
        let barFont = FindingRowFormatting.font(size: windowTextSize)
        let metrics = ControlBarMetrics.measure(
            windowTextSize: windowTextSize,
            isPoppedOut: isPoppedOut,
            embedded: embedded
        )
        let clockText = bridge.player.clockText
        let hasClock = !clockText.isEmpty

        FlowGroupsLayout(spacing: ControlBarMetrics.groupSpacing) {
            HStack(spacing: ControlBarMetrics.clockLeadingGap) {
                Button {
                    bridge.playPause()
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
                .disabled(!bridge.canPlayPause)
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
                            : (bridge.videoWaits ? "Opening video" : "No video")
                    )
            }
            .fixedSize()

            HStack(spacing: ControlBarMetrics.buttonSpacing) {
                Button("−5 s") {
                    bridge.seek(seconds: -5)
                }
                .font(barFont)
                .buttonStyle(ControlBarButtonStyle())
                .focusable(false)
                .accessibilityLabel("Back 5 s")

                Button("‹ Frame") {
                    bridge.previousFrame()
                }
                .font(barFont)
                .buttonStyle(ControlBarButtonStyle())
                .focusable(false)
                .accessibilityLabel("Previous Frame")

                Button("Frame ›") {
                    bridge.nextFrame()
                }
                .font(barFont)
                .buttonStyle(ControlBarButtonStyle())
                .focusable(false)
                .accessibilityLabel("Next Frame")

                Button("+5 s") {
                    bridge.seek(seconds: 5)
                }
                .font(barFont)
                .buttonStyle(ControlBarButtonStyle())
                .focusable(false)
                .accessibilityLabel("Forward 5 s")
            }
            .fixedSize()

            HStack(spacing: ControlBarMetrics.buttonSpacing) {
                Button(isPoppedOut ? "Pop In" : "Pop Out") {
                    onPopAction()
                }
                .font(barFont)
                .buttonStyle(ControlBarButtonStyle())
                .disabled(!canPopOut)
                .focusable(false)
                .accessibilityLabel(isPoppedOut ? "Pop In" : "Pop Out")
            }
            .fixedSize()
        }
        .disabled(!keysToReview)
        .padding(.horizontal, embedded ? 0 : 8)
        .padding(.vertical, embedded ? 0 : 6)
    }
}

/// AppKit container sizing an `NSHostingController` to `bounds.width` so wrapped SwiftUI control bars shrink and grow vertically.
@MainActor
private final class WrappingHostingView<Content: View>: NSView {
    private let controller: NSHostingController<Content>
    private var lastLayoutWidth: CGFloat = -1
    private var lastMeasuredHeight: CGFloat = -1

    init(rootView: Content) {
        self.controller = NSHostingController(rootView: rootView)
        self.controller.sizingOptions = []
        super.init(frame: .zero)

        let hostedView = controller.view
        hostedView.translatesAutoresizingMaskIntoConstraints = false
        hostedView.setContentHuggingPriority(.defaultLow, for: .horizontal)
        hostedView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        hostedView.setContentHuggingPriority(.defaultLow, for: .vertical)
        hostedView.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        addSubview(hostedView)

        NSLayoutConstraint.activate([
            hostedView.leadingAnchor.constraint(equalTo: leadingAnchor),
            hostedView.trailingAnchor.constraint(equalTo: trailingAnchor),
            hostedView.topAnchor.constraint(equalTo: topAnchor),
            hostedView.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])

        setContentHuggingPriority(.defaultLow, for: .horizontal)
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        setContentHuggingPriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.required, for: .vertical)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    override var intrinsicContentSize: NSSize {
        let targetWidth = bounds.width > 0 ? bounds.width : 10_000
        let fitted = controller.sizeThatFits(
            in: CGSize(width: targetWidth, height: CGFloat.greatestFiniteMagnitude)
        )
        return NSSize(width: NSView.noIntrinsicMetric, height: ceil(fitted.height))
    }

    override func layout() {
        super.layout()
        let targetWidth = bounds.width > 0 ? bounds.width : 10_000
        let fittedHeight = ceil(
            controller.sizeThatFits(
                in: CGSize(width: targetWidth, height: CGFloat.greatestFiniteMagnitude)
            ).height
        )
        let widthChanged = abs(bounds.width - lastLayoutWidth) > 0.5
        let heightChanged = abs(fittedHeight - lastMeasuredHeight) > 0.5
        if widthChanged || heightChanged {
            lastLayoutWidth = bounds.width
            lastMeasuredHeight = fittedHeight
            invalidateIntrinsicContentSize()
            superview?.needsLayout = true
        }
    }
}

/// Live-updating wrapper hosted inside `PopOutVideoWindowController`'s bottom control bar slot.
struct PopOutControlBarView: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let state: MainWindowState
    let onPopIn: () -> Void

    @MainActor
    static func makeHostingView(
        bridge: SessionBridge,
        settings: AppSettings,
        state: MainWindowState,
        onPopIn: @escaping () -> Void
    ) -> NSView {
        WrappingHostingView(
            rootView: PopOutControlBarView(
                bridge: bridge,
                settings: settings,
                state: state,
                onPopIn: onPopIn
            )
        )
    }

    var body: some View {
        VStack(spacing: 0) {
            Divider()

            ControlBarView(
                bridge: bridge,
                isPoppedOut: true,
                canPopOut: bridge.hasReview && bridge.fatalText.isEmpty,
                keysToReview: state.keysToReview,
                windowTextSize: settings.windowTextSize,
                embedded: false,
                onPopAction: onPopIn
            )
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .windowBackgroundColor))
        }
    }
}
