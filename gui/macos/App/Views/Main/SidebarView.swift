import SubcheckCore
import SwiftUI

/// Native translucent macOS source list with Reviews, Show filters, and Episodes sections.
struct SidebarView: View {
    let bridge: SessionBridge
    let keysToReview: Bool
    let windowTextSize: Double?
    let onCheckFolder: () -> Void

    @SwiftUI.State private var totalHeight: CGFloat = 600
    @SwiftUI.State private var reviewsContentHeight: CGFloat = 0

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: windowTextSize)
        let headingFont = FindingRowFormatting.font(
            size: max(10.0, (windowTextSize ?? Double(NSFont.systemFontSize)) - 1.5),
            weight: .semibold
        )
        let maxReviewsHeight = max(72.0, totalHeight / 3.0)
        let displayedReviewsHeight = bridge.sidebar.folders.isEmpty
            ? 0.0
            : min(reviewsContentHeight, maxReviewsHeight)

        VStack(alignment: .leading, spacing: 0) {
            sectionHeader("Reviews", font: headingFont)

            if !bridge.sidebar.folders.isEmpty {
                ScrollViewReader { proxy in
                    ScrollView(.vertical) {
                        VStack(spacing: 1) {
                            ForEach(bridge.sidebar.folders) { folder in
                                SidebarRowView(
                                    title: folder.name,
                                    trailing: folder.toReview > 0 ? "\(folder.toReview)" : "",
                                    highlighted: folder.isOpen,
                                    dimmed: false,
                                    enabled: true,
                                    font: baseFont
                                ) {
                                    bridge.openFolder(folder.path)
                                }
                                .id(folder.id)
                                .help(folder.path)
                            }
                        }
                        .padding(.horizontal, 8)
                        .onGeometryChange(for: CGFloat.self) { proxy in
                            proxy.size.height
                        } action: { newHeight in
                            if abs(newHeight - reviewsContentHeight) > 0.5 {
                                reviewsContentHeight = newHeight
                            }
                        }
                    }
                    .frame(height: displayedReviewsHeight)
                    .onAppear {
                        scrollToOpenFolder(bridge.sidebar.openFolderIndex, proxy: proxy)
                    }
                    .onChange(of: bridge.sidebar.openFolderIndex) { _, index in
                        scrollToOpenFolder(index, proxy: proxy)
                    }
                }
            }

            SidebarActionRow(
                title: "Check a Folder…",
                systemImage: "folder.badge.plus",
                enabled: bridge.canStartScan && keysToReview,
                font: baseFont,
                action: onCheckFolder
            )
            .padding(.horizontal, 8)
            .padding(.top, 2)

            sectionHeader("Show", font: headingFont)

            VStack(spacing: 1) {
                ForEach(bridge.sidebar.filters) { item in
                    SidebarRowView(
                        title: item.label,
                        trailing: "\(item.count)",
                        highlighted: bridge.hasReview && item.isCurrent,
                        dimmed: false,
                        enabled: bridge.hasReview && keysToReview,
                        font: baseFont
                    ) {
                        bridge.setFilter(item.filter)
                    }
                }
            }
            .padding(.horizontal, 8)

            sectionHeader("Episodes", font: headingFont)

            ScrollViewReader { proxy in
                ScrollView(.vertical) {
                    LazyVStack(spacing: 1) {
                        ForEach(bridge.sidebar.episodes) { episode in
                            SidebarRowView(
                                title: episode.label,
                                trailing: episode.stage,
                                highlighted: episode.isCurrent,
                                dimmed: episode.hasNoFindings,
                                enabled: true,
                                font: baseFont
                            ) {
                                bridge.selectEpisode(path: episode.path)
                            }
                            .id(episode.path)
                            .contextMenu {
                                Button("Check Episode Again…") {
                                    bridge.recheckPath(episode.path)
                                }
                                .disabled(!canRecheck(episode))
                            }
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.bottom, 8)
                }
                .frame(minHeight: 78, maxHeight: .infinity)
                .onAppear {
                    scrollToMarked(bridge.sidebar.markedEpisodePath, proxy: proxy)
                }
                .onChange(of: bridge.sidebar.markedEpisodePath) { _, path in
                    scrollToMarked(path, proxy: proxy)
                }
                .onChange(of: bridge.sidebar.episodes.map(\.path)) { _, _ in
                    scrollToMarked(bridge.sidebar.markedEpisodePath, proxy: proxy)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.height
        } action: { newHeight in
            if abs(newHeight - totalHeight) > 0.5 {
                totalHeight = newHeight
            }
        }
    }

    private func canRecheck(_ episode: EpisodeItem) -> Bool {
        keysToReview
            && bridge.hasReview
            && !bridge.editing
            && !bridge.jobApplying
            && !bridge.jobPreparing
            && !bridge.jobCancelling
            && !episode.path.isEmpty
    }

    private func scrollToOpenFolder(_ index: Int?, proxy: ScrollViewProxy) {
        guard let index else {
            return
        }
        scrollToMarked(bridge.sidebar.folderPath(at: index), proxy: proxy)
    }

    private func scrollToMarked(_ path: String?, proxy: ScrollViewProxy) {
        guard let path, !path.isEmpty else {
            return
        }
        DispatchQueue.main.async {
            proxy.scrollTo(path, anchor: nil)
        }
    }

    private func sectionHeader(_ title: String, font: Font) -> some View {
        Text(title)
            .font(font)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 14)
            .padding(.top, 10)
            .padding(.bottom, 3)
            .accessibilityAddTraits(.isHeader)
    }
}

