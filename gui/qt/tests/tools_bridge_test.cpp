// End-to-end tests for TimingReportBridge and ExtractBridge against real fixture MKVs,
// including NAS-stall-safe close/teardown, generation-guarded track inspection, selection
// reconciliation on filter toggle, and QML module type registration.
#include "extract_bridge.h"
#include "offscreen_main.h"
#include "timing_report_bridge.h"
#include "timing_report_model.h"

#include <QClipboard>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QQmlComponent>
#include <QQmlEngine>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/QQmlExtensionPlugin>

#include <fcntl.h>
#include <memory>
#include <stdexcept>
#include <sys/stat.h>
#include <unistd.h>

Q_IMPORT_QML_PLUGIN(SubcheckPlugin)

namespace {

class ThrowingToolCloseBridge : public TimingReportBridge {
public:
    using TimingReportBridge::TimingReportBridge;
    bool closeCalled = false;

protected:
    void closeToolRun(subcheck_ffi::ToolRun &) override {
        closeCalled = true;
        throw std::runtime_error("close panicked");
    }
};

QString fixturePath(const QString &name) {
    return QDir::cleanPath(QStringLiteral(SUBCHECK_FIXTURES_DIR) + QLatin1Char('/') + name);
}

QByteArray readAllBytes(const QString &path) {
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return {};
    }
    return file.readAll();
}

void unblockFifo(const QString &fifoPath) {
    const int fd = ::open(QFile::encodeName(fifoPath).constData(), O_WRONLY | O_NONBLOCK);
    if (fd >= 0) {
        ::close(fd);
    }
}

} // namespace

class ToolsBridgeTest : public QObject {
    Q_OBJECT

private slots:
    void timingTargetManagementAndDeduplication() {
        TimingReportBridge bridge;
        QSignalSpy targetsSpy(&bridge, &TimingReportBridge::targetsChanged);
        QSignalSpy langsSpy(&bridge, &TimingReportBridge::langsTextChanged);

        // Starting with empty targets sets a status prompt without launching a run.
        bridge.start();
        QVERIFY(!bridge.running());
        QVERIFY(!bridge.statusText().isEmpty());

        // An empty directory completes cleanly with 0 files and no errors.
        {
            QTemporaryDir emptyDir;
            QVERIFY(emptyDir.isValid());
            TimingReportBridge emptyBridge;
            emptyBridge.setTargets({emptyDir.path()});
            emptyBridge.start();
            QVERIFY(QTest::qWaitFor([&] { return !emptyBridge.running(); }, 10000));
            QCOMPARE(emptyBridge.fileCount(), 0);
            QCOMPARE(emptyBridge.totalCount(), 0);
            QCOMPARE(emptyBridge.statusText(), "No MKV files found.");
        }

        // Checking only a nonexistent path surfaces the discovery error in statusText.
        {
            TimingReportBridge missingBridge;
            missingBridge.setTargets({fixturePath("does-not-exist.mkv")});
            missingBridge.start();
            QVERIFY(QTest::qWaitFor([&] { return !missingBridge.running(); }, 10000));
            QCOMPARE(missingBridge.fileCount(), 0);
            QCOMPARE(missingBridge.errorCount(), 1);
            QCOMPARE(missingBridge.errors().size(), 1);
            QCOMPARE(missingBridge.summaryText(), "0 files · 1 error");
            QVERIFY2(missingBridge.statusText().contains("does-not-exist.mkv"),
                     qPrintable(missingBridge.statusText()));
            QCOMPARE(missingBridge.statusText(), missingBridge.errors().constFirst());
        }

        const QString t1 = fixturePath("timing.mkv");
        const QString t2 = fixturePath("audio.mkv");

        bridge.addPaths({t1, "", t1, t2});
        QCOMPARE(targetsSpy.count(), 1);
        QCOMPARE(bridge.targets(), (QStringList{t1, t2}));

        bridge.removeTarget(0);
        QCOMPARE(bridge.targets(), (QStringList{t2}));
        bridge.removeTarget(99);
        QCOMPARE(bridge.targets(), (QStringList{t2}));

        bridge.setTargets({t1, t2, t1});
        QCOMPARE(bridge.targets(), (QStringList{t1, t2}));
        bridge.setTargets({t1, t2});
        QCOMPARE(targetsSpy.count(), 3);

        bridge.setLangsText("eng, jpn");
        QCOMPARE(langsSpy.count(), 1);
        bridge.setLangsText("eng, jpn");
        QCOMPARE(langsSpy.count(), 1);
        QCOMPARE(bridge.langsText(), "eng, jpn");

        bridge.clearTargets();
        bridge.clearTargets();
        QCOMPARE(bridge.targets(), QStringList{});
    }

