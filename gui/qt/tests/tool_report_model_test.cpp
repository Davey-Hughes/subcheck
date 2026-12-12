// ToolReportModel and ToolReportFilterModel unit tests: grouped file headers, track/status row
// ordering, emptyBadge/emptyLabel and tool-specific field storage, issuesOnly filtering, and
// header-skipping keyboard selection navigation.
#include "offscreen_main.h"
#include "tool_report_model.h"

#include <QAbstractItemModelTester>
#include <QHash>
#include <QSignalSpy>
#include <QTest>
#include <QVariantList>
#include <QVariantMap>

#include <memory>
#include <utility>
#include <vector>

namespace {

ToolTrackEntry makeTrack(int id, const QString &name, const QString &verdictKind,
                         const QString &verdictLabel, bool isIssue, const QString &syncCmd = {},
                         const QString &detail = {}, QVariantMap detailFields = {}) {
    return ToolTrackEntry{
        .trackId = id,
        .trackName = name,
        .verdictKind = verdictKind,
        .verdictLabel = verdictLabel,
        .isIssue = isIssue,
        .syncCommand = syncCmd,
        .detail = detail,
        .detailFields = std::move(detailFields),
    };
}

ToolFileEntry
makeFile(const QString &path, const QString &label, std::vector<ToolTrackEntry> tracks,
         const QString &errorText = {}, const QString &truncatedWarning = {},
         const QString &emptyBadge = QStringLiteral("0 tracks"),
         const QString &emptyLabel = QStringLiteral("no text tracks"),
         const QString &emptyDetail = QStringLiteral("no text subtitle tracks to check"),
         QVariantMap fileFields = {}) {
    return ToolFileEntry{
        .path = path,
        .label = label,
        .truncatedWarning = truncatedWarning,
        .errorText = errorText,
        .emptyBadge = emptyBadge,
        .emptyLabel = emptyLabel,
        .emptyDetail = emptyDetail,
        .renderedText = label + QLatin1Char('\n'),
        .renderedVerboseText = label + QLatin1Char('\n'),
        .tracks = std::move(tracks),
        .fileFields = std::move(fileFields),
    };
}

QVariant roleAt(const QAbstractItemModel &model, int row, int role) {
    return model.data(model.index(row, 0), role);
}

} // namespace

class ToolReportModelTest : public QObject {
    Q_OBJECT

