import AppKit
import SubcheckCore
import SwiftUI

/// Multi-line finding row supporting both Two Lines and Rich (with 16:9 dark subtitle preview tile) modes.
struct FindingRowView: View {
    let row: FindingRowItem
    let index: Int
    let isSelected: Bool
    let rich: Bool
    let bridge: SessionBridge
    let palette: PaletteColors
    let tileRemovedColor: Color
    let pointSize: Double
    let onEditWording: () -> Void

    @SwiftUI.State private var rowWidth: CGFloat = 0
    @SwiftUI.State private var linesHeight: CGFloat = 0
    @SwiftUI.State private var lineAreaWidth: CGFloat = 0

    var body: some View {
        let listFont = Font.system(size: pointSize)
        let stateColor = FindingRowFormatting.stateColor(for: row.state, mixed: row.mixed, palette: palette)
        let badgeColor = FindingRowFormatting.kindColor(for: row.check, palette: palette)
        let markText = row.checking ? "Checking…" : row.markText
        let reachWidth = FindingRowFormatting.measureWidth(of: row.reachSegments, pointSize: pointSize)
        let useFullLine = lineAreaWidth <= 0 || reachWidth <= lineAreaWidth
        let displayedSegments = useFullLine ? row.lineSegments : row.cutLineSegments
        let tileWidth = computeTileWidth()
        let indentWidth = FindingRowFormatting.disclosureSlotWidth
            + (row.isMember ? FindingRowFormatting.memberExtraIndent : 0)

        HStack(spacing: 0) {
            Color.clear
                .frame(width: indentWidth, height: 1)
                .accessibilityHidden(true)

            HStack(alignment: .center, spacing: 8) {
                if rich && tileWidth > 0 {
                    ZStack(alignment: .bottom) {
                        FindingRowFormatting.tileBackground
                        Text(
                            FindingRowFormatting.tileAttributedString(
                                segments: row.tileSegments,
                                removedColor: tileRemovedColor,
                                pointSize: pointSize
                            )
                        )
                        .multilineTextAlignment(.center)
                        .lineLimit(3)
                        .truncationMode(.tail)
                        .padding(4)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                    }
                    .frame(width: tileWidth, height: tileWidth * 9.0 / 16.0)
                    .overlay(
                        Rectangle()
                            .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
                    )
                    .clipped()
                }

                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(row.kind)
                            .font(listFont)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(badgeColor, in: RoundedRectangle(cornerRadius: 3))
                            .fixedSize()
                            .layoutPriority(3)

                        if !row.several.isEmpty {
                            Text(row.several)
                                .font(listFont)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .layoutPriority(0.5)
                        }

                        Text(row.place)
                            .font(listFont)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .layoutPriority(1)

                        Spacer(minLength: 0)

                        if !markText.isEmpty {
                            Text(markText)
                                .font(listFont)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .layoutPriority(0.4)
                        }

                        Text("\(row.stateGlyph) \(row.stateWord)")
                            .font(listFont)
                            .foregroundStyle(stateColor)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .fixedSize(horizontal: false, vertical: true)
                            .layoutPriority(2)
                    }

                    Text(
                        FindingRowFormatting.diffAttributedString(
                            segments: displayedSegments,
                            palette: palette,
                            pointSize: pointSize
                        )
                    )
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .onGeometryChange(for: CGFloat.self) { proxy in
                        proxy.size.width
                    } action: { newWidth in
                        if abs(newWidth - lineAreaWidth) > 0.5 {
                            lineAreaWidth = newWidth
                        }
                    }

                    if rich {
                        Text(row.reason.isEmpty ? " " : row.reason)
                            .font(listFont)
                            .foregroundStyle(.secondary)
                            .opacity(row.reason.isEmpty ? 0 : 1)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.height
                } action: { newHeight in
                    if abs(newHeight - linesHeight) > 0.5 {
                        linesHeight = newHeight
                    }
                }
            }
            .padding(.trailing, 8)
            .padding(.vertical, 5)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .contentShape(Rectangle())
        .onTapGesture {
            bridge.select(index: index)
            // Only a mouse button's event has a click count: asking another kind raises.
            if let event = NSApp.currentEvent,
               event.type == .leftMouseDown || event.type == .leftMouseUp,
               event.clickCount == 2 {
                bridge.play()
            }
        }
        // One element for VoiceOver, read as the row's texts in order, with the current row said
        // to be selected: the highlight alone shows it otherwise. A tap gesture gives an element no
        // press, so the row has an action for it. The disclosure button, laid over the row below,
        // stays an element of its own.
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : [.isButton])
        .accessibilityAction {
            bridge.select(index: index)
        }
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { newWidth in
            if abs(newWidth - rowWidth) > 0.5 {
                rowWidth = newWidth
            }
        }
        .overlay(alignment: .leading) {
            RowDisclosureColumn(
                isMember: row.isMember,
                expandable: row.expandable,
                expanded: row.expanded,
                pointSize: pointSize,
                onToggle: {
                    bridge.toggleRow(index: index)
                }
            )
        }
        .contextMenu {
            FindingContextMenu(row: row, bridge: bridge, onEditWording: onEditWording)
        }
    }

    private func computeTileWidth() -> CGFloat {
        guard rich else {
            return 0
        }
        let indent = FindingRowFormatting.disclosureSlotWidth
            + (row.isMember ? FindingRowFormatting.memberExtraIndent : 0)
        let targetHeight = max(linesHeight, CGFloat(pointSize * 3.8))
        let byHeight = targetHeight * 16.0 / 9.0
        guard rowWidth > indent + 80 else {
            return min(byHeight, 72)
        }
        let quarter = rowWidth / 4.0
        let minLineRoom = max(96.0, CGFloat(pointSize * 8.0))
        let maxLeavingRoom = max(0.0, rowWidth - indent - 16.0 - minLineRoom)
        return max(0.0, min(byHeight, quarter, maxLeavingRoom))
    }
}