    // Runs TimingReportBridge against timing.mkv, audio.mkv (0 text subtitle tracks), and a
    // nonexistent path; checks counts, selectedDetail, selection reconciliation on issuesOnly,
    // copy/save, and errors.
    void timingBridgeRunsChecksCountsSelectionCopyAndSave() {
        TimingReportBridge bridge;
        QSignalSpy runningSpy(&bridge, &TimingReportBridge::runningChanged);

        const QString timingMkv = fixturePath("timing.mkv");
        const QString audioMkv = fixturePath("audio.mkv");
        const QString missingMkv = fixturePath("does-not-exist.mkv");
        bridge.setTargets({timingMkv, audioMkv, missingMkv});

        bridge.start();
        QVERIFY(bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(runningSpy.count(), 2);

        QCOMPARE(bridge.totalCount(), 2);
        QCOMPARE(bridge.doneCount(), 2);
        QCOMPARE(bridge.fileCount(), 2);
        QCOMPARE(bridge.shiftedCount(), 2);
        QCOMPARE(bridge.partialCount(), 0);
        QCOMPARE(bridge.conflictCount(), 0);
        QCOMPARE(bridge.unclearCount(), 0);
        QCOMPARE(bridge.inSyncCount(), 1);
        QCOMPARE(bridge.errorCount(), 1);
        QCOMPARE(bridge.syncCommandCount(), 2);
        QCOMPARE(bridge.warnings(), QStringList{});
        QCOMPARE(bridge.errors().size(), 1);
        QVERIFY(bridge.errors()[0].contains("does-not-exist.mkv"));
        QVERIFY(!bridge.summaryText().isEmpty());
        QVERIFY(!bridge.statusText().isEmpty());

        // timing.mkv has 4 tracks, audio.mkv has 1 empty-file row -> 5 selectable rows, 2 issues.
        QCOMPARE(bridge.totalSelectableCount(), 5);
        QCOMPARE(bridge.issueSelectableCount(), 2);

        // Header/out-of-range selectRow calls do not leave selection on a header; selectRow(-1)
        // clears selection cleanly.
        TimingReportFilterModel *rows = bridge.rows();
        QVERIFY(rows != nullptr);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(0);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(999);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(-1);
        QCOMPARE(bridge.selectedRow(), -1);
        QVERIFY(bridge.selectedDetail().isEmpty());
        bridge.selectRow(rows->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("isEmptyFile").toBool(), true);

        // Step across audio.mkv -> timing.mkv track 1 -> track 2 -> track 4.
        bridge.stepSelection(1);
        const int timingTrack1Row = bridge.selectedRow();
        QCOMPARE(bridge.selectedDetail().value("trackId").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "inSync");

        bridge.stepSelection(1);
        const QVariantMap track2 = bridge.selectedDetail();
        QCOMPARE(track2.value("trackId").toInt(), 2);
        QCOMPARE(track2.value("offsetHeaders").toStringList(),
                 (QStringList{"-3", "-2", "-1", "0", "+1", "+2", "+3"}));
        const QVariantList styleRows = track2.value("styleRows").toList();
        QVERIFY(!styleRows.isEmpty());
        const QVariantMap style0 = styleRows[0].toMap();
        QCOMPARE(style0.value("style").toString(), "Default");
        QCOMPARE(style0.value("used").toBool(), true);
        QCOMPARE(style0.value("counts").toList().size(), 7);

        bridge.stepSelection(2);
        const QVariantMap track4 = bridge.selectedDetail();
        QCOMPARE(track4.value("trackId").toInt(), 4);
        QCOMPARE(track4.value("ownVerdictLabel").toString(), "too few lines");
        QVERIFY(track4.value("sharedNote").toString().contains("timed as track 2"));
        QCOMPARE(track4.value("syncCommand").toString(), "mkvmerge --sync 4:-500");
        QCOMPARE(track4.value("offsetHeaders").toStringList(),
                 (QStringList{"-3", "-2", "-1", "0", "+1", "+2", "+3"}));

        // Selecting clean track 1 then enabling issuesOnly moves selection to the first remaining
        // issue row (track 2) rather than leaving it on a header or stale index.
        bridge.selectRow(timingTrack1Row);
        QCOMPARE(bridge.selectedDetail().value("trackId").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "inSync");

        QSignalSpy issuesSpy(&bridge, &TimingReportBridge::issuesOnlyChanged);
        bridge.setIssuesOnly(true);
        QCOMPARE(issuesSpy.count(), 1);
        QVERIFY(bridge.issuesOnly());
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        QVERIFY(!rows->data(rows->index(bridge.selectedRow(), 0), TimingReportModel::IsHeaderRole)
                     .toBool());
        QCOMPARE(bridge.selectedDetail().value("trackId").toInt(), 2);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "shifted");

        // Clipboard helpers.
        bridge.copyText("custom snippet");
        QCOMPARE(QGuiApplication::clipboard()->text(), "custom snippet");

        bridge.copyAllSyncCommands();
        QCOMPARE(QGuiApplication::clipboard()->text(),
                 "# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500");

        bridge.copyFullReport();
        const QString fullReport = QGuiApplication::clipboard()->text();
        QVERIFY(fullReport.contains("timing.mkv"));
        QVERIFY(fullReport.contains("audio.mkv"));
        QVERIFY(fullReport.contains("no text subtitle tracks to check"));
        QVERIFY(fullReport.contains("mkvmerge --sync 4:-500"));
        QVERIFY(!fullReport.contains("keyframes"));
        QVERIFY(!fullReport.contains("style"));

        // Save verbose report atomically via QSaveFile.
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString reportPath = dir.filePath("timing-report.txt");
        bridge.saveReport(QUrl::fromLocalFile(reportPath));
        const QString saved = QString::fromUtf8(readAllBytes(reportPath));
        QVERIFY(saved.contains("timing.mkv"));
        QVERIFY(saved.contains("keyframes"));
        QVERIFY(saved.contains("style"));
        QVERIFY(saved.contains("Default"));
        QVERIFY(saved.contains("used"));
        QVERIFY(saved.contains("no text subtitle tracks to check"));
        QVERIFY(bridge.statusText().contains(QDir::toNativeSeparators(reportPath)));

        // Reporting error on unwritable path or non-local URL without crashing.
        const QString badPath = dir.filePath("missing-subdir/report.txt");
        QVERIFY(!bridge.saveReport(QUrl::fromLocalFile(badPath)));
        QVERIFY(!QFileInfo::exists(badPath));
        QVERIFY(bridge.statusText().contains("Failed to save report"));
        QVERIFY(!bridge.saveReport(QUrl(QStringLiteral("http://example.com/report.txt"))));
        QVERIFY(bridge.statusText().contains("Failed to save report"));
    }

