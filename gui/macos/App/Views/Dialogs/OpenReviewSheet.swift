import AppKit
import SubcheckCore
import SwiftUI

/// Native modal review picker sheet for File ▸ Open Review… (`⌘O`).
struct OpenReviewSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let onClose: () -> Void

    @SwiftUI.State private var selectedIndex: Int?
    @FocusState private var isListFocused: Bool

    private var folders: [FolderItem] {
        bridge.sidebar.folders
    }

    private var canOpenSelected: Bool {
        guard let selectedIndex else {
            return false
        }
        return folders.indices.contains(selectedIndex)
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: NSFont.systemFont(ofSize: pointSize)))
        let rowHeight = 2 * lineHeight + 16
        let listHeight = folders.isEmpty
            ? lineHeight + 48
            : min(360, max(CGFloat(min(folders.count, 4)) * rowHeight, CGFloat(folders.count) * rowHeight + 8))

        DialogSheetScaffold(
            title: "Open Review",
            windowTextSize: settings.windowTextSize,
            baseWidth: 520,
            scrollable: false
        ) {
            ZStack {
                if folders.isEmpty {
                    Text("No reviews found.")
                        .font(baseFont)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollViewReader { proxy in
                        ScrollView(.vertical) {
                            LazyVStack(spacing: 2) {
                                ForEach(Array(folders.enumerated()), id: \.element.id) { index, folder in
                                    reviewRow(
                                        folder: folder,
                                        index: index,
                                        isSelected: selectedIndex == index,
                                        baseFont: baseFont,
                                        boldFont: boldFont
                                    )
                                    .id(index)
                                }
                            }
                            .padding(6)
                        }
                        .focusable()
                        .focused($isListFocused)
                        .onKeyPress(.upArrow) {
                            moveSelection(by: -1, proxy: proxy)
                            return .handled
                        }
                        .onKeyPress(.downArrow) {
                            moveSelection(by: 1, proxy: proxy)
                            return .handled
                        }
                        .onKeyPress(.return) {
                            acceptCurrent()
                            return .handled
                        }
                        .onAppear {
                            initializeSelection(proxy: proxy)
                        }
                        .onChange(of: folders.count) { _, _ in
                            clampSelection()
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: listHeight)
            .background(
                RoundedRectangle(cornerRadius: 6)
                    .fill(Color(nsColor: .textBackgroundColor))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 6)
                    .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
            )
        } footer: {
            Spacer(minLength: 0)

            Button("Cancel", role: .cancel) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)

            Button("Open") {
                acceptCurrent()
            }
            .buttonStyle(.borderedProminent)
            .keyboardShortcut(.defaultAction)
            .disabled(!canOpenSelected)
        }
    }

    private func reviewRow(
        folder: FolderItem,
        index: Int,
        isSelected: Bool,
        baseFont: Font,
        boldFont: Font
    ) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(folder.name)
                    .font(boldFont)
                    .foregroundStyle(isSelected ? Color.white : Color.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Text(folder.path)
                    .font(baseFont)
                    .foregroundStyle(isSelected ? Color.white.opacity(0.85) : Color.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if folder.toReview > 0 {
                Text("\(folder.toReview)")
                    .font(baseFont.monospacedDigit())
                    .foregroundStyle(isSelected ? Color.white.opacity(0.9) : Color.secondary)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(
            RoundedRectangle(cornerRadius: 5)
                .fill(isSelected ? Color.accentColor : Color.clear)
        )
        .contentShape(RoundedRectangle(cornerRadius: 5))
        .onTapGesture {
            selectedIndex = index
            isListFocused = true
            // Of a mouse event alone: `clickCount` raises on any other.
            if let event = NSApp.currentEvent,
               event.type == .leftMouseDown || event.type == .leftMouseUp,
               event.clickCount == 2 {
                acceptCurrent()
            }
        }
    }

    private func initializeSelection(proxy: ScrollViewProxy) {
        if !folders.isEmpty {
            let initial = bridge.sidebar.openFolderIndex ?? 0
            selectedIndex = folders.indices.contains(initial) ? initial : 0
            if let selectedIndex {
                DispatchQueue.main.async {
                    proxy.scrollTo(selectedIndex, anchor: nil)
                }
            }
            isListFocused = true
        } else {
            selectedIndex = nil
        }
    }

    private func clampSelection() {
        if folders.isEmpty {
            selectedIndex = nil
        } else if let current = selectedIndex, !folders.indices.contains(current) {
            selectedIndex = folders.count - 1
        } else if selectedIndex == nil {
            selectedIndex = 0
        }
    }

    private func moveSelection(by delta: Int, proxy: ScrollViewProxy) {
        guard !folders.isEmpty else {
            return
        }
        let current = selectedIndex ?? 0
        let next = min(max(0, current + delta), folders.count - 1)
        selectedIndex = next
        proxy.scrollTo(next, anchor: nil)
    }

    private func acceptCurrent() {
        guard let selectedIndex, let path = bridge.sidebar.folderPath(at: selectedIndex) else {
            return
        }
        bridge.openFolder(path)
        onClose()
    }
}
