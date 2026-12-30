import AppKit
import SubcheckCore
import SwiftUI

/// Single-click debounce preventing rapid double-clicks from firing twice across decision swaps or advancing twice.
@MainActor
final class DecisionClickDebounce {
    enum Slot: Equatable {
        case leading
        case trailing
        case undo
    }

    private let now: () -> TimeInterval
    private let interval: () -> TimeInterval
    private var lastTimestamp: TimeInterval?
    private var lastSlot: Slot?

    init(
        now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
        interval: @escaping () -> TimeInterval = { NSEvent.doubleClickInterval }
    ) {
        self.now = now
        self.interval = interval
    }

    func shouldAccept(slot: Slot, clickCount: Int? = nil) -> Bool {
        // Asked of a mouse event alone: `clickCount` raises on any other, and VoiceOver presses a
        // button with none.
        let mouseClicks = NSApp.currentEvent.flatMap { event in
            event.type == .leftMouseDown || event.type == .leftMouseUp ? event.clickCount : nil
        }
        let resolvedClicks = clickCount ?? mouseClicks ?? 1
        if resolvedClicks > 1 {
            return false
        }
        let timestamp = now()
        if let lastTimestamp, let lastSlot, lastSlot == slot,
           timestamp - lastTimestamp <= interval() {
            return false
        }
        lastTimestamp = timestamp
        lastSlot = slot
        return true
    }
}

/// Geometry and minimum-width/height metrics for `DetailsPanelView` and `MainWindowView`.
struct DetailsPanelMetrics: Equatable, Sendable {
    static let decisionRowHorizontalPadding: CGFloat = 8
    static let decisionRowVerticalPadding: CGFloat = 6
    static let decisionButtonSpacing: CGFloat = 6
    static let decisionBarGap: CGFloat = 24
    static let decisionLineGap: CGFloat = ControlBarMetrics.groupSpacing
    static let scrollHorizontalPadding: CGFloat = 8
    static let scrollTopPadding: CGFloat = 8
    static let scrollBottomPadding: CGFloat = 12
    static let verticalScrollerReserve: CGFloat = 16

    let controlBar: ControlBarMetrics
    let decisionPairWidth: CGFloat
    let undoButtonWidth: CGFloat
    let decisionButtonHeight: CGFloat
    let decisionGroupWidth: CGFloat
    let oneLineDecisionRowWidth: CGFloat
    let stepsLeastWidth: CGFloat
    let stepsHeight: CGFloat
    let leastWidth: CGFloat

    @MainActor
    static func measure(windowTextSize: Double?) -> DetailsPanelMetrics {
        let pointSize = windowTextSize ?? Double(NSFont.systemFontSize)
        let font = NSFont.systemFont(ofSize: pointSize)
        let controlBar = ControlBarMetrics.measure(
            windowTextSize: windowTextSize,
            isPoppedOut: false,
            embedded: true
        )

        let rejectSize = pushButtonSize("Reject", font: font)
        let acceptSize = pushButtonSize("Accept", font: font)
        let cancelSize = pushButtonSize("Cancel", font: font)
        let undoSize = pushButtonSize("Undo", font: font)

        let pairWidth = ceil(max(rejectSize.width, acceptSize.width, cancelSize.width))
        let undoWidth = ceil(undoSize.width)
        let decisionButtonHeight = ceil(max(rejectSize.height, acceptSize.height, cancelSize.height, undoSize.height))
        let decisionGroupWidth = 2 * pairWidth + undoWidth + 2 * decisionButtonSpacing

        let oneLineDecisionRowWidth = 2 * decisionRowHorizontalPadding
            + controlBar.oneLineWidth
            + decisionBarGap
            + decisionGroupWidth

        let prevSize = pushButtonSize("‹ Previous", font: font)
        let nextSize = pushButtonSize("Next ›", font: font)
        let widestPositionWidth = ControlBarMetrics.measureTextWidth("8888 of 8888", font: font)
        let stepsLeastWidth = ceil(prevSize.width + nextSize.width + widestPositionWidth + 2 * 6)
        let stepsHeight = ceil(max(prevSize.height, nextSize.height)) + 8

        let decisionsLeast = 2 * decisionRowHorizontalPadding + max(decisionGroupWidth, controlBar.leastWidth)
        let stepsTotalLeast = stepsLeastWidth + 2 * scrollHorizontalPadding + verticalScrollerReserve
        let leastWidth = max(340, ceil(max(decisionsLeast, stepsTotalLeast)))

        return DetailsPanelMetrics(
            controlBar: controlBar,
            decisionPairWidth: pairWidth,
            undoButtonWidth: undoWidth,
            decisionButtonHeight: decisionButtonHeight,
            decisionGroupWidth: decisionGroupWidth,
            oneLineDecisionRowWidth: oneLineDecisionRowWidth,
            stepsLeastWidth: stepsLeastWidth,
            stepsHeight: stepsHeight,
            leastWidth: leastWidth
        )
    }

