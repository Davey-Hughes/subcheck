import AppKit
import SubcheckCore
import SwiftUI

/// Shared styling and attributed-text helpers for findings list rows.
enum FindingRowFormatting {
    static let disclosureSlotWidth: CGFloat = 24
    static let memberExtraIndent: CGFloat = 14
    static let tileBackground = Color(red: 0x20 / 255.0, green: 0x20 / 255.0, blue: 0x20 / 255.0)
    static let tileForeground = Color(red: 0xF0 / 255.0, green: 0xF0 / 255.0, blue: 0xF0 / 255.0)

    static func font(size: Double?, weight: Font.Weight = .regular) -> Font {
        let pointSize = size ?? Double(NSFont.systemFontSize)
        return .system(size: pointSize, weight: weight)
    }

    static func stateColor(for state: SubcheckCore.State?, mixed: Bool, palette: PaletteColors) -> Color {
        guard let state else {
            return palette.mixed
        }
        switch state {
        case .pending:
            return palette.pending
        case .accepted:
            return palette.accepted
        case .rejected:
            return palette.rejected
        }
    }

    static func kindColor(for check: Check, palette: PaletteColors) -> Color {
        switch check {
        case .llm:
            return palette.typo
        case .timing:
            return palette.timing
        case .asr:
            return palette.retime
        }
    }

    static func diffAttributedString(
        segments: [DiffSegment],
        palette: PaletteColors,
        pointSize: Double
    ) -> AttributedString {
        var result = AttributedString()
        let baseFont = Font.system(size: pointSize)
        let addedFont = Font.system(size: pointSize, weight: .bold)

        for segment in segments where !segment.text.isEmpty {
            var part = AttributedString(segment.text)
            switch segment.kind {
            case .plain:
                part.font = baseFont
            case .removed:
                part.font = baseFont
                part.foregroundColor = palette.removed
                part.strikethroughStyle = .single
            case .added:
                part.font = addedFont
                part.foregroundColor = palette.added
            }
            result.append(part)
        }
        return result
    }

    static func tileAttributedString(
        segments: [TextSegment],
        removedColor: Color,
        pointSize: Double
    ) -> AttributedString {
        var result = AttributedString()
        let tileFont = Font.system(size: max(6.0, pointSize - 2.0))

        for segment in segments where !segment.text.isEmpty {
            var part = AttributedString(segment.text)
            part.font = tileFont
            if segment.highlighted {
                part.foregroundColor = removedColor
                part.strikethroughStyle = .single
            } else {
                part.foregroundColor = tileForeground
            }
            result.append(part)
        }
        return result
    }

    static func measureWidth(of segments: [DiffSegment], pointSize: Double) -> CGFloat {
        guard !segments.isEmpty else {
            return 0
        }
        let regularFont = NSFont.systemFont(ofSize: pointSize)
        let boldFont = NSFont.boldSystemFont(ofSize: pointSize)
        let combined = NSMutableAttributedString()
        for segment in segments where !segment.text.isEmpty {
            let font = segment.kind == .added ? boldFont : regularFont
            combined.append(NSAttributedString(string: segment.text, attributes: [.font: font]))
        }
        return ceil(combined.size().width)
    }
}

/// Disclosure button column aligned consistently across expandable, non-expandable, and member rows.
struct RowDisclosureColumn: View {
    let isMember: Bool
    let expandable: Bool
    let expanded: Bool
    let pointSize: Double
    let onToggle: () -> Void

    var body: some View {
        let baseWidth = FindingRowFormatting.disclosureSlotWidth
        let totalWidth = baseWidth + (isMember ? FindingRowFormatting.memberExtraIndent : 0)

        if !isMember && expandable {
            Button(action: onToggle) {
                Image(systemName: expanded ? "chevron.down" : "chevron.right")
                    .font(.system(size: max(8.0, pointSize * 0.72), weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: baseWidth)
                    .frame(maxHeight: .infinity)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .frame(width: totalWidth, alignment: .leading)
            .frame(maxHeight: .infinity)
            .accessibilityLabel("Show Each Episode")
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            .accessibilityAddTraits(.isButton)
        }
    }
}

/// Single-line compact finding row used in Compact mode and One by One layout.
struct CompactRowView: View {
    let row: FindingRowItem
    let index: Int
    let isSelected: Bool
    let bridge: SessionBridge
    let palette: PaletteColors
    let pointSize: Double
    let onEditWording: () -> Void

    var body: some View {
        let stateColor = FindingRowFormatting.stateColor(for: row.state, mixed: row.mixed, palette: palette)
        let markText = row.checking ? "Checking…" : row.markText
        let listFont = Font.system(size: pointSize)
        let indentWidth = FindingRowFormatting.disclosureSlotWidth
            + (row.isMember ? FindingRowFormatting.memberExtraIndent : 0)

        HStack(spacing: 0) {
            Color.clear
                .frame(width: indentWidth, height: 1)
                .accessibilityHidden(true)

            HStack(spacing: 6) {
                Text(row.stateGlyph)
                    .font(listFont)
                    .foregroundStyle(stateColor)
                    .fixedSize()

                Text(row.shortPlace)
                    .font(listFont)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .layoutPriority(1)

                Text(
                    FindingRowFormatting.diffAttributedString(
                        segments: row.changeSegments,
                        palette: palette,
                        pointSize: pointSize
                    )
                )
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)

                if !markText.isEmpty {
                    Text(markText)
                        .font(listFont)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .layoutPriority(0.5)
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
}
