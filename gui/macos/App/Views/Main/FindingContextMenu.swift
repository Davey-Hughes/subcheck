import AppKit
import SubcheckCore
import SwiftUI

/// Native right-click context menu for finding rows and the selected finding details view.
struct FindingContextMenu: View {
    let row: FindingRowItem
    let bridge: SessionBridge
    let onEditWording: () -> Void

    var body: some View {
        let canAct = bridge.hasReview && !bridge.editing
        let canExpand = bridge.hasReview && (row.isMember || row.entry.total > 1)
        let isExpanded = row.isMember || row.expanded
        let canRecheck = bridge.hasReview
            && !bridge.editing
            && !bridge.jobApplying
            && !bridge.jobPreparing
            && !bridge.jobCancelling
            && !row.entry.file.isEmpty

        Button("Accept") {
            performOnRow { bridge.accept() }
        }
        .disabled(!canAct)

        Button("Reject") {
            performOnRow { bridge.reject() }
        }
        .disabled(!canAct)

        Button("Edit Wording…") {
            performOnRow(action: onEditWording)
        }
        .disabled(!canAct || !row.editable)

        Button("Back to Undecided") {
            performOnRow { bridge.clear() }
        }
        .disabled(!canAct)

        Divider()

        Button("Show in Video") {
            performOnRow { bridge.play() }
        }
        .disabled(!bridge.hasReview)

        Button {
            if let currentIndex = bridge.findings.index(of: row.key) {
                bridge.toggleRow(index: currentIndex)
            }
        } label: {
            if isExpanded {
                Label("Show Each Episode", systemImage: "checkmark")
            } else {
                Text("Show Each Episode")
            }
        }
        .disabled(!canExpand)

        Divider()

        Button("Copy Subtitle Line") {
            let pasteboard = NSPasteboard.general
            pasteboard.clearContents()
            pasteboard.setString(row.entry.original, forType: .string)
        }
        .disabled(!row.canCopy)

        Button("Show File in Finder") {
            let fileURL = URL(fileURLWithPath: row.entry.file)
            NSWorkspace.shared.activateFileViewerSelecting([fileURL])
        }
        .disabled(row.entry.file.isEmpty)

        Divider()

        Button("Check Episode Again…") {
            bridge.recheckPath(row.entry.file)
        }
        .disabled(!canRecheck)
    }

    private func performOnRow(action: () -> Void) {
        guard let currentIndex = bridge.findings.index(of: row.key) else {
            return
        }
        if bridge.selected != currentIndex || bridge.showingEpisode {
            bridge.select(index: currentIndex)
        }
        action()
    }
}
