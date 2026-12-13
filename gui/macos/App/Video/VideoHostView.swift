import AppKit
import SwiftUI

/// Container `NSView` owned by `VideoHostView` so reparenting `MetalVideoView` never steals it from pop-out.
final class VideoHostContainerView: NSView {
    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.backgroundColor = CGColor.black
        setContentHuggingPriority(.defaultLow, for: .horizontal)
        setContentHuggingPriority(.defaultLow, for: .vertical)
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        setContentCompressionResistancePriority(.defaultLow, for: .vertical)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }
}

/// Hosts the single shared `MetalVideoView` inside SwiftUI when `!videoOut`.
struct VideoHostView: NSViewRepresentable {
    let videoView: MetalVideoView
    var isEmbedded: Bool = true

    func makeNSView(context: Context) -> VideoHostContainerView {
        let container = VideoHostContainerView(frame: .zero)
        if isEmbedded {
            videoView.embed(in: container)
        }
        return container
    }

    func updateNSView(_ nsView: VideoHostContainerView, context: Context) {
        if isEmbedded {
            videoView.embed(in: nsView)
        }
    }

    func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView: VideoHostContainerView,
        context: Context
    ) -> CGSize? {
        proposal.replacingUnspecifiedDimensions()
    }

    static func dismantleNSView(_ nsView: VideoHostContainerView, coordinator: ()) {
        // Only detach a MetalVideoView that this container still holds; if PopOutVideoWindowController
        // already reparented it elsewhere, `superview` is no longer `nsView`.
        for subview in nsView.subviews where subview is MetalVideoView {
            subview.removeFromSuperview()
        }
    }
}
