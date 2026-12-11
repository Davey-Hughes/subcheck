// TimingReportModel and TimingReportFilterModel unit tests: file header + track/status row
// ordering, issuesOnly filtering across track verdicts, empty files, and file-level errors, and
// header-skipping keyboard selection navigation.
#include "offscreen_main.h"
#include "timing_report_model.h"

#include <QAbstractItemModelTester>
#include <QHash>
#include <QSignalSpy>
#include <QTest>

#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

using namespace subcheck_ffi;

namespace {

TimingTrackReport makeTrack(uint64_t id, const std::string &name, TimingVerdictKind kind,
                            const std::string &verdictLabel, bool isIssue,
                            std::optional<std::string> syncCmd = std::nullopt,
                            std::optional<std::string> detail = std::nullopt) {
    return TimingTrackReport{
        .track_id = id,
        .track_name = name,
        .verdict_kind = kind,
        .verdict_label = verdictLabel,
        .own_verdict_label = std::nullopt,
        .is_issue = isIssue,
        .detail = std::move(detail),
        .sync_command = std::move(syncCmd),
        .stretches = {},
        .rival_note = std::nullopt,
        .shared_note = std::nullopt,
        .mixed_note = std::nullopt,
        .offset_headers = {"-3", "-2", "-1", "0", "+1", "+2", "+3"},
        .style_rows = {},
        .wide_peaks = {},
    };
}

TimingFileReport makeFile(const std::string &path, const std::string &label,
                          std::vector<TimingTrackReport> tracks,
                          std::optional<std::string> error = std::nullopt,
                          std::optional<std::string> truncatedWarning = std::nullopt) {
    return TimingFileReport{
        .path = path,
        .label = label,
        .truncated_warning = std::move(truncatedWarning),
        .video_fps = error ? std::nullopt : std::optional<std::string>("23.976 fps"),
        .cuts_summary =
            error ? std::nullopt : std::optional<std::string>("100 keyframes, 90 of them cuts"),
        .error = std::move(error),
        .tracks = std::move(tracks),
        .rendered_text = label + "\n",
        .rendered_verbose_text = label + "\n",
    };
}

QVariant roleAt(const QAbstractItemModel &model, int row, int role) {
    return model.data(model.index(row, 0), role);
}

} // namespace

class TimingReportModelTest : public QObject {
    Q_OBJECT

    std::unique_ptr<TimingReportModel> model;
    std::unique_ptr<TimingReportFilterModel> filter;
    std::unique_ptr<QAbstractItemModelTester> modelTester;
    std::unique_ptr<QAbstractItemModelTester> filterTester;

private slots:
    void init() {
        model = std::make_unique<TimingReportModel>();
        filter = std::make_unique<TimingReportFilterModel>();
        filter->setSourceModel(model.get());
        modelTester = std::make_unique<QAbstractItemModelTester>(
            model.get(), QAbstractItemModelTester::FailureReportingMode::QtTest);
        filterTester = std::make_unique<QAbstractItemModelTester>(
            filter.get(), QAbstractItemModelTester::FailureReportingMode::QtTest);
    }

    void cleanup() {
        filterTester.reset();
        modelTester.reset();
        filter.reset();
        model.reset();
    }

