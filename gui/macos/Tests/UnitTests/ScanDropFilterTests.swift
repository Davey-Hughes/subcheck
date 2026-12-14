import Foundation
import XCTest
import SubcheckCore

final class ScanDropFilterTests: XCTestCase {
    @MainActor
    func testFilterDroppableScanPathsNormalizesDeduplicatesAndFilters() throws {
        let fm = FileManager.default
        let rootURL = fm.temporaryDirectory
            .appendingPathComponent("ScanDropFilterTests-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: rootURL, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: rootURL) }

        let rootPath = URL(fileURLWithPath: rootURL.path).standardized.path
        let showDirURL = rootURL.appendingPathComponent("Show A", isDirectory: true)
        let dotTxtDirURL = rootURL.appendingPathComponent("Folder.txt", isDirectory: true)
        try fm.createDirectory(at: showDirURL, withIntermediateDirectories: true)
        try fm.createDirectory(at: dotTxtDirURL, withIntermediateDirectories: true)

        let mkvLowerURL = rootURL.appendingPathComponent("ep01.mkv")
        let mkvUpperURL = showDirURL.appendingPathComponent("EP02.MKV")
        let mkvMixedURL = showDirURL.appendingPathComponent("ep03.Mkv")
        let srtURL = rootURL.appendingPathComponent("ep01.srt")
        let assURL = rootURL.appendingPathComponent("ep01.ass")
        let notesURL = rootURL.appendingPathComponent("notes.txt")
        let mp4URL = rootURL.appendingPathComponent("ep01.mp4")
        let bakURL = rootURL.appendingPathComponent("ep01.mkv.bak")
        let dotMkvURL = rootURL.appendingPathComponent(".mkv")

        for fileURL in [mkvLowerURL, mkvUpperURL, mkvMixedURL, srtURL, assURL, notesURL, mp4URL, bakURL, dotMkvURL] {
            XCTAssertTrue(fm.createFile(atPath: fileURL.path, contents: Data()), "Failed to create \(fileURL.path)")
        }

        let missingMkvURL = rootURL.appendingPathComponent("missing.mkv")
        let missingDirURL = rootURL.appendingPathComponent("missing-dir", isDirectory: true)

        let linkDirURL = rootURL.appendingPathComponent("link-dir")
        let linkMkvURL = rootURL.appendingPathComponent("link.mkv")
        let brokenMkvURL = rootURL.appendingPathComponent("broken.mkv")
        try fm.createSymbolicLink(atPath: linkDirURL.path, withDestinationPath: showDirURL.path)
        try fm.createSymbolicLink(atPath: linkMkvURL.path, withDestinationPath: mkvLowerURL.path)
        try fm.createSymbolicLink(atPath: brokenMkvURL.path, withDestinationPath: missingMkvURL.path)

        let showDir = showDirURL.path
        let dotTxtDir = dotTxtDirURL.path
        let mkvLower = mkvLowerURL.path
        let mkvUpper = mkvUpperURL.path
        let mkvMixed = mkvMixedURL.path
        let linkDir = linkDirURL.path
        let linkMkv = linkMkvURL.path
        XCTAssertEqual(URL(fileURLWithPath: rootPath).appendingPathComponent("Show A").path, showDir)

        let mixedURLs: [URL] = [
            URL(string: "https://example.com/remote.mkv")!,
            URL(fileURLWithPath: showDir + "/"),
            URL(fileURLWithPath: showDir),
            URL(fileURLWithPath: showDir + "/."),
            mkvLowerURL,
            URL(fileURLWithPath: mkvLower),
            srtURL,
            assURL,
            notesURL,
            mp4URL,
            bakURL,
            dotMkvURL,
            mkvUpperURL,
            missingMkvURL,
            missingDirURL,
            dotTxtDirURL,
            mkvMixedURL,
            linkDirURL,
            linkMkvURL,
            brokenMkvURL
        ]

        let filtered = SessionBridge.filterDroppableScanPaths(mixedURLs)
        XCTAssertEqual(filtered, [showDir, mkvLower, mkvUpper, dotTxtDir, mkvMixed, linkDir, linkMkv])

        let invalidURLs: [URL] = [
            notesURL,
            missingMkvURL,
            URL(string: "https://example.com/a.mkv")!,
            dotMkvURL,
            brokenMkvURL
        ]
        XCTAssertEqual(SessionBridge.filterDroppableScanPaths(invalidURLs), [])
    }

    @MainActor
    func testScanDirForPathReturnsSelfForDirParentForFileAndNilOtherwise() throws {
        let fm = FileManager.default
        let rootURL = fm.temporaryDirectory
            .appendingPathComponent("ScanDirForPathTests-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: rootURL, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: rootURL) }

        let rootPath = URL(fileURLWithPath: rootURL.path).standardized.path
        let showDirURL = rootURL.appendingPathComponent("Show A", isDirectory: true)
        try fm.createDirectory(at: showDirURL, withIntermediateDirectories: true)

        let mkvLowerURL = rootURL.appendingPathComponent("ep01.mkv")
        let mkvUpperURL = showDirURL.appendingPathComponent("EP02.MKV")
        XCTAssertTrue(fm.createFile(atPath: mkvLowerURL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: mkvUpperURL.path, contents: Data()))

        let showDir = showDirURL.path
        let mkvLower = mkvLowerURL.path
        let mkvUpper = mkvUpperURL.path
        let missingMkv = rootURL.appendingPathComponent("missing.mkv").path

        let linkDirURL = rootURL.appendingPathComponent("link-dir")
        let linkMkvURL = rootURL.appendingPathComponent("link.mkv")
        let brokenMkvURL = rootURL.appendingPathComponent("broken.mkv")
        try fm.createSymbolicLink(atPath: linkDirURL.path, withDestinationPath: showDirURL.path)
        try fm.createSymbolicLink(atPath: linkMkvURL.path, withDestinationPath: mkvUpperURL.path)
        try fm.createSymbolicLink(atPath: brokenMkvURL.path, withDestinationPath: missingMkv)

        let linkDir = linkDirURL.path
        let linkMkv = linkMkvURL.path
        let brokenMkv = brokenMkvURL.path

        XCTAssertEqual(SessionBridge.scanDirForPath(showDir + "/"), showDir)
        XCTAssertEqual(SessionBridge.scanDirForPath(showDir), showDir)
        XCTAssertEqual(SessionBridge.scanDirForPath(mkvUpper), showDir)
        XCTAssertEqual(SessionBridge.scanDirForPath(mkvLower), rootPath)
        XCTAssertEqual(SessionBridge.scanDirForPath(linkDir + "/"), linkDir)
        XCTAssertEqual(SessionBridge.scanDirForPath(linkDir), linkDir)
        XCTAssertEqual(SessionBridge.scanDirForPath(linkMkv), rootPath)
        XCTAssertNil(SessionBridge.scanDirForPath(brokenMkv))
        XCTAssertNil(SessionBridge.scanDirForPath(missingMkv))
        XCTAssertNil(SessionBridge.scanDirForPath(""))
        XCTAssertEqual(SessionBridge.scanDirForPath("/"), "/")
    }
}
