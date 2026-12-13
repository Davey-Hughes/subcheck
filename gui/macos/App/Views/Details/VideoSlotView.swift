import AppKit
import SubcheckCore
import SwiftUI

/// Non-hit-testing status overlays shared between embedded `VideoSlotView` and `PopOutVideoWindowController`.
struct VideoOverlayView: View {
    let bridge: SessionBridge
    let windowTextSize: Double?

    var body: some View {
        ZStack {
            if bridge.player.isShowingVideo {
                playStatePill
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                    .padding(8)
                    .allowsHitTesting(false)
            }

            if bridge.videoLoading {
                loadingOverlay
                    .allowsHitTesting(false)
            }

            if !bridge.player.isShowingVideo && !bridge.videoLoading {
                Text("Show in Video, or press O")
                    .font(FindingRowFormatting.font(size: windowTextSize))
                    .foregroundStyle(Color.white.opacity(0.7))
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 8)
                    .padding(.bottom, 8)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                    .allowsHitTesting(false)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .allowsHitTesting(false)
    }

    private var playStatePill: some View {
        let isPaused = bridge.showsPlay
        return ZStack {
            RoundedRectangle(cornerRadius: 4)
                .fill(Color.black.opacity(0.55))

            Image(systemName: isPaused ? "pause.fill" : "play.fill")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: 28, height: 28)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(isPaused ? "Paused" : "Playing")
    }

    private var loadingOverlay: some View {
        ProgressView()
            .progressViewStyle(.circular)
            .controlSize(.regular)
            .padding(8)
            .background(
                RoundedRectangle(cornerRadius: 6)
                    .fill(Color(nsColor: .windowBackgroundColor).opacity(0.85))
            )
            .accessibilityLabel("Loading video")
    }
}

/// Non-hit-testing `NSHostingView` sized passively so pop-out overlays never capture clicks or constrain window size.
@MainActor
private final class NonHitTestingOverlayHostingView<Content: View>: NSHostingView<Content> {
    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}

/// Live-updating non-hit-testing overlay hosted above `videoSlot` inside `PopOutVideoWindowController`.
struct PopOutVideoOverlayView: View {
    let bridge: SessionBridge
    let settings: AppSettings

    @MainActor
    static func makeHostingView(
        bridge: SessionBridge,
        settings: AppSettings
    ) -> NSView {
        let hostingView = NonHitTestingOverlayHostingView(
            rootView: PopOutVideoOverlayView(bridge: bridge, settings: settings)
        )
        hostingView.sizingOptions = []
        hostingView.wantsLayer = true
        hostingView.layer?.backgroundColor = NSColor.clear.cgColor
        hostingView.setContentHuggingPriority(.defaultLow, for: .horizontal)
        hostingView.setContentHuggingPriority(.defaultLow, for: .vertical)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        hostingView.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        return hostingView
    }

    var body: some View {
        VideoOverlayView(
            bridge: bridge,
            windowTextSize: settings.windowTextSize
        )
    }
}

/// 16:9 black video slot hosting the shared `MetalVideoView` and status overlays when embedded.
struct VideoSlotView: View {
    let bridge: SessionBridge
    let metalVideoView: MetalVideoView
    let isVideoOut: Bool
    let windowTextSize: Double?

    var body: some View {
        ZStack {
            Color.black

            VideoHostView(videoView: metalVideoView, isEmbedded: !isVideoOut)

            VideoOverlayView(bridge: bridge, windowTextSize: windowTextSize)
        }
        .clipped()
    }
}