    void headerAndTrackOrderingAndSpecialRows() {
        model->appendFile(
            makeFile("/media/ep01.mkv", "ep01.mkv",
                     {
                         makeTrack(1, "Dialogue", TimingVerdictKind::kInSync, "in sync", false,
                                   std::nullopt, "(100 times, 0 in 5 of 5 windows)"),
                         makeTrack(2, "Signs", TimingVerdictKind::kShifted, "2 frames late", true,
                                   "mkvmerge --sync 2:-83", "(20 times, +2 in 1 of 1 windows)"),
                     },
                     std::nullopt, "truncated file"));
        model->appendFile(makeFile("/media/audio.mkv", "audio.mkv", {}));
        model->appendFile(makeFile("/media/broken.mkv", "broken.mkv", {}, "parse error at byte 0"));

        // 3 headers + 2 tracks + 1 empty-file row + 1 file-error row = 7 rows.
        QCOMPARE(model->rowCount(), 7);
        QCOMPARE(filter->rowCount(), 7);

        // Row 0: ep01.mkv header
        QCOMPARE(roleAt(*filter, 0, Qt::DisplayRole).toString(), "ep01.mkv");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::IsErrorRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::IsEmptyFileRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::FileIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::TrackIndexRole).toInt(), -1);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::LabelRole).toString(), "ep01.mkv");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::PathRole).toString(), "/media/ep01.mkv");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::TruncatedWarningRole).toString(),
                 "truncated file");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::VerdictLabelRole).toString(), "");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::DetailRole).toString(), "");
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::TrackCountRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::IssueCountRole).toInt(), 1);
        QVERIFY(!model->data(QModelIndex(), TimingReportModel::LabelRole).isValid());
        QVERIFY(!model->data(model->index(0, 0), Qt::DecorationRole).isValid());
        QCOMPARE(model->fileCount(), 3);
        QVERIFY(model->fileAt(-1) == nullptr);
        QVERIFY(model->fileAt(99) == nullptr);
        QVERIFY(model->rowAt(-1) == nullptr);
        QVERIFY(model->rowAt(99) == nullptr);

        // Row 1: track 1
        QCOMPARE(roleAt(*filter, 1, Qt::DisplayRole).toString(), "Dialogue");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::FileIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::TrackIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::TrackIdRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::TrackNameRole).toString(), "Dialogue");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::VerdictKindRole).toString(), "inSync");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::VerdictLabelRole).toString(), "in sync");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::IsIssueRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::HasSyncCommandRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::SyncCommandRole).toString(), "");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::DetailRole).toString(),
                 "(100 times, 0 in 5 of 5 windows)");

        // Row 2: track 2
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::TrackIndexRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::TrackIdRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::VerdictKindRole).toString(), "shifted");
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::IsIssueRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::HasSyncCommandRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::SyncCommandRole).toString(),
                 "mkvmerge --sync 2:-83");

        // Row 3: audio.mkv header; Row 4: selectable isEmptyFile row
        QCOMPARE(roleAt(*filter, 3, TimingReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 3, TimingReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 4, Qt::DisplayRole).toString(),
                 "no text subtitle tracks to check");
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::IsErrorRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::IsIssueRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::VerdictLabelRole).toString(),
                 "no text tracks");
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::DetailRole).toString(),
                 "no text subtitle tracks to check");
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::FileIndexRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::TrackIndexRole).toInt(), -1);

        // Row 5: broken.mkv header; Row 6: selectable isError row
        QCOMPARE(roleAt(*filter, 5, TimingReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 5, TimingReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 6, Qt::DisplayRole).toString(), "parse error at byte 0");
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::IsEmptyFileRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::VerdictLabelRole).toString(), "error");
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::DetailRole).toString(),
                 "parse error at byte 0");
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::FileIndexRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::ErrorTextRole).toString(),
                 "parse error at byte 0");

        const QHash<int, QByteArray> names = model->roleNames();
        QCOMPARE(names.size(), 19);
        QCOMPARE(names.value(TimingReportModel::IsHeaderRole), "isHeader");
        QCOMPARE(names.value(TimingReportModel::IsErrorRole), "isError");
        QCOMPARE(names.value(TimingReportModel::IsEmptyFileRole), "isEmptyFile");
        QCOMPARE(names.value(TimingReportModel::FileIndexRole), "fileIndex");
        QCOMPARE(names.value(TimingReportModel::TrackIndexRole), "trackIndex");
        QCOMPARE(names.value(TimingReportModel::LabelRole), "label");
        QCOMPARE(names.value(TimingReportModel::PathRole), "path");
        QCOMPARE(names.value(TimingReportModel::TruncatedWarningRole), "truncatedWarning");
        QCOMPARE(names.value(TimingReportModel::ErrorTextRole), "errorText");
        QCOMPARE(names.value(TimingReportModel::TrackIdRole), "trackId");
        QCOMPARE(names.value(TimingReportModel::TrackNameRole), "trackName");
        QCOMPARE(names.value(TimingReportModel::VerdictKindRole), "verdictKind");
        QCOMPARE(names.value(TimingReportModel::VerdictLabelRole), "verdictLabel");
        QCOMPARE(names.value(TimingReportModel::IsIssueRole), "isIssue");
        QCOMPARE(names.value(TimingReportModel::HasSyncCommandRole), "hasSyncCommand");
        QCOMPARE(names.value(TimingReportModel::SyncCommandRole), "syncCommand");
        QCOMPARE(names.value(TimingReportModel::DetailRole), "detail");
        QCOMPARE(names.value(TimingReportModel::TrackCountRole), "trackCount");
        QCOMPARE(names.value(TimingReportModel::IssueCountRole), "issueCount");
    }

    void allEightVerdictKindsMapAndFilterCorrectly() {
        model->appendFile(makeFile(
            "/media/all.mkv", "all.mkv",
            {
                makeTrack(1, "T1", TimingVerdictKind::kInSync, "in sync", false),
                makeTrack(2, "T2", TimingVerdictKind::kShifted, "1 frame late", true,
                          "mkvmerge --sync 2:-42"),
                makeTrack(3, "T3", TimingVerdictKind::kPartial, "partial", true),
                makeTrack(4, "T4", TimingVerdictKind::kConflict, "conflict", true),
                makeTrack(5, "T5", TimingVerdictKind::kTooFew, "too few lines", false),
                makeTrack(6, "T6", TimingVerdictKind::kUnclear, "unclear", true),
                makeTrack(7, "T7", TimingVerdictKind::kUnsupported, "unsupported: no video", true),
                makeTrack(8, "T8", TimingVerdictKind::kReadError, "cannot read: bad ebml", true),
            }));

        QCOMPARE(filter->rowCount(), 9);
        const QStringList expectedKinds = {
            "inSync", "shifted", "partial",     "conflict",
            "tooFew", "unclear", "unsupported", "readError",
        };
        for (int i = 0; i < expectedKinds.size(); ++i) {
            QCOMPARE(roleAt(*filter, i + 1, TimingReportModel::VerdictKindRole).toString(),
                     expectedKinds[i]);
        }

        filter->setIssuesOnly(true);
        // Header + 6 issue tracks (inSync and tooFew hidden)
        QCOMPARE(filter->rowCount(), 7);
        const QStringList expectedFilteredKinds = {
            "shifted", "partial", "conflict", "unclear", "unsupported", "readError",
        };
        for (int i = 0; i < expectedFilteredKinds.size(); ++i) {
            QCOMPARE(roleAt(*filter, i + 1, TimingReportModel::VerdictKindRole).toString(),
                     expectedFilteredKinds[i]);
        }
    }

    // Clean inSync/tooFew tracks and 0-track MKVs hide with their headers under issuesOnly, while
    // issue tracks and file-level error rows remain visible with their headers.
    void issuesOnlyHidesCleanAndEmptyFilesWhileKeepingIssuesAndFileErrors() {
        model->appendFile(
            makeFile("/media/clean.mkv", "clean.mkv",
                     {
                         makeTrack(1, "Dialogue", TimingVerdictKind::kInSync, "in sync", false),
                         makeTrack(2, "Signs", TimingVerdictKind::kTooFew, "too few lines", false),
                     }));
        model->appendFile(makeFile("/media/zero_tracks.mkv", "zero_tracks.mkv", {}));
        model->appendFile(
            makeFile("/media/broken.mkv", "broken.mkv", {}, "cannot open: permission denied"));
        model->appendFile(makeFile(
            "/media/mixed.mkv", "mixed.mkv",
            {
                makeTrack(1, "Clean", TimingVerdictKind::kInSync, "in sync", false),
                makeTrack(2, "Late", TimingVerdictKind::kShifted, "1 frame late", true,
                          "mkvmerge --sync 2:-42"),
                makeTrack(3, "Conflicting", TimingVerdictKind::kConflict, "conflict", true),
                makeTrack(4, "Unclear", TimingVerdictKind::kUnclear, "unclear", true),
                makeTrack(5, "Unsupported", TimingVerdictKind::kUnsupported,
                          "unsupported: few cues", true),
                makeTrack(6, "BrokenTrack", TimingVerdictKind::kReadError,
                          "cannot read: corrupt block", true),
            }));

        QCOMPARE(filter->rowCount(), 14);

        QSignalSpy spy(filter.get(), &TimingReportFilterModel::issuesOnlyChanged);
        filter->setIssuesOnly(true);
        QCOMPARE(spy.count(), 1);
        QCOMPARE(filter->issuesOnly(), true);

        // clean.mkv (3 rows) and zero_tracks.mkv (2 rows) are completely hidden.
        // broken.mkv (header + isError = 2) and mixed.mkv (header + 5 issues = 6) remain -> 8.
        QCOMPARE(filter->rowCount(), 8);

        QCOMPARE(roleAt(*filter, 0, TimingReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 0, TimingReportModel::LabelRole).toString(), "broken.mkv");
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 1, TimingReportModel::ErrorTextRole).toString(),
                 "cannot open: permission denied");

        QCOMPARE(roleAt(*filter, 2, TimingReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, TimingReportModel::LabelRole).toString(), "mixed.mkv");
        QCOMPARE(roleAt(*filter, 3, TimingReportModel::TrackIdRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 4, TimingReportModel::TrackIdRole).toInt(), 3);
        QCOMPARE(roleAt(*filter, 5, TimingReportModel::TrackIdRole).toInt(), 4);
        QCOMPARE(roleAt(*filter, 6, TimingReportModel::TrackIdRole).toInt(), 5);
        QCOMPARE(roleAt(*filter, 7, TimingReportModel::TrackIdRole).toInt(), 6);

        // Restoring All brings back clean.mkv and zero_tracks.mkv.
        filter->setIssuesOnly(true);
        QCOMPARE(spy.count(), 1);
        filter->setIssuesOnly(false);
        QCOMPARE(spy.count(), 2);
        QCOMPARE(filter->rowCount(), 14);
    }

    void firstAndStepSelectableRowSkipHeadersAndClamp() {
        QCOMPARE(filter->firstSelectableRow(), -1);
        QCOMPARE(filter->stepSelectableRow(-1, 1), -1);
        QCOMPARE(filter->stepSelectableRow(0, -1), -1);

        model->appendFile(
            makeFile("/media/ep01.mkv", "ep01.mkv",
                     {
                         makeTrack(1, "T1", TimingVerdictKind::kInSync, "in sync", false),
                         makeTrack(2, "T2", TimingVerdictKind::kShifted, "1 frame late", true),
                     }));
        model->appendFile(makeFile("/media/empty_tracks.mkv", "empty_tracks.mkv", {}));
        model->appendFile(makeFile("/media/err.mkv", "err.mkv", {}, "bad mkv"));

        // Layout:
        // 0: H(ep01)
        // 1: T1
        // 2: T2
        // 3: H(empty_tracks)
        // 4: EmptyFile
        // 5: H(err)
        // 6: FileError
        QCOMPARE(filter->firstSelectableRow(), 1);
        QCOMPARE(filter->stepSelectableRow(1, -1), 1);
        QCOMPARE(filter->stepSelectableRow(1, 1), 2);
        QCOMPARE(filter->stepSelectableRow(2, 1), 4);
        QCOMPARE(filter->stepSelectableRow(4, 1), 6);
        QCOMPARE(filter->stepSelectableRow(6, 1), 6);
        QCOMPARE(filter->stepSelectableRow(6, -1), 4);
        QCOMPARE(filter->stepSelectableRow(4, -1), 2);
        QCOMPARE(filter->stepSelectableRow(2, -1), 1);
        QCOMPARE(filter->stepSelectableRow(0, -1), 1);
        QCOMPARE(filter->stepSelectableRow(-1, 1), 1);
        QCOMPARE(filter->stepSelectableRow(-1, -1), 6);
        QCOMPARE(filter->stepSelectableRow(99, 1), 6);
        QCOMPARE(filter->stepSelectableRow(2, 0), 2);
        QCOMPARE(filter->stepSelectableRow(0, 0), 1);

        // When issuesOnly hides clean + empty files: 0: H(ep01), 1: T2, 2: H(err), 3: FileError
        filter->setIssuesOnly(true);
        QCOMPARE(filter->firstSelectableRow(), 1);
        QCOMPARE(filter->stepSelectableRow(1, 1), 3);
        QCOMPARE(filter->stepSelectableRow(3, -1), 1);

        // When clearing leaves no selectable rows:
        model->clear();
        model->clear();
        QCOMPARE(model->rowCount(), 0);
        QCOMPARE(filter->rowCount(), 0);
        QCOMPARE(filter->firstSelectableRow(), -1);
        QCOMPARE(filter->stepSelectableRow(0, 1), -1);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(TimingReportModelTest)
#include "timing_report_model_test.moc"