    @MainActor
    static func leastWidth(windowTextSize: Double?) -> CGFloat {
        measure(windowTextSize: windowTextSize).leastWidth
    }

    func decisionRowHeight(atPanelWidth panelWidth: CGFloat, isVideoOut: Bool) -> CGFloat {
        let contentHeight: CGFloat
        if isVideoOut {
            contentHeight = decisionButtonHeight
        } else if panelWidth >= oneLineDecisionRowWidth {
            let barRoom = max(
                0,
                panelWidth - 2 * Self.decisionRowHorizontalPadding - decisionGroupWidth - Self.decisionBarGap
            )
            contentHeight = max(controlBar.height(atWidth: barRoom), decisionButtonHeight)
        } else {
            let barRoom = max(0, panelWidth - 2 * Self.decisionRowHorizontalPadding)
            contentHeight = controlBar.height(atWidth: barRoom) + Self.decisionLineGap + decisionButtonHeight
        }
        return 2 * Self.decisionRowVerticalPadding + contentHeight
    }

    @MainActor
    func roomUnderVideo(
        atPanelWidth panelWidth: CGFloat,
        isVideoOut: Bool,
        detailTextSize: Double?,
        isOneByOne: Bool
    ) -> CGFloat {
        let detailPointSize = detailTextSize ?? Double(NSFont.systemFontSize)
        let detailFont = NSFont.systemFont(ofSize: detailPointSize)
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: detailFont))
        let glyphsText = ["●", "✓", "✕"].map { Words.stateGlyph(stateForGlyph($0)) }.joined(separator: " ")
        let glyphsHeight = ceil((glyphsText as NSString).size(withAttributes: [.font: detailFont]).height)
        let kindRowHeight = max(lineHeight + 2, glyphsHeight)

        let narrowestContentWidth = max(
            1,
            leastWidth - 2 * Self.scrollHorizontalPadding - Self.verticalScrollerReserve
        )
        let lineStep: Double = isOneByOne ? 6 : 2
        let nowLeastHeight = ChangeBlockFormatting.leastHeight(
            detailPointSize: detailPointSize,
            lineStep: lineStep,
            minLines: 2,
            widestLabel: "− In the subtitles now",
            leastContentWidth: narrowestContentWidth
        )
        let fixedLeastHeight = ChangeBlockFormatting.leastHeight(
            detailPointSize: detailPointSize,
            lineStep: lineStep,
            minLines: 2,
            widestLabel: "+ With your wording",
            leastContentWidth: narrowestContentWidth
        )

        let decisionHeight = decisionRowHeight(atPanelWidth: panelWidth, isVideoOut: isVideoOut)
        let spacings: CGFloat = Self.scrollTopPadding + 6 + 6 + 4 + 3 * 2 + Self.scrollBottomPadding
        return ceil(
            decisionHeight
                + kindRowHeight
                + nowLeastHeight
                + fixedLeastHeight
                + stepsHeight
                + spacings
        )
    }

    @MainActor
    func videoPlaceHeight(
        panelWidth: CGFloat,
        panelHeight: CGFloat,
        isOneByOne: Bool,
        isVideoOut: Bool,
        detailTextSize: Double?
    ) -> CGFloat {
        let whole = panelWidth * 9.0 / 16.0
        guard isOneByOne else {
            return whole
        }
        let videoLeastHeight = leastWidth * 9.0 / 16.0
        let room = roomUnderVideo(
            atPanelWidth: panelWidth,
            isVideoOut: isVideoOut,
            detailTextSize: detailTextSize,
            isOneByOne: isOneByOne
        )
        return max(videoLeastHeight, min(whole, panelHeight - room))
    }

    @MainActor
    private static func pushButtonSize(_ title: String, font: NSFont) -> CGSize {
        let button = NSButton(title: title, target: nil, action: nil)
        button.bezelStyle = .push
        button.controlSize = .regular
        button.font = font
        button.sizeToFit()
        let textSize = (title as NSString).size(withAttributes: [.font: font])
        let minWidth = max(ceil(button.fittingSize.width), ceil(textSize.width) + 22)
        let minHeight = max(ceil(button.fittingSize.height), ceil(textSize.height) + 8)
        return CGSize(width: minWidth, height: minHeight)
    }

    private func stateForGlyph(_ glyph: String) -> SubcheckCore.State {
        switch glyph {
        case "✓":
            .accepted
        case "✕":
            .rejected
        default:
            .pending
        }
    }
}

