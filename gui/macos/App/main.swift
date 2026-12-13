import AppKit
import Darwin
import SubcheckCore

// 1. Import login shell environment first, strictly before any Cocoa/GCD/Swift threads exist.
let launchNote = importLoginEnvironment()
if let launchNote {
    fputs("subcheck-macos: \(launchNote)\n", stderr)
}

// 2. Override stale shell Vulkan ICD variables with bundled MoltenVK manifest while single-threaded.
_ = applyBundledVulkanICD(bundleResourceURL: Bundle.main.resourceURL)

// 3. Initialize AppKit and run the application loop.
let exitStatus: Int32 = MainActor.assumeIsolated {
    let app = NSApplication.shared
    let delegate = AppDelegate(launchNote: launchNote)
    app.delegate = delegate
    withExtendedLifetime(delegate) {
        app.run()
    }
    return delegate.exitCode
}

// 4. Wait for signal process-group cleanup before returning the process exit status.
fflush(stdout)
fflush(stderr)
SubcheckCore.finish()
Darwin.exit(exitStatus)