    // File-level errors stay visible under issuesOnly, while running with issuesOnly on a file
    // that has zero issues clears selection to -1.
    void timingBridgeFileErrorVisibilityAndEmptyFilterSelectionClear() {
        // Corrupt MKV (file open error) + track-level read error (patched track 1 block).
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString emptyPath = dir.filePath("audio.mkv");
        QVERIFY(QFile::copy(fixturePath("audio.mkv"), emptyPath));
        const QString corruptPath = dir.filePath("corrupt.mkv");
        {
            QFile corrupt(corruptPath);
            QVERIFY(corrupt.open(QIODevice::WriteOnly));
            corrupt.write("not a Matroska file");
        }
        const QString badTrackPath = dir.filePath("badtrack.mkv");
        {
            QByteArray bytes = readAllBytes(fixturePath("timing.mkv"));
            const QByteArray header = QByteArray::fromHex("A0B0A1AA82");
            const qsizetype idx = bytes.indexOf(header);
            QVERIFY(idx >= 0);
            bytes[idx + 4] = '\0';
            QFile badTrack(badTrackPath);
            QVERIFY(badTrack.open(QIODevice::WriteOnly));
            QCOMPARE(badTrack.write(bytes), bytes.size());
        }

        TimingReportBridge bridge;
        bridge.setTargets({emptyPath, badTrackPath, corruptPath});
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.fileCount(), 3);
        QCOMPARE(bridge.errorCount(), 2);
        QCOMPARE(bridge.totalSelectableCount(), 6);
        QCOMPARE(bridge.issueSelectableCount(), 4);

