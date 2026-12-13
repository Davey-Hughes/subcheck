import SubcheckCore
import SwiftUI

/// Native modal keyboard shortcuts reference sheet for Help ▸ Keyboard Shortcuts (`?`).
struct ShortcutsSheet: View {
    let settings: AppSettings
    let onClose: () -> Void

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)

        DialogSheetScaffold(
            title: "Keyboard Shortcuts",
            windowTextSize: settings.windowTextSize,
            baseWidth: 560,
            minContentHeight: 240,
            maxContentHeight: 520,
            scrollable: true
        ) {
            Grid(alignment: .topLeading, horizontalSpacing: 16, verticalSpacing: 4) {
                ForEach(Array(KeyFormatting.shortcutGroups.enumerated()), id: \.offset) { groupIndex, group in
                    GridRow {
                        Text(group.title)
                            .font(boldFont)
                            .gridCellColumns(2)
                            .padding(.top, groupIndex == 0 ? 0 : 8)
                            .padding(.bottom, 2)
                    }

                    ForEach(Array(group.entries.enumerated()), id: \.offset) { _, entry in
                        GridRow {
                            Text(entry.shortcut)
                                .font(boldFont)
                                .fixedSize(horizontal: true, vertical: false)

                            Text(entry.description)
                                .font(baseFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        } footer: {
            Spacer(minLength: 0)

            Button("Close", role: .cancel) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)
        }
    }
}