    std::unique_ptr<ToolReportModel> model;
    std::unique_ptr<ToolReportFilterModel> filter;
    std::unique_ptr<QAbstractItemModelTester> modelTester;
    std::unique_ptr<QAbstractItemModelTester> filterTester;

private slots:
    void init() {
        model = std::make_unique<ToolReportModel>();
        filter = std::make_unique<ToolReportFilterModel>();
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
        model->appendFile(makeFile(
            QStringLiteral("/media/ep01.mkv"), QStringLiteral("ep01.mkv"),
            {
                makeTrack(1, QStringLiteral("Dialogue"), QStringLiteral("inSync"),
                          QStringLiteral("in sync"), false, {},
                          QStringLiteral("(100 times, 0 in 5 of 5 windows)"),
                          {{QStringLiteral("rivalNote"), QStringLiteral("shared check")}}),
                makeTrack(2, QStringLiteral("Signs"), QStringLiteral("shifted"),
                          QStringLiteral("2 frames late"), true,
                          QStringLiteral("mkvmerge --sync 2:-83"),
                          QStringLiteral("(20 times, +2 in 1 of 1 windows)")),
            },
            {}, QStringLiteral("truncated file"), QStringLiteral("0 tracks"),
            QStringLiteral("no text tracks"), QStringLiteral("no text subtitle tracks to check"),
            {{QStringLiteral("videoFps"), QStringLiteral("23.976 fps")},
             {QStringLiteral("cutsSummary"), QStringLiteral("100 keyframes, 90 of them cuts")}}));
        model->appendFile(
            makeFile(QStringLiteral("/media/audio.mkv"), QStringLiteral("audio.mkv"), {}));
        model->appendFile(makeFile(QStringLiteral("/media/broken.mkv"),
                                   QStringLiteral("broken.mkv"), {},
                                   QStringLiteral("parse error at byte 0")));

        // 3 headers + 2 tracks + 1 empty-file row + 1 file-error row = 7 rows.
        QCOMPARE(model->rowCount(), 7);
        QCOMPARE(filter->rowCount(), 7);

        // Row 0: ep01.mkv header
        QCOMPARE(roleAt(*filter, 0, Qt::DisplayRole).toString(), QStringLiteral("ep01.mkv"));
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IsErrorRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IsEmptyFileRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::FileIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::TrackIndexRole).toInt(), -1);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::LabelRole).toString(),
                 QStringLiteral("ep01.mkv"));
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::PathRole).toString(),
                 QStringLiteral("/media/ep01.mkv"));
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::TruncatedWarningRole).toString(),
                 QStringLiteral("truncated file"));
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::VerdictLabelRole).toString(), QString());
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::DetailRole).toString(), QString());
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::TrackCountRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IssueCountRole).toInt(), 1);
        QVERIFY(!model->data(QModelIndex(), ToolReportModel::LabelRole).isValid());
        QVERIFY(!model->data(model->index(0, 0), Qt::DecorationRole).isValid());
        QCOMPARE(model->fileCount(), 3);
        QVERIFY(model->fileAt(-1) == nullptr);
        QVERIFY(model->fileAt(99) == nullptr);
        QVERIFY(model->rowAt(-1) == nullptr);
        QVERIFY(model->rowAt(99) == nullptr);

        // Stored fileFields and detailFields are preserved on ToolFileEntry / ToolTrackEntry.
        const ToolFileEntry *ep01 = model->fileAt(0);
        QVERIFY(ep01 != nullptr);
        QCOMPARE(ep01->fileFields.value(QStringLiteral("videoFps")).toString(),
                 QStringLiteral("23.976 fps"));
        QCOMPARE(ep01->fileFields.value(QStringLiteral("cutsSummary")).toString(),
                 QStringLiteral("100 keyframes, 90 of them cuts"));
        QCOMPARE(ep01->tracks[0].detailFields.value(QStringLiteral("rivalNote")).toString(),
                 QStringLiteral("shared check"));

        // Row 1: track 1
        QCOMPARE(roleAt(*filter, 1, Qt::DisplayRole).toString(), QStringLiteral("Dialogue"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::FileIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::TrackIndexRole).toInt(), 0);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::TrackIdRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::TrackNameRole).toString(),
                 QStringLiteral("Dialogue"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("inSync"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::VerdictLabelRole).toString(),
                 QStringLiteral("in sync"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::IsIssueRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::HasSyncCommandRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::SyncCommandRole).toString(), QString());
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::DetailRole).toString(),
                 QStringLiteral("(100 times, 0 in 5 of 5 windows)"));

        // Row 2: track 2
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::TrackIndexRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::TrackIdRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("shifted"));
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::IsIssueRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::HasSyncCommandRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::SyncCommandRole).toString(),
                 QStringLiteral("mkvmerge --sync 2:-83"));

        // Row 3: audio.mkv header; Row 4: selectable isEmptyFile row
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("0 tracks"));
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("no text tracks"));
        QCOMPARE(roleAt(*filter, 4, Qt::DisplayRole).toString(),
                 QStringLiteral("no text subtitle tracks to check"));
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::IsErrorRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::IsIssueRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::VerdictLabelRole).toString(),
                 QStringLiteral("no text tracks"));
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("0 tracks"));
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("no text tracks"));
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::DetailRole).toString(),
                 QStringLiteral("no text subtitle tracks to check"));
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::FileIndexRole).toInt(), 1);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::TrackIndexRole).toInt(), -1);

        // Row 5: broken.mkv header; Row 6: selectable isError row
        QCOMPARE(roleAt(*filter, 5, ToolReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 5, ToolReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 6, Qt::DisplayRole).toString(),
                 QStringLiteral("parse error at byte 0"));
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::IsEmptyFileRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::VerdictLabelRole).toString(),
                 QStringLiteral("error"));
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::DetailRole).toString(),
                 QStringLiteral("parse error at byte 0"));
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::FileIndexRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::ErrorTextRole).toString(),
                 QStringLiteral("parse error at byte 0"));

        const QHash<int, QByteArray> names = model->roleNames();
        QCOMPARE(names.size(), 21);
        QCOMPARE(names.value(ToolReportModel::IsHeaderRole), "isHeader");
        QCOMPARE(names.value(ToolReportModel::IsErrorRole), "isError");
        QCOMPARE(names.value(ToolReportModel::IsEmptyFileRole), "isEmptyFile");
        QCOMPARE(names.value(ToolReportModel::FileIndexRole), "fileIndex");
        QCOMPARE(names.value(ToolReportModel::TrackIndexRole), "trackIndex");
        QCOMPARE(names.value(ToolReportModel::LabelRole), "label");
        QCOMPARE(names.value(ToolReportModel::PathRole), "path");
        QCOMPARE(names.value(ToolReportModel::TruncatedWarningRole), "truncatedWarning");
        QCOMPARE(names.value(ToolReportModel::ErrorTextRole), "errorText");
        QCOMPARE(names.value(ToolReportModel::TrackIdRole), "trackId");
        QCOMPARE(names.value(ToolReportModel::TrackNameRole), "trackName");
        QCOMPARE(names.value(ToolReportModel::VerdictKindRole), "verdictKind");
        QCOMPARE(names.value(ToolReportModel::VerdictLabelRole), "verdictLabel");
        QCOMPARE(names.value(ToolReportModel::IsIssueRole), "isIssue");
        QCOMPARE(names.value(ToolReportModel::HasSyncCommandRole), "hasSyncCommand");
        QCOMPARE(names.value(ToolReportModel::SyncCommandRole), "syncCommand");
        QCOMPARE(names.value(ToolReportModel::DetailRole), "detail");
        QCOMPARE(names.value(ToolReportModel::TrackCountRole), "trackCount");
        QCOMPARE(names.value(ToolReportModel::IssueCountRole), "issueCount");
        QCOMPARE(names.value(ToolReportModel::EmptyBadgeRole), "emptyBadge");
        QCOMPARE(names.value(ToolReportModel::EmptyLabelRole), "emptyLabel");
    }

    void emptyBadgeDistinguishesZeroAndOneTrackEmptyFilesAndHidesUnderIssuesOnly() {
        model->appendFile(makeFile(QStringLiteral("/media/no_audio.mkv"),
                                   QStringLiteral("no_audio.mkv"), {}, {}, {},
                                   QStringLiteral("0 tracks"), QStringLiteral("no audio tracks"),
                                   QStringLiteral("no audio tracks")));
        model->appendFile(makeFile(QStringLiteral("/media/one_audio.mkv"),
                                   QStringLiteral("one_audio.mkv"), {}, {}, {},
                                   QStringLiteral("1 track"), QStringLiteral("1 audio track"),
                                   QStringLiteral("one audio track, nothing to compare")));

        QCOMPARE(filter->rowCount(), 4);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("0 tracks"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("no audio tracks"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::VerdictLabelRole).toString(),
                 QStringLiteral("no audio tracks"));

        QCOMPARE(roleAt(*filter, 2, ToolReportModel::IsEmptyFileRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("1 track"));
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("1 audio track"));
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::VerdictLabelRole).toString(),
                 QStringLiteral("1 audio track"));
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::DetailRole).toString(),
                 QStringLiteral("one audio track, nothing to compare"));

        filter->setIssuesOnly(true);
        QCOMPARE(filter->rowCount(), 0);
    }

    // Clean tracks and empty files hide with their headers under issuesOnly, while issue tracks
    // and file-level error rows remain visible with their headers.
    void issuesOnlyHidesCleanAndEmptyFilesWhileKeepingIssuesAndFileErrors() {
        model->appendFile(
            makeFile(QStringLiteral("/media/clean.mkv"), QStringLiteral("clean.mkv"),
                     {
                         makeTrack(1, QStringLiteral("Dialogue"), QStringLiteral("inSync"),
                                   QStringLiteral("in sync"), false),
                         makeTrack(2, QStringLiteral("Signs"), QStringLiteral("tooFew"),
                                   QStringLiteral("too few lines"), false),
                     }));
        model->appendFile(makeFile(QStringLiteral("/media/zero_tracks.mkv"),
                                   QStringLiteral("zero_tracks.mkv"), {}));
        model->appendFile(makeFile(QStringLiteral("/media/broken.mkv"),
                                   QStringLiteral("broken.mkv"), {},
                                   QStringLiteral("cannot open: permission denied")));
        model->appendFile(
            makeFile(QStringLiteral("/media/mixed.mkv"), QStringLiteral("mixed.mkv"),
                     {
                         makeTrack(1, QStringLiteral("Clean"), QStringLiteral("inSync"),
                                   QStringLiteral("in sync"), false),
                         makeTrack(2, QStringLiteral("Late"), QStringLiteral("shifted"),
                                   QStringLiteral("1 frame late"), true,
                                   QStringLiteral("mkvmerge --sync 2:-42")),
                         makeTrack(3, QStringLiteral("Conflicting"), QStringLiteral("conflict"),
                                   QStringLiteral("conflict"), true),
                         makeTrack(4, QStringLiteral("Unclear"), QStringLiteral("unclear"),
                                   QStringLiteral("unclear"), true),
                         makeTrack(5, QStringLiteral("Unsupported"), QStringLiteral("unsupported"),
                                   QStringLiteral("unsupported: few cues"), true),
                         makeTrack(6, QStringLiteral("BrokenTrack"), QStringLiteral("readError"),
                                   QStringLiteral("cannot read: corrupt block"), true),
                     }));

        QCOMPARE(filter->rowCount(), 14);

        QSignalSpy spy(filter.get(), &ToolReportFilterModel::issuesOnlyChanged);
        filter->setIssuesOnly(true);
        QCOMPARE(spy.count(), 1);
        QCOMPARE(filter->issuesOnly(), true);

        // clean.mkv (3 rows) and zero_tracks.mkv (2 rows) are completely hidden.
        // broken.mkv (header + isError = 2) and mixed.mkv (header + 5 issues = 6) remain -> 8.
        QCOMPARE(filter->rowCount(), 8);

        QCOMPARE(roleAt(*filter, 0, ToolReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 0, ToolReportModel::LabelRole).toString(),
                 QStringLiteral("broken.mkv"));
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::IsHeaderRole).toBool(), false);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::IsErrorRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 1, ToolReportModel::ErrorTextRole).toString(),
                 QStringLiteral("cannot open: permission denied"));

        QCOMPARE(roleAt(*filter, 2, ToolReportModel::IsHeaderRole).toBool(), true);
        QCOMPARE(roleAt(*filter, 2, ToolReportModel::LabelRole).toString(),
                 QStringLiteral("mixed.mkv"));
        QCOMPARE(roleAt(*filter, 3, ToolReportModel::TrackIdRole).toInt(), 2);
        QCOMPARE(roleAt(*filter, 4, ToolReportModel::TrackIdRole).toInt(), 3);
        QCOMPARE(roleAt(*filter, 5, ToolReportModel::TrackIdRole).toInt(), 4);
        QCOMPARE(roleAt(*filter, 6, ToolReportModel::TrackIdRole).toInt(), 5);
        QCOMPARE(roleAt(*filter, 7, ToolReportModel::TrackIdRole).toInt(), 6);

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

        model->appendFile(makeFile(QStringLiteral("/media/ep01.mkv"), QStringLiteral("ep01.mkv"),
                                   {
                                       makeTrack(1, QStringLiteral("T1"), QStringLiteral("inSync"),
                                                 QStringLiteral("in sync"), false),
                                       makeTrack(2, QStringLiteral("T2"), QStringLiteral("shifted"),
                                                 QStringLiteral("1 frame late"), true),
                                   }));
        model->appendFile(makeFile(QStringLiteral("/media/empty_tracks.mkv"),
                                   QStringLiteral("empty_tracks.mkv"), {}));
        model->appendFile(makeFile(QStringLiteral("/media/err.mkv"), QStringLiteral("err.mkv"), {},
                                   QStringLiteral("bad mkv")));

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

        QCOMPARE(filter->proxyRowFor(0, 1, false, false), 2);
        QCOMPARE(filter->proxyRowFor(1, -1, false, true), 4);
        QCOMPARE(filter->proxyRowFor(2, -1, true, false), 6);
        QCOMPARE(filter->proxyRowFor(99, 0, false, false), -1);

        // When issuesOnly hides clean + empty files: 0: H(ep01), 1: T2, 2: H(err), 3: FileError
        filter->setIssuesOnly(true);
        QCOMPARE(filter->firstSelectableRow(), 1);
        QCOMPARE(filter->stepSelectableRow(1, 1), 3);
        QCOMPARE(filter->stepSelectableRow(3, -1), 1);
        QCOMPARE(filter->proxyRowFor(0, 0, false, false), -1);
        QCOMPARE(filter->proxyRowFor(0, 1, false, false), 1);

        // When clearing leaves no selectable rows:
        model->clear();
        model->clear();
        QCOMPARE(model->rowCount(), 0);
        QCOMPARE(filter->rowCount(), 0);
        QCOMPARE(filter->firstSelectableRow(), -1);
        QCOMPARE(filter->stepSelectableRow(0, 1), -1);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(ToolReportModelTest)
#include "tool_report_model_test.moc"
