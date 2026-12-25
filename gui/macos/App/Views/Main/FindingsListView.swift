import SubcheckCore
import SwiftUI

/// Findings column header, Rows style menu, empty-filter label, and scrollable rows in three densities.
struct FindingsListView: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let keysToReview: Bool
    let onEditWording: () -> Void
    let onPageRowsChanged: (Int) -> Void

    @SwiftUI.State private var listViewportHeight: CGFloat = 400
    @SwiftUI.State private var sampleRowHeight: CGFloat = 40

    private var isOneByOne: Bool {
        settings.layout == .oneByOne
    }

    private var activeRowStyle: RowStyle {
        isOneByOne ? .compact : settings.rowStyle
    }

    var body: some View {
        let pointSize = settings.listTextSize ?? Double(NSFont.systemFontSize)
        let headingFont = Font.system(size: pointSize, weight: .bold)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let tileRemovedColor = PaletteColors.resolved(for: settings.palette, dark: true).removed

        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(bridge.heading)
                    .font(headingFont)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if !isOneByOne {
                    Menu {
                        rowStyleMenuItem("Compact", style: .compact)
                        rowStyleMenuItem("Two Lines", style: .twoLines)
                        rowStyleMenuItem("Rich", style: .rich)
                    } label: {
                        Text("Rows")
                            .font(FindingRowFormatting.font(size: settings.windowTextSize))
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .disabled(!bridge.hasReview || !keysToReview)
                    .focusable(false)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)

            Divider()

            ZStack {
                ScrollViewReader { proxy in
                    ScrollView(.vertical) {
                        LazyVStack(spacing: 0) {
                            ForEach(Array(bridge.findings.rows.enumerated()), id: \.element.id) { index, row in
                                rowContent(
                                    row: row,
                                    index: index,
                                    palette: palette,
                                    tileRemovedColor: tileRemovedColor,
                                    pointSize: pointSize
                                )
                                .id(row.id)
                                .background(selectionBackground(isSelected: bridge.selected == index))
                                .overlay(selectionBorder(isSelected: bridge.selected == index))
                                .onGeometryChange(for: CGFloat.self) { proxy in
                                    proxy.size.height
                                } action: { measuredHeight in
                                    if index == (bridge.selected ?? 0), measuredHeight > 1 {
                                        updateRowHeight(measuredHeight)
                                    }
                                }
                            }
                        }
                        .padding(.vertical, 2)
                    }
                    .onGeometryChange(for: CGFloat.self) { proxy in
                        proxy.size.height
                    } action: { newHeight in
                        if abs(newHeight - listViewportHeight) > 0.5 {
                            listViewportHeight = newHeight
                            publishPageRows()
                        }
                    }
                    .onChange(of: bridge.selected) { _, _ in
                        scrollToSelected(proxy: proxy, deferred: false)
                    }
                    .onChange(of: settings.rowStyle) { _, _ in
                        if !isOneByOne {
                            scrollToSelected(proxy: proxy, deferred: true)
                        }
                    }
                    .onChange(of: settings.layout) { _, _ in
                        scrollToSelected(proxy: proxy, deferred: true)
                    }
                }

                if bridge.hasReview && !bridge.emptyWords.isEmpty {
                    Text(bridge.emptyWords)
                        .font(.system(size: pointSize))
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(16)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder
    private func rowContent(
        row: FindingRowItem,
        index: Int,
        palette: PaletteColors,
        tileRemovedColor: Color,
        pointSize: Double
    ) -> some View {
        switch activeRowStyle {
        case .compact:
            CompactRowView(
                row: row,
                index: index,
                isSelected: bridge.selected == index,
                bridge: bridge,
                palette: palette,
                pointSize: pointSize,
                onEditWording: onEditWording
            )
        case .twoLines:
            FindingRowView(
                row: row,
                index: index,
                isSelected: bridge.selected == index,
                rich: false,
                bridge: bridge,
                palette: palette,
                tileRemovedColor: tileRemovedColor,
                pointSize: pointSize,
                onEditWording: onEditWording
            )
        case .rich:
            FindingRowView(
                row: row,
                index: index,
                isSelected: bridge.selected == index,
                rich: true,
                bridge: bridge,
                palette: palette,
                tileRemovedColor: tileRemovedColor,
                pointSize: pointSize,
                onEditWording: onEditWording
            )
        }
    }

    private func rowStyleMenuItem(_ title: String, style: RowStyle) -> some View {
        Button {
            settings.rowStyle = style
        } label: {
            if settings.rowStyle == style {
                Label(title, systemImage: "checkmark")
            } else {
                Text(title)
            }
        }
    }

    private func selectionBackground(isSelected: Bool) -> some View {
        let tone: Color = bridge.showingEpisode ? .secondary : .accentColor
        let alpha = bridge.showingEpisode ? 0.16 : 0.22
        return RoundedRectangle(cornerRadius: 4)
            .fill(isSelected ? tone.opacity(alpha) : Color.clear)
            .padding(.horizontal, 2)
    }

    private func selectionBorder(isSelected: Bool) -> some View {
        let tone: Color = bridge.showingEpisode ? .secondary : .accentColor
        return RoundedRectangle(cornerRadius: 4)
            .stroke(isSelected ? tone.opacity(bridge.showingEpisode ? 0.6 : 0.9) : Color.clear, lineWidth: 1)
            .padding(.horizontal, 2)
    }

    private func scrollToSelected(proxy: ScrollViewProxy, deferred: Bool) {
        guard let selected = bridge.selected,
              let key = bridge.findings.key(at: selected)
        else {
            return
        }
        if deferred {
            DispatchQueue.main.async {
                proxy.scrollTo(key, anchor: nil)
            }
        } else {
            proxy.scrollTo(key, anchor: nil)
        }
    }

    private func updateRowHeight(_ height: CGFloat) {
        guard height > 1, abs(height - sampleRowHeight) > 0.5 else {
            return
        }
        sampleRowHeight = height
        publishPageRows()
    }

    private func publishPageRows() {
        let rowsPerPage = max(1, Int(floor(listViewportHeight / max(1.0, sampleRowHeight))))
        onPageRowsChanged(rowsPerPage)
    }
}