        // Select the audio.mkv empty-file row, then enable issuesOnly: audio.mkv hides and
        // selection moves onto badtrack.mkv's track 1 readError row.
        bridge.selectRow(bridge.rows()->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("isEmptyFile").toBool(), true);

        bridge.setIssuesOnly(true);
        QVERIFY(bridge.rows()->rowCount() > 0);
        QCOMPARE(bridge.selectedRow(), bridge.rows()->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "readError");
        QVERIFY(bridge.selectedDetail().value("verdictLabel").toString().contains("cannot read:"));

        // Step to corrupt.mkv's file-level error row and confirm it stays visible under issuesOnly.
        bridge.stepSelection(3);
        QCOMPARE(bridge.selectedDetail().value("isError").toBool(), true);
        QVERIFY(bridge.selectedDetail().value("errorText").toString().contains("parse error"));

        // Run against audio.mkv alone while issuesOnly is true -> selectedRow resets to -1.
        bridge.setTargets({fixturePath("audio.mkv")});
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.rows()->rowCount(), 0);
        QCOMPARE(bridge.selectedRow(), -1);
        QVERIFY(bridge.selectedDetail().isEmpty());
    }

    void timingBridgeLanguageFilterAndCancel() {
        TimingReportBridge langBridge;
        langBridge.setTargets({fixturePath("multi.mkv")});
        langBridge.setLangsText("jpn");
        langBridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !langBridge.running(); }, 10000));
        QCOMPARE(langBridge.totalSelectableCount(), 1);
        QCOMPARE(langBridge.selectedDetail().value("trackId").toInt(), 3);
        QCOMPARE(langBridge.selectedDetail().value("verdictKind").toString(), "unsupported");

        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 100; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        TimingReportBridge cancelBridge;
        cancelBridge.setTargets(many);
        cancelBridge.start();
        QVERIFY(cancelBridge.running());
        QVERIFY(QTest::qWaitFor([&] { return cancelBridge.totalCount() == 100; }, 10000));
        cancelBridge.cancel();
        QVERIFY(cancelBridge.cancelling() || !cancelBridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !cancelBridge.running(); }, 10000));
        QVERIFY(!cancelBridge.cancelling());
        QVERIFY(cancelBridge.doneCount() < 100);
        QVERIFY(cancelBridge.statusText().startsWith("Cancelled after"));
    }

    // closeRun() and ~TimingReportBridge() unblock and return promptly during an active ToolRun
    // without waiting for remaining files to finish.
    void timingBridgeCloseRunUnblocksActiveRunPromptly() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 200; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        auto bridge = std::make_unique<TimingReportBridge>();
        bridge->setTargets(many);
        bridge->start();
        QVERIFY(QTest::qWaitFor([&] { return bridge->doneCount() >= 1; }, 10000));
        QVERIFY(bridge->running());

        QElapsedTimer timer;
        timer.start();
        bridge->closeRun();
        QVERIFY(!bridge->running());
        QVERIFY(!bridge->cancelling());
        bridge.reset();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY2(elapsedMs < 500, qPrintable(QStringLiteral("closeRun took %1 ms").arg(elapsedMs)));
    }

    // A close() that throws and times out detaching the reader must clear Relay::to before
    // ~TimingReportBridge() destroys the bridge, so late reader posts never UAF.
    void timingBridgeDetachedReaderAfterThrowingCloseDoesNotTouchDestroyedBridge() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 300; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        auto bridge = std::make_unique<ThrowingToolCloseBridge>();
        bridge->setTargets(many);
        bridge->start();
        QVERIFY(QTest::qWaitFor([&] { return bridge->doneCount() >= 1; }, 10000));
        QVERIFY(bridge->running());

        QElapsedTimer timer;
        timer.start();
        bridge->closeRun();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY(bridge->closeCalled);
        QVERIFY2(elapsedMs < 1500,
                 qPrintable(QStringLiteral("closeRun took %1 ms").arg(elapsedMs)));
        QVERIFY(!bridge->running());
        QVERIFY(!bridge->cancelling());

        // Destroy the bridge while the detached reader thread is still iterating the remaining
        // files and attempting to post events, then give the reader time to drain and exit.
        bridge.reset();
        QTest::qWait(1500);
    }

    void extractBridgeInspectsSelectsTracksAndExtracts() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString multiMkv = fixturePath("multi.mkv");

        ExtractBridge bridge;
        bridge.reset(multiMkv);
        QVERIFY(bridge.inspecting());
        QVERIFY(!bridge.canExtract());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));

        QCOMPARE(bridge.sourcePath(), multiMkv);
        QCOMPARE(bridge.truncatedWarning(), "");
        QCOMPARE(bridge.tracks().size(), 3);
        QCOMPARE(bridge.selectedTrackIndex(), 0);
        QCOMPARE(bridge.outputCustomized(), false);
        QCOMPARE(bridge.outputPath(),
                 QDir::cleanPath(QFileInfo(multiMkv).absolutePath() + "/multi.track1.ass"));

        bridge.selectTrack(1);
        QCOMPARE(bridge.selectedTrackIndex(), 1);
        QCOMPARE(bridge.outputPath(),
                 QDir::cleanPath(QFileInfo(multiMkv).absolutePath() + "/multi.track2.ass"));

        const QString customOut = dir.filePath("extracted.ass");
        bridge.setOutputFile(customOut);
        QCOMPARE(bridge.outputCustomized(), true);
        QCOMPARE(bridge.outputPath(), customOut);
        QCOMPARE(bridge.outputExists(), false);
        QCOMPARE(bridge.canExtract(), true);

        // Changing track after setOutputFile preserves the custom output path.
        bridge.selectTrack(0);
        QCOMPARE(bridge.selectedTrackIndex(), 0);
        QCOMPARE(bridge.outputPath(), customOut);

        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QVERIFY(bridge.statusMessage().contains("Extracted"));
        QVERIFY(QFileInfo::exists(customOut));
        QCOMPARE(readAllBytes(customOut), readAllBytes(fixturePath("expected/multi.track1.ass")));

        // Re-extracting to existing file is blocked until overwrite = true.
        QCOMPARE(bridge.outputExists(), true);
        QCOMPARE(bridge.overwrite(), false);
        QCOMPARE(bridge.canExtract(), false);
        bridge.extract();
        QVERIFY(bridge.statusIsError());

        bridge.setOverwrite(true);
        QCOMPARE(bridge.canExtract(), true);
        bridge.selectTrack(1);
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QCOMPARE(readAllBytes(customOut), readAllBytes(fixturePath("expected/multi.track2.ass")));

        // Removing the file and calling refreshOutputExists clears outputExists.
        QVERIFY(QFile::remove(customOut));
        bridge.refreshOutputExists();
        QCOMPARE(bridge.outputExists(), false);
        bridge.refreshOutputExists();

        // Extracting to an unwritable directory surfaces ExtractOutcome::kErr cleanly.
        bridge.setOutputFile(dir.filePath("missing-subdir/out.ass"));
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(bridge.statusIsError());
        QVERIFY(!bridge.statusMessage().isEmpty());

        // Resetting with empty path clears all state and disables extract.
        bridge.setOverwrite(true);
        bridge.setOverwrite(true);
        bridge.selectTrack(-1);
        bridge.selectTrack(99);
        bridge.reset("");
        QCOMPARE(bridge.sourcePath(), "");
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QCOMPARE(bridge.outputPath(), "");
        QCOMPARE(bridge.outputCustomized(), false);
        QCOMPARE(bridge.overwrite(), false);
        QVERIFY(!bridge.canExtract());
        bridge.extract();
        QVERIFY(bridge.statusIsError());
    }

    // 0-track MKVs (audio.mkv) and missing MKVs clear tracks and disable extract; truncated MKVs
    // set truncatedWarning; rapid or stalled pathA -> pathB switches ignore late pathA results.
    void extractBridgeHandlesEmptyMissingTruncatedAndStaleInspectRace() {
        ExtractBridge bridge;

        // audio.mkv has 0 text subtitle tracks.
        bridge.reset(fixturePath("audio.mkv"));
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QVERIFY(!bridge.canExtract());
        QVERIFY(!bridge.statusMessage().isEmpty());
        QVERIFY(!bridge.statusIsError());

        // Missing MKV reports error and disables extract.
        bridge.setSourceFile(fixturePath("missing.mkv"));
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QVERIFY(!bridge.canExtract());
        QVERIFY(bridge.statusIsError());
        QVERIFY(!bridge.statusMessage().isEmpty());

        // Truncated MKV surfaces truncatedWarning while still listing tracks.
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString truncPath = dir.filePath("trunc.mkv");
        QVERIFY(QFile::copy(fixturePath("ass-plain.mkv"), truncPath));
        {
            QFile f(truncPath);
            QVERIFY(f.open(QIODevice::ReadWrite));
            QVERIFY(f.resize(f.size() - 1));
        }
        bridge.setSourceFile(truncPath);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.truncatedWarning().contains("truncated"));
        QCOMPARE(bridge.tracks().size(), 1);
        const QString truncOut = dir.filePath("trunc-out.ass");
        bridge.setOutputFile(truncOut);
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QVERIFY(bridge.truncatedWarning().contains("truncated"));

        // Blank path clears source/tracks via reset("").
        bridge.setSourceFile("   ");
        QCOMPARE(bridge.sourcePath(), "");
        QVERIFY(bridge.tracks().isEmpty());

        // Rapid-fire setSourceFile(pathA) then setSourceFile(pathB).
        const QString pathA = fixturePath("ass-plain.mkv");
        const QString pathB = fixturePath("multi.mkv");
        bridge.setSourceFile(pathA);
        bridge.setSourceFile(pathB);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);

        // Deterministic late-arrival race: stall pathA on a FIFO, switch to pathB, wait for pathB
        // to complete, then unblock pathA and confirm pathB state is untouched.
        const QString fifoPath = dir.filePath("slow.mkv");
        QCOMPARE(::mkfifo(QFile::encodeName(fifoPath).constData(), 0600), 0);
        bridge.setSourceFile(fifoPath);
        QTest::qWait(25);
        bridge.setSourceFile(pathB);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);
        QVERIFY(!bridge.statusIsError());

        unblockFifo(fifoPath);
        QTest::qWait(50);
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);
        QVERIFY(!bridge.statusIsError());
        QCOMPARE(bridge.selectedTrackIndex(), 0);
    }

    void extractBridgeDestructorBoundsStalledWorker() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString fifoPath = dir.filePath("stalled-extract.mkv");
        QCOMPARE(::mkfifo(QFile::encodeName(fifoPath).constData(), 0600), 0);

        auto bridge = std::make_unique<ExtractBridge>();
        bridge->setSourceFile(fifoPath);
        QTest::qWait(25);

        QElapsedTimer timer;
        timer.start();
        bridge.reset();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY2(elapsedMs < 1500,
                 qPrintable(QStringLiteral("~ExtractBridge took %1 ms").arg(elapsedMs)));

        unblockFifo(fifoPath);
    }

    void qmlTypesAreRegisteredInSubcheckModule() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(
            R"qml(
                import QtQuick
                import Subcheck

                Item {
                    property TimingReportFilterModel filterModel: timingBridge.rows
                    property TimingReportBridge timing: timingBridge
                    property ExtractBridge extractor: extractBridge

                    TimingReportBridge { id: timingBridge }
                    ExtractBridge { id: extractBridge }
                }
            )qml",
            QUrl(QStringLiteral("qrc:/test_tools_types.qml")));
        QVERIFY2(component.isReady(), qPrintable(component.errorString()));
        std::unique_ptr<QObject> obj(component.create());
        QVERIFY(obj != nullptr);
        QVERIFY(obj->property("filterModel").value<TimingReportFilterModel *>() != nullptr);
        QVERIFY(obj->property("timing").value<TimingReportBridge *>() != nullptr);
        QVERIFY(obj->property("extractor").value<ExtractBridge *>() != nullptr);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(ToolsBridgeTest)
#include "tools_bridge_test.moc"