/// Where a click on the fix asked for the edit's cursor, and the finding the click was on
/// (`SessionBridge.shownFinding`).
private struct ClickedCursor {
    let finding: UInt64
    let at: Int
}

/// Complete finding details panel: video slot, pinned decision/control bar, scrollable detail sections, and episode log.
struct DetailsPanelView: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let metalVideoView: MetalVideoView
    let state: MainWindowState
    let onPopOut: () -> Void
    let onOpenEditWording: () -> Void

    @SwiftUI.State private var panelSize: CGSize = .zero
    @SwiftUI.State private var showTechnical = false
    @SwiftUI.State private var draftWording = ""
    // Kept until an edit opens, ends, or is asked for otherwise. Only the clicked finding's edit takes
    // it: review can come to show another before it answers the click, even in the change that opens
    // the edit, and a new check of the same one gives it another key.
    @SwiftUI.State private var clickedCursor: ClickedCursor?
    @SwiftUI.State private var focusTargetCursorAt = 0
    @SwiftUI.State private var focusRequestID = 0
    @SwiftUI.State private var editAnsweredToken = 0
    @SwiftUI.State private var clickDebounce = DecisionClickDebounce()

    private var isOneByOne: Bool {
        settings.layout == .oneByOne
    }

    private var canDecide: Bool {
        state.keysToReview && bridge.canDecide
    }

    private var canStep: Bool {
        state.keysToReview && bridge.hasReview && !bridge.editing
    }

    private var editingInBlock: Bool {
        bridge.editing && !bridge.showingEpisode
    }

    var body: some View {
        let metrics = DetailsPanelMetrics.measure(windowTextSize: settings.windowTextSize)
        let detailPointSize = settings.detailTextSize ?? Double(NSFont.systemFontSize)
        let palette = PaletteColors.adaptive(for: settings.palette)

        VStack(spacing: 0) {
            if !state.isVideoOut {
                videoSlot(metrics: metrics)
            }

            decisionBar(metrics: metrics)

            ScrollViewReader { scrollProxy in
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 2) {
                        Color.clear
                            .frame(height: 0)
                            .id("findingTop")

                        if bridge.detail.shown && !bridge.showingEpisode {
                            findingSection(
                                detailPointSize: detailPointSize,
                                palette: palette
                            )
                        }

                        if bridge.detail.shown && !bridge.showingEpisode && !bridge.episodeName.isEmpty {
                            Divider()
                                .padding(.top, 10)
                        }

                        EpisodeLogView(
                            episodeName: bridge.episodeName,
                            lines: bridge.episodeLog,
                            detailPointSize: detailPointSize
                        )
                        .id("episodeLogSection")
                    }
                    .padding(.horizontal, DetailsPanelMetrics.scrollHorizontalPadding)
                    .padding(.top, DetailsPanelMetrics.scrollTopPadding)
                    .padding(.bottom, DetailsPanelMetrics.scrollBottomPadding)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .onChange(of: bridge.detailsMoves) { _, _ in
                    // SwiftUI promises no order among the handlers of one update, so this goes
                    // where the episode's below do.
                    scrollProxy.scrollTo(
                        bridge.showingEpisode ? "episodeLogSection" : "findingTop",
                        anchor: .top
                    )
                }
                .onChange(of: bridge.showingEpisode) { _, showingEpisode in
                    if showingEpisode {
                        scrollProxy.scrollTo("episodeLogSection", anchor: .top)
                    } else {
                        scrollProxy.scrollTo("findingTop", anchor: .top)
                        if bridge.editing {
                            focusTargetCursorAt = draftWording.utf16.count
                            focusRequestID += 1
                            DispatchQueue.main.async {
                                scrollProxy.scrollTo("fixedBlock", anchor: nil)
                            }
                        }
                    }
                }
                .onChange(of: bridge.episodeName) { _, episodeName in
                    if bridge.showingEpisode && !episodeName.isEmpty {
                        scrollProxy.scrollTo("episodeLogSection", anchor: .top)
                    }
                }
                .onChange(of: bridge.editing) { _, editing in
                    if editing {
                        draftWording = bridge.editText
                        let clicked = clickedCursor.flatMap { $0.finding == bridge.shownFinding ? $0.at : nil }
                        clickedCursor = nil
                        focusTargetCursorAt = clicked ?? bridge.editText.utf16.count
                        focusRequestID += 1
                        if !bridge.showingEpisode {
                            DispatchQueue.main.async {
                                scrollProxy.scrollTo("fixedBlock", anchor: nil)
                            }
                        }
                    } else {
                        clickedCursor = nil
                        editAnsweredToken += 1
                    }
                }
                .onChange(of: state.externalEditRequestCount) { _, _ in
                    clickedCursor = nil
                }
                .onChange(of: state.acceptEditRequestCount) { _, _ in
                    guard editingInBlock else {
                        return
                    }
                    focusTargetCursorAt = draftWording.utf16.count
                    focusRequestID += 1
                    DispatchQueue.main.async {
                        scrollProxy.scrollTo("fixedBlock", anchor: nil)
                    }
                    bridge.reword(draftWording)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .onGeometryChange(for: CGSize.self) { proxy in
            proxy.size
        } action: { newSize in
            if abs(newSize.width - panelSize.width) > 0.5 || abs(newSize.height - panelSize.height) > 0.5 {
                panelSize = newSize
            }
        }
    }

    @ViewBuilder
    private func videoSlot(metrics: DetailsPanelMetrics) -> some View {
        let slot = VideoSlotView(
            bridge: bridge,
            metalVideoView: metalVideoView,
            isVideoOut: state.isVideoOut,
            windowTextSize: settings.windowTextSize
        )

        if panelSize.width > 1 && panelSize.height > 1 {
            let computedHeight = metrics.videoPlaceHeight(
                panelWidth: panelSize.width,
                panelHeight: panelSize.height,
                isOneByOne: isOneByOne,
                isVideoOut: state.isVideoOut,
                detailTextSize: settings.detailTextSize
            )
            slot
                .frame(maxWidth: .infinity)
                .frame(height: max(1, computedHeight))
        } else {
            slot
                .aspectRatio(16.0 / 9.0, contentMode: .fit)
                .frame(maxWidth: .infinity)
        }
    }

    private func decisionBar(metrics: DetailsPanelMetrics) -> some View {
        let oneLine = !state.isVideoOut && panelSize.width >= metrics.oneLineDecisionRowWidth
        let windowFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let embeddedBar = ControlBarView(
            bridge: bridge,
            isPoppedOut: false,
            canPopOut: bridge.hasReview && bridge.fatalText.isEmpty,
            keysToReview: state.keysToReview,
            windowTextSize: settings.windowTextSize,
            embedded: true,
            onPopAction: onPopOut
        )

        return Group {
            if state.isVideoOut {
                HStack(spacing: 0) {
                    Spacer(minLength: 0)
                    decisionButtons(metrics: metrics, font: windowFont)
                }
            } else if oneLine {
                HStack(alignment: .center, spacing: DetailsPanelMetrics.decisionBarGap) {
                    embeddedBar
                        .frame(maxWidth: .infinity, alignment: .leading)
                    decisionButtons(metrics: metrics, font: windowFont)
                }
            } else {
                VStack(alignment: .trailing, spacing: DetailsPanelMetrics.decisionLineGap) {
                    embeddedBar
                        .frame(maxWidth: .infinity, alignment: .leading)
                    decisionButtons(metrics: metrics, font: windowFont)
                }
            }
        }
        .padding(.horizontal, DetailsPanelMetrics.decisionRowHorizontalPadding)
        .padding(.vertical, DetailsPanelMetrics.decisionRowVerticalPadding)
        .frame(maxWidth: .infinity)
    }

    private func decisionButtons(metrics: DetailsPanelMetrics, font: Font) -> some View {
        HStack(spacing: DetailsPanelMetrics.decisionButtonSpacing) {
            if editingInBlock {
                Button("Cancel") {
                    guard clickDebounce.shouldAccept(slot: .leading) else {
                        return
                    }
                    bridge.cancelEdit()
                }
                .font(font)
                .buttonStyle(.bordered)
                .frame(width: metrics.decisionPairWidth)
                .focusable(false)

                Button("Accept") {
                    guard clickDebounce.shouldAccept(slot: .trailing) else {
                        return
                    }
                    state.acceptEditRequestCount += 1
                }
                .font(font)
                .buttonStyle(.borderedProminent)
                .frame(width: metrics.decisionPairWidth)
                .focusable(false)
                .accessibilityHint("Saves the wording typed and accepts the finding")
            } else {
                Button("Reject") {
                    guard clickDebounce.shouldAccept(slot: .leading) else {
                        return
                    }
                    bridge.reject()
                }
                .font(font)
                .buttonStyle(.bordered)
                .frame(width: metrics.decisionPairWidth)
                .disabled(!canDecide)
                .focusable(false)

                Button("Accept") {
                    guard clickDebounce.shouldAccept(slot: .trailing) else {
                        return
                    }
                    bridge.accept()
                }
                .font(font)
                .buttonStyle(.borderedProminent)
                .frame(width: metrics.decisionPairWidth)
                .disabled(!canDecide)
                .focusable(false)
            }

            Button("Undo") {
                guard clickDebounce.shouldAccept(slot: .undo) else {
                    return
                }
                bridge.undo()
            }
            .font(font)
            .buttonStyle(.bordered)
            .disabled(!state.keysToReview || !bridge.hasReview || bridge.editing)
            .focusable(false)
        }
    }

    @ViewBuilder
    private func findingSection(detailPointSize: Double, palette: PaletteColors) -> some View {
        let detail = bridge.detail
        let bodyFont = Font.system(size: detailPointSize)
        let headingFont = Font.system(size: detailPointSize, weight: .bold)
        let windowFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let lineStep: Double = isOneByOne ? 6 : 2
        let selectedRow = bridge.selected.flatMap { bridge.findings.row(at: $0) }
        let finding = bridge.shownFinding

        VStack(alignment: .leading, spacing: 2) {
            kindRow(detail: detail, bodyFont: bodyFont, palette: palette)

            ChangeBlockView(
                label: detail.nowTitle,
                segments: detail.nowSegments,
                plainText: detail.nowText,
                tone: palette.removed,
                palette: palette,
                isRemoved: true,
                detailPointSize: detailPointSize,
                lineStep: lineStep,
                minLines: 2
            )
            .padding(.top, 6)

            ChangeBlockView(
                label: detail.fixedTitle,
                widestLabel: "+ With your wording",
                segments: detail.fixedSegments,
                plainText: detail.fixedText,
                tone: palette.added,
                palette: palette,
                isRemoved: false,
                detailPointSize: detailPointSize,
                lineStep: lineStep,
                minLines: 2,
                rewordable: canDecide && bridge.canEdit,
                editing: editingInBlock,
                draftWording: $draftWording,
                targetCaretUTF16Offset: focusTargetCursorAt,
                focusRequestID: focusRequestID,
                editAnsweredToken: editAnsweredToken,
                onRewordAsked: { charIndex in
                    clickedCursor = charIndex >= 0 ? ClickedCursor(finding: finding, at: charIndex) : nil
                    bridge.edit()
                },
                onSaveEdit: { wording in
                    bridge.reword(wording)
                },
                onCancelEdit: {
                    bridge.cancelEdit()
                }
            )
            .id("fixedBlock")
            .padding(.top, 6)
            .padding(.bottom, 4)

            if isOneByOne {
                oneByOneStepsBar(font: windowFont)
            }

            plainLines(detail.banners, font: bodyFont)

            if !detail.markText.isEmpty {
                Text(detail.markText)
                    .font(bodyFont)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !detail.reason.isEmpty {
                sectionHeading("Why", font: headingFont)
                Text(detail.reason)
                    .font(bodyFont)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !detail.before.isEmpty || !detail.after.isEmpty {
                sectionHeading("Around it", font: headingFont)

                plainLines(detail.before, font: bodyFont, opacity: 0.7)

                Text(
                    ChangeBlockFormatting.panelAttributedString(
                        segments: detail.nowSegments,
                        plainFallback: detail.nowText,
                        palette: palette,
                        isRemoved: true,
                        pointSize: detailPointSize
                    )
                )
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)

                plainLines(detail.after, font: bodyFont, opacity: 0.7)
            }

            if !detail.episodesText.isEmpty {
                Text(detail.episodesText)
                    .font(bodyFont)
                    .padding(.top, 6)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !detail.timingLines.isEmpty {
                plainLines(detail.timingLines, font: bodyFont)
                    .padding(.top, 6)
            }

            RetimeDetailSectionView(
                bridge: bridge,
                detail: detail,
                detailPointSize: detailPointSize
            )

            if !detail.technicalLines.isEmpty {
                Button {
                    showTechnical.toggle()
                } label: {
                    Text("\(showTechnical ? "▾" : "▸") Technical details")
                        .font(bodyFont)
                }
                .buttonStyle(.plain)
                .focusable(false)
                .padding(.top, 6)

                if showTechnical {
                    plainLines(detail.technicalLines, font: bodyFont, opacity: 0.7)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
        .contextMenu {
            if let selectedRow {
                FindingContextMenu(
                    row: selectedRow,
                    bridge: bridge,
                    onEditWording: onOpenEditWording
                )
            }
        }
    }

    private func kindRow(detail: DetailViewModel, bodyFont: Font, palette: PaletteColors) -> some View {
        let kindColor = detail.kind.map { FindingRowFormatting.kindColor(for: $0, palette: palette) }
            ?? palette.typo
        let stateColor = FindingRowFormatting.stateColor(for: detail.state, mixed: false, palette: palette)

        return HStack(spacing: 6) {
            Text(detail.kindLabel)
                .font(bodyFont)
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(kindColor, in: RoundedRectangle(cornerRadius: 3))
                .fixedSize()
                .layoutPriority(3)

            Text(detail.place)
                .font(bodyFont)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(1)

            Text("\(detail.stateGlyph) \(detail.stateWord)")
                .font(bodyFont)
                .foregroundStyle(stateColor)
                .lineLimit(1)
                .truncationMode(.tail)
                .fixedSize(horizontal: false, vertical: true)
                .layoutPriority(2)
        }
    }

    private func oneByOneStepsBar(font: Font) -> some View {
        let selectedIndex = bridge.selected ?? -1
        let total = bridge.findings.rows.count
        let countText = selectedIndex >= 0 ? "\(selectedIndex + 1) of \(total)" : ""

        return HStack(spacing: 6) {
            Button("‹ Previous") {
                bridge.move(by: -1)
            }
            .font(font)
            .buttonStyle(.bordered)
            .disabled(!canStep || selectedIndex <= 0)
            .focusable(false)
            .accessibilityLabel("Previous")

            Text(countText)
                .font(font)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .center)

            Button("Next ›") {
                bridge.move(by: 1)
            }
            .font(font)
            .buttonStyle(.bordered)
            .disabled(!canStep || selectedIndex < 0 || selectedIndex >= total - 1)
            .focusable(false)
            .accessibilityLabel("Next")
        }
        .padding(.vertical, 4)
    }

    private func sectionHeading(_ title: String, font: Font) -> some View {
        Text(title)
            .font(font)
            .opacity(0.7)
            .padding(.top, 6)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }

    private func plainLines(_ lines: [String], font: Font, opacity: Double = 1.0) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                Text(line)
                    .font(font)
                    .opacity(opacity)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
