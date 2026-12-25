import CLibMpv
import Darwin
import Foundation
import os
import SubcheckCore

/// Live `libmpv` backend driving `vo=gpu-next` + `gpu-context=macvk` into a `MetalVideoView`.
@MainActor
final class LibMpvBackend: MpvBackend {
    private enum MarshaledEvent: Sendable {
        case answer(replyID: UInt64, error: String?, value: MpvValue?)
        case playbackRestart
        case propertyChanged(name: String, value: MpvValue?)
        case endFile(MpvEndReason)
        case logMessage(prefix: String, text: String)
    }

    private final class PumpState: @unchecked Sendable {
        let handle: OpaquePointer
        private let stopLock = OSAllocatedUnfairLock(initialState: false)
        private let finished = DispatchSemaphore(value: 0)
        private var thread: Thread?

        init(handle: OpaquePointer) {
            self.handle = handle
        }

        var isStopping: Bool {
            stopLock.withLock { $0 }
        }

        func start(backend: LibMpvBackend) {
            let thread = Thread { [weak backend, self] in
                defer { self.finished.signal() }
                while !self.isStopping {
                    guard let eventPtr = mpv_wait_event(self.handle, -1) else {
                        continue
                    }
                    let event = eventPtr.pointee
                    if event.event_id == MPV_EVENT_NONE {
                        continue
                    }
                    if event.event_id == MPV_EVENT_SHUTDOWN {
                        break
                    }
                    if let copied = LibMpvBackend.marshalEvent(event) {
                        DispatchQueue.main.async { [weak backend] in
                            MainActor.assumeIsolated {
                                backend?.deliver(copied)
                            }
                        }
                    }
                }
            }
            thread.name = "subcheck.libmpv-events"
            thread.qualityOfService = .userInteractive
            self.thread = thread
            thread.start()
        }

        func stopAndJoin() {
            stopLock.withLock { $0 = true }
            mpv_wakeup(handle)
            if thread != nil {
                finished.wait()
                thread = nil
            }
        }
    }

    private static let pauseWatchID: UInt64 = 1

    private weak var videoView: MetalVideoView?
    private let metalLayer: SafeMetalLayer
    private var pump: PumpState?
    private var hasShutdown = false

    private(set) var isReady = false
    private(set) var initError: String?
    weak var delegate: (any MpvBackendDelegate)?
    var onLogMessage: ((String, String) -> Void)?

    /// `logLevel` is the least severe of mpv's own messages to ask for (`mpv_request_log_messages`).
    /// They go to `onLogMessage`, or with none set to stderr: by default warnings and errors, which
    /// are all there is to say why a video does not show.
    init(
        videoView: MetalVideoView,
        extraOptions: [(String, String)] = [],
        logLevel: String? = "warn"
    ) {
        self.videoView = videoView
        self.metalLayer = videoView.metalLayer

        setlocale(LC_NUMERIC, "C")
        guard let handle = mpv_create() else {
            failInit("mpv_create() returned nil")
            return
        }

        let configDir = Self.resolveConfigDir()
        var wid = videoView.windowID
        var timingOffset = 0.0

        var setupError: CInt = 0
        func check(_ code: CInt) -> Bool {
            if code < 0 {
                setupError = code
                return false
            }
            return true
        }

        let configured =
            check(mpv_set_option_string(handle, "config-dir", configDir)) &&
            check(mpv_set_option_string(handle, "config", "yes")) &&
            check(mpv_set_option(handle, "wid", MPV_FORMAT_INT64, &wid)) &&
            check(mpv_set_option_string(handle, "vo", "gpu-next")) &&
            check(mpv_set_option_string(handle, "gpu-api", "vulkan")) &&
            check(mpv_set_option_string(handle, "gpu-context", "macvk")) &&
            check(mpv_set_option_string(handle, "hwdec", "auto-safe")) &&
            check(mpv_set_option(handle, "video-timing-offset", MPV_FORMAT_DOUBLE, &timingOffset))

        if !configured {
            failInit(String(cString: mpv_error_string(setupError)))
            mpv_destroy(handle)
            return
        }

        for (name, value) in extraOptions {
            let err = mpv_set_option_string(handle, name, value)
            if err < 0 {
                failInit("option \(name): \(String(cString: mpv_error_string(err)))")
                mpv_destroy(handle)
                return
            }
        }

        if let logLevel {
            _ = mpv_request_log_messages(handle, logLevel)
        }

        let initCode = mpv_initialize(handle)
        if initCode < 0 {
            failInit(String(cString: mpv_error_string(initCode)))
            mpv_destroy(handle)
            return
        }

        _ = mpv_observe_property(handle, 0, "time-pos", MPV_FORMAT_DOUBLE)
        _ = mpv_observe_property(handle, 0, "vo-configured", MPV_FORMAT_FLAG)
        _ = mpv_observe_property(handle, Self.pauseWatchID, "pause", MPV_FORMAT_FLAG)

        let pump = PumpState(handle: handle)
        self.pump = pump
        pump.start(backend: self)

        isReady = true
    }