private struct SidebarRowView: View {
    let title: String
    let trailing: String
    let highlighted: Bool
    let dimmed: Bool
    let enabled: Bool
    let font: Font
    let action: () -> Void

    @SwiftUI.State private var isHovered = false

    var body: some View {
        HStack(spacing: 6) {
            Text(title)
                .font(font)
                .lineLimit(1)
                .truncationMode(.tail)
                .foregroundStyle(titleColor)
                .frame(maxWidth: .infinity, alignment: .leading)

            if !trailing.isEmpty {
                Text(trailing)
                    .font(font.monospacedDigit())
                    .lineLimit(1)
                    .foregroundStyle(trailingColor)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(
            RoundedRectangle(cornerRadius: 6)
                .fill(backgroundColor)
        )
        .contentShape(RoundedRectangle(cornerRadius: 6))
        .onHover { hovering in
            isHovered = hovering
        }
        .onTapGesture(perform: press)
        .opacity(enabled ? 1.0 : 0.45)
        .focusable(false)
        // One element for VoiceOver, read as the title and what trails it, with the current row
        // said to be selected: the highlight alone shows it otherwise. A tap gesture gives an
        // element no press, so the row has an action for it.
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(highlighted ? [.isButton, .isSelected] : [.isButton])
        .accessibilityAction(.default, press)
    }

    private func press() {
        guard enabled else {
            return
        }
        action()
    }

    private var titleColor: Color {
        if highlighted {
            return .white
        }
        return dimmed ? .secondary : .primary
    }

    private var trailingColor: Color {
        highlighted ? .white.opacity(0.9) : .secondary
    }

    private var backgroundColor: Color {
        if highlighted {
            return Color.accentColor.opacity(0.88)
        }
        if isHovered && enabled {
            return Color.primary.opacity(0.06)
        }
        return .clear
    }
}

private struct SidebarActionRow: View {
    let title: String
    let systemImage: String
    let enabled: Bool
    let font: Font
    let action: () -> Void

    @SwiftUI.State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: systemImage)
                    .font(font)
                    .foregroundStyle(enabled ? Color.accentColor : Color.secondary)
                Text(title)
                    .font(font)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .foregroundStyle(enabled ? .primary : .secondary)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(
                RoundedRectangle(cornerRadius: 6)
                    .fill(isHovered && enabled ? Color.primary.opacity(0.06) : Color.clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .focusable(false)
        .onHover { hovering in
            isHovered = hovering
        }
    }
}