    isolated deinit {
        shutdown()
    }

    func getProperty(_ name: String, replyID: UInt64) {
        guard let handle = pump?.handle, !hasShutdown else {
            dispatchAsyncError(replyID: replyID, message: "property unavailable")
            return
        }
        let code = mpv_get_property_async(handle, replyID, name, MPV_FORMAT_NODE)
        if code < 0 {
            dispatchAsyncError(replyID: replyID, message: String(cString: mpv_error_string(code)))
        }
    }

    func setProperty(_ name: String, value: MpvValue, replyID: UInt64) {
        guard let handle = pump?.handle, !hasShutdown else {
            dispatchAsyncError(replyID: replyID, message: "property unavailable")
            return
        }
        let code: CInt
        switch value {
        case let .bool(flag):
            var node = mpv_node()
            node.format = MPV_FORMAT_FLAG
            node.u.flag = flag ? 1 : 0
            code = mpv_set_property_async(handle, replyID, name, MPV_FORMAT_NODE, &node)
        case let .int(number):
            var node = mpv_node()
            node.format = MPV_FORMAT_INT64
            node.u.int64 = number
            code = mpv_set_property_async(handle, replyID, name, MPV_FORMAT_NODE, &node)
        case let .double(number):
            var node = mpv_node()
            node.format = MPV_FORMAT_DOUBLE
            node.u.double_ = number
            code = mpv_set_property_async(handle, replyID, name, MPV_FORMAT_NODE, &node)
        case let .string(text):
            code = text.withCString { cStr in
                var node = mpv_node()
                node.format = MPV_FORMAT_STRING
                node.u.string = UnsafeMutablePointer(mutating: cStr)
                return mpv_set_property_async(handle, replyID, name, MPV_FORMAT_NODE, &node)
            }
        }
        if code < 0 {
            dispatchAsyncError(replyID: replyID, message: String(cString: mpv_error_string(code)))
        }
    }

    func command(_ args: [String], replyID: UInt64) {
        guard let handle = pump?.handle, !hasShutdown else {
            dispatchAsyncError(replyID: replyID, message: "error running command")
            return
        }
        let cStrings = args.map { strdup($0) }
        defer {
            for ptr in cStrings {
                free(ptr)
            }
        }
        var pointers: [UnsafePointer<CChar>?] = cStrings.map { UnsafePointer($0) }
        pointers.append(nil)
        let code = pointers.withUnsafeMutableBufferPointer { buf in
            mpv_command_async(handle, replyID, buf.baseAddress)
        }
        if code < 0 {
            dispatchAsyncError(replyID: replyID, message: String(cString: mpv_error_string(code)))
        }
    }

    func refreshPauseObserve() {
        guard let handle = pump?.handle, !hasShutdown else { return }
        _ = mpv_unobserve_property(handle, Self.pauseWatchID)
        _ = mpv_observe_property(handle, Self.pauseWatchID, "pause", MPV_FORMAT_FLAG)
    }

    /// Sends `stop` asynchronously so `PlayerPort.whenFileEnds` can still query `path` and await `endFile`.
    func stop() {
        guard let handle = pump?.handle, !hasShutdown else { return }
        "stop".withCString { cStr in
            var args: [UnsafePointer<CChar>?] = [cStr, nil]
            _ = args.withUnsafeMutableBufferPointer { buf in
                mpv_command_async(handle, 0, buf.baseAddress)
            }
        }
    }

    /// Synchronously reads a property value for diagnostics and integration checks.
    func readPropertySync(_ name: String) -> MpvValue? {
        guard let handle = pump?.handle, !hasShutdown else { return nil }
        var node = mpv_node()
        let code = mpv_get_property(handle, name, MPV_FORMAT_NODE, &node)
        guard code >= 0 else { return nil }
        defer { mpv_free_node_contents(&node) }
        return Self.extractNode(node)
    }

    /// Joins the `mpv_wait_event` thread and terminates the `mpv_handle` cleanly.
    func shutdown() {
        guard !hasShutdown else { return }
        hasShutdown = true
        isReady = false
        videoView?.isShowingVideo = false

        guard let pump else { return }
        self.pump = nil
        pump.stopAndJoin()
        mpv_terminate_destroy(pump.handle)

        // Keep `metalLayer` alive until any `dispatch_async(main)` KVO deregistration from
        // `mac_vk_uninit` (`MPVMetalLayerObserver.invalidate`) has drained.
        let retainedLayer = metalLayer
        DispatchQueue.main.async {
            _ = retainedLayer
        }
    }

    private func deliver(_ event: MarshaledEvent) {
        guard !hasShutdown else { return }
        switch event {
        case let .answer(replyID, error, value):
            delegate?.mpvAnswered(replyID: replyID, error: error, value: value)
        case .playbackRestart:
            delegate?.mpvPlaybackRestart()
        case let .propertyChanged(name, value):
            switch name {
            case "time-pos":
                delegate?.mpvTimePosChanged(value?.doubleValue)
            case "pause":
                if let paused = value?.boolValue {
                    delegate?.mpvPauseChanged(paused)
                }
            case "vo-configured":
                let configured = value?.boolValue ?? false
                videoView?.isShowingVideo = configured
                delegate?.mpvVoConfiguredChanged(configured)
            default:
                break
            }
        case let .endFile(reason):
            delegate?.mpvEndFile(reason)
        case let .logMessage(prefix, text):
            if let onLogMessage {
                onLogMessage(prefix, text)
            } else {
                // mpv ends each message with its newline.
                fputs("subcheck-macos: mpv: [\(prefix)] \(text)", stderr)
            }
        }
    }

    // Why libmpv could not be set up: kept in `initError`, and said on stderr, as nothing else
    // says it. The window only waits out an open and reports that no video came.
    private func failInit(_ why: String) {
        initError = why
        fputs("subcheck-macos: libmpv could not start: \(why)\n", stderr)
    }

    private func dispatchAsyncError(replyID: UInt64, message: String) {
        guard replyID != 0 else { return }
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.hasShutdown else { return }
                self.delegate?.mpvAnswered(replyID: replyID, error: message, value: nil)
            }
        }
    }

    private static func resolveConfigDir() -> String {
        if let override = ProcessInfo.processInfo.environment["SUBCHECK_MPV_CONFIG_DIR"],
           !override.isEmpty {
            return override
        }
        let appSupport = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support", isDirectory: true)
        return appSupport.appendingPathComponent("subcheck/mpv", isDirectory: true).path
    }

    private nonisolated static func marshalEvent(_ event: mpv_event) -> MarshaledEvent? {
        switch event.event_id {
        case MPV_EVENT_GET_PROPERTY_REPLY:
            let replyID = event.reply_userdata
            if event.error < 0 {
                return .answer(
                    replyID: replyID,
                    error: String(cString: mpv_error_string(event.error)),
                    value: nil
                )
            }
            let value: MpvValue?
            if let propPtr = event.data?.assumingMemoryBound(to: mpv_event_property.self) {
                let prop = propPtr.pointee
                value = extractValue(format: prop.format, data: prop.data)
            } else {
                value = nil
            }
            return .answer(replyID: replyID, error: nil, value: value)

        case MPV_EVENT_SET_PROPERTY_REPLY:
            let error = event.error < 0 ? String(cString: mpv_error_string(event.error)) : nil
            return .answer(replyID: event.reply_userdata, error: error, value: nil)

        case MPV_EVENT_COMMAND_REPLY:
            let error = event.error < 0 ? String(cString: mpv_error_string(event.error)) : nil
            var value: MpvValue?
            if error == nil, let cmdPtr = event.data?.assumingMemoryBound(to: mpv_event_command.self) {
                value = extractNode(cmdPtr.pointee.result)
            }
            return .answer(replyID: event.reply_userdata, error: error, value: value)

        case MPV_EVENT_PLAYBACK_RESTART:
            return .playbackRestart

        case MPV_EVENT_PROPERTY_CHANGE:
            guard let propPtr = event.data?.assumingMemoryBound(to: mpv_event_property.self) else {
                return nil
            }
            let prop = propPtr.pointee
            guard let namePtr = prop.name else {
                return nil
            }
            let name = String(cString: namePtr)
            let value = extractValue(format: prop.format, data: prop.data)
            return .propertyChanged(name: name, value: value)

        case MPV_EVENT_END_FILE:
            guard let endPtr = event.data?.assumingMemoryBound(to: mpv_event_end_file.self) else {
                return .endFile(.stopped)
            }
            let reason: MpvEndReason = switch endPtr.pointee.reason {
            case MPV_END_FILE_REASON_EOF:
                .eof
            case MPV_END_FILE_REASON_ERROR:
                .error
            default:
                .stopped
            }
            return .endFile(reason)

        case MPV_EVENT_LOG_MESSAGE:
            guard let msgPtr = event.data?.assumingMemoryBound(to: mpv_event_log_message.self) else {
                return nil
            }
            let msg = msgPtr.pointee
            let prefix = msg.prefix.map { String(cString: $0) } ?? ""
            let text = msg.text.map { String(cString: $0) } ?? ""
            return .logMessage(prefix: prefix, text: text)

        default:
            return nil
        }
    }

    private nonisolated static func extractValue(
        format: mpv_format,
        data: UnsafeMutableRawPointer?
    ) -> MpvValue? {
        guard let data else { return nil }
        switch format {
        case MPV_FORMAT_NONE:
            return nil
        case MPV_FORMAT_FLAG:
            return .bool(data.assumingMemoryBound(to: CInt.self).pointee != 0)
        case MPV_FORMAT_INT64:
            return .int(data.assumingMemoryBound(to: Int64.self).pointee)
        case MPV_FORMAT_DOUBLE:
            return .double(data.assumingMemoryBound(to: Double.self).pointee)
        case MPV_FORMAT_STRING, MPV_FORMAT_OSD_STRING:
            guard let cStr = data.assumingMemoryBound(to: UnsafePointer<CChar>?.self).pointee else {
                return nil
            }
            return .string(String(cString: cStr))
        case MPV_FORMAT_NODE:
            return extractNode(data.assumingMemoryBound(to: mpv_node.self).pointee)
        default:
            return nil
        }
    }

    private nonisolated static func extractNode(_ node: mpv_node) -> MpvValue? {
        switch node.format {
        case MPV_FORMAT_NONE:
            return nil
        case MPV_FORMAT_FLAG:
            return .bool(node.u.flag != 0)
        case MPV_FORMAT_INT64:
            return .int(node.u.int64)
        case MPV_FORMAT_DOUBLE:
            return .double(node.u.double_)
        case MPV_FORMAT_STRING:
            guard let cStr = node.u.string else { return nil }
            return .string(String(cString: cStr))
        default:
            return nil
        }
    }
}
