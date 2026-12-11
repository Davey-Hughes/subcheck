#include "timing_report_model.h"

#include "words.h"

#include <QHash>
#include <QVariant>

#include <algorithm>
#include <cstdlib>
#include <utility>

using subcheck_ffi::TimingFileReport;
using subcheck_ffi::TimingTrackReport;
using subcheck_ffi::TimingVerdictKind;

namespace {

QString statusDetailForRow(TimingReportModel::Row::Kind kind, const TimingFileReport &file) {
    if (kind == TimingReportModel::Row::Kind::FileError) {
        return file.error ? text(*file.error) : QString();
    }
    if (kind == TimingReportModel::Row::Kind::EmptyFile) {
        return QStringLiteral("no text subtitle tracks to check");
    }
    return {};
}

} // namespace

int TimingReportModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : static_cast<int>(rows_.size());
}

QVariant TimingReportModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() ||
        !checkIndex(index, CheckIndexOption::IndexIsValid | CheckIndexOption::ParentIsInvalid)) {
        return {};
    }
    const Row &row = rows_[static_cast<size_t>(index.row())];
    const TimingFileReport &file = files_[static_cast<size_t>(row.fileIndex)];
    const TimingTrackReport *track = (row.kind == Row::Kind::Track && row.trackIndex >= 0 &&
                                      static_cast<size_t>(row.trackIndex) < file.tracks.size())
                                         ? &file.tracks[static_cast<size_t>(row.trackIndex)]
                                         : nullptr;

    switch (role) {
    case Qt::DisplayRole:
        if (row.kind == Row::Kind::Header) {
            return text(file.label);
        }
        return track ? text(track->track_name) : statusDetailForRow(row.kind, file);
    case IsHeaderRole:
        return row.kind == Row::Kind::Header;
    case IsErrorRole:
        return row.kind == Row::Kind::FileError ||
               (row.kind == Row::Kind::Header && file.error.has_value());
    case IsEmptyFileRole:
        return row.kind == Row::Kind::EmptyFile ||
               (row.kind == Row::Kind::Header && !file.error.has_value() && file.tracks.empty());
    case FileIndexRole:
        return row.fileIndex;
    case TrackIndexRole:
        return row.trackIndex;
    case LabelRole:
        return text(file.label);
    case PathRole:
        return text(file.path);
    case TruncatedWarningRole:
        return file.truncated_warning ? text(*file.truncated_warning) : QString();
    case ErrorTextRole:
        return file.error ? text(*file.error) : QString();
    case TrackIdRole:
        return track ? static_cast<int>(track->track_id) : -1;
    case TrackNameRole:
        return track ? text(track->track_name) : QString();
    case VerdictKindRole:
        return track ? verdictKindString(track->verdict_kind) : QString();
    case VerdictLabelRole:
        if (track) {
            return text(track->verdict_label);
        }
        if (row.kind == Row::Kind::FileError) {
            return QStringLiteral("error");
        }
        if (row.kind == Row::Kind::EmptyFile) {
            return QStringLiteral("no text tracks");
        }
        return QString();
    case IsIssueRole:
        return track ? track->is_issue : false;
    case HasSyncCommandRole:
        return track && track->sync_command.has_value();
    case SyncCommandRole:
        return (track && track->sync_command) ? text(*track->sync_command) : QString();
    case DetailRole:
        if (track) {
            return track->detail ? text(*track->detail) : QString();
        }
        return statusDetailForRow(row.kind, file);
    case TrackCountRole:
        return static_cast<int>(file.tracks.size());
    case IssueCountRole:
        return issueCounts_[static_cast<size_t>(row.fileIndex)];
    default:
        return {};
    }
}

QHash<int, QByteArray> TimingReportModel::roleNames() const {
    return {
        {IsHeaderRole, "isHeader"},
        {IsErrorRole, "isError"},
        {IsEmptyFileRole, "isEmptyFile"},
        {FileIndexRole, "fileIndex"},
        {TrackIndexRole, "trackIndex"},
        {LabelRole, "label"},
        {PathRole, "path"},
        {TruncatedWarningRole, "truncatedWarning"},
        {ErrorTextRole, "errorText"},
        {TrackIdRole, "trackId"},
        {TrackNameRole, "trackName"},
        {VerdictKindRole, "verdictKind"},
        {VerdictLabelRole, "verdictLabel"},
        {IsIssueRole, "isIssue"},
        {HasSyncCommandRole, "hasSyncCommand"},
        {SyncCommandRole, "syncCommand"},
        {DetailRole, "detail"},
        {TrackCountRole, "trackCount"},
        {IssueCountRole, "issueCount"},
    };
}

void TimingReportModel::clear() {
    if (files_.empty() && rows_.empty()) {
        return;
    }
    beginResetModel();
    files_.clear();
    issueCounts_.clear();
    rows_.clear();
    endResetModel();
}

void TimingReportModel::appendFile(TimingFileReport report) {
    const int fileIndex = static_cast<int>(files_.size());
    int issues = 0;
    for (const TimingTrackReport &track : report.tracks) {
        if (track.is_issue) {
            ++issues;
        }
    }

    std::vector<Row> added;
    added.push_back(Row{Row::Kind::Header, fileIndex, -1});
    if (report.error.has_value()) {
        added.push_back(Row{Row::Kind::FileError, fileIndex, -1});
    } else if (report.tracks.empty()) {
        added.push_back(Row{Row::Kind::EmptyFile, fileIndex, -1});
    } else {
        added.reserve(1 + report.tracks.size());
        for (size_t i = 0; i < report.tracks.size(); ++i) {
            added.push_back(Row{Row::Kind::Track, fileIndex, static_cast<int>(i)});
        }
    }

    // Insert the header and all child rows in one batch so proxy filtering sees the file's
    // children immediately when evaluating the header row.
    const int first = static_cast<int>(rows_.size());
    const int last = first + static_cast<int>(added.size()) - 1;
    beginInsertRows({}, first, last);
    files_.push_back(std::move(report));
    issueCounts_.push_back(issues);
    rows_.insert(rows_.end(), added.begin(), added.end());
    endInsertRows();
}

int TimingReportModel::fileCount() const { return static_cast<int>(files_.size()); }

const std::vector<TimingFileReport> &TimingReportModel::files() const { return files_; }

const TimingFileReport *TimingReportModel::fileAt(int fileIndex) const {
    if (fileIndex < 0 || static_cast<size_t>(fileIndex) >= files_.size()) {
        return nullptr;
    }
    return &files_[static_cast<size_t>(fileIndex)];
}

const TimingReportModel::Row *TimingReportModel::rowAt(int row) const {
    if (row < 0 || static_cast<size_t>(row) >= rows_.size()) {
        return nullptr;
    }
    return &rows_[static_cast<size_t>(row)];
}

QString TimingReportModel::verdictKindString(TimingVerdictKind kind) {
    switch (kind) {
    case TimingVerdictKind::kInSync:
        return QStringLiteral("inSync");
    case TimingVerdictKind::kShifted:
        return QStringLiteral("shifted");
    case TimingVerdictKind::kPartial:
        return QStringLiteral("partial");
    case TimingVerdictKind::kConflict:
        return QStringLiteral("conflict");
    case TimingVerdictKind::kTooFew:
        return QStringLiteral("tooFew");
    case TimingVerdictKind::kUnclear:
        return QStringLiteral("unclear");
    case TimingVerdictKind::kUnsupported:
        return QStringLiteral("unsupported");
    case TimingVerdictKind::kReadError:
        return QStringLiteral("readError");
    }
    return {};
}

TimingReportFilterModel::TimingReportFilterModel(QObject *parent) : QSortFilterProxyModel(parent) {
    setDynamicSortFilter(true);
}

bool TimingReportFilterModel::issuesOnly() const { return issuesOnly_; }

void TimingReportFilterModel::setIssuesOnly(bool on) {
    if (on == issuesOnly_) {
        return;
    }
    beginFilterChange();
    issuesOnly_ = on;
    endFilterChange(QSortFilterProxyModel::Direction::Rows);
    emit issuesOnlyChanged();
}

int TimingReportFilterModel::firstSelectableRow() const {
    const int count = rowCount();
    for (int r = 0; r < count; ++r) {
        if (!isHeaderRow(r)) {
            return r;
        }
    }
    return -1;
}

int TimingReportFilterModel::lastSelectableRow() const {
    for (int r = rowCount() - 1; r >= 0; --r) {
        if (!isHeaderRow(r)) {
            return r;
        }
    }
    return -1;
}

int TimingReportFilterModel::stepSelectableRow(int current, int delta) const {
    const int count = rowCount();
    if (count == 0) {
        return -1;
    }
    if (current < 0) {
        return delta < 0 ? lastSelectableRow() : firstSelectableRow();
    }
    if (current >= count) {
        return lastSelectableRow();
    }
    if (delta == 0) {
        return isHeaderRow(current) ? firstSelectableRow() : current;
    }

    int pos = current;
    const int stepDir = delta > 0 ? 1 : -1;
    const int steps =
        static_cast<int>(std::min<int64_t>(count, std::abs(static_cast<int64_t>(delta))));
    for (int step = 0; step < steps; ++step) {
        int candidate = -1;
        for (int r = pos + stepDir; r >= 0 && r < count; r += stepDir) {
            if (!isHeaderRow(r)) {
                candidate = r;
                break;
            }
        }
        if (candidate < 0) {
            break;
        }
        pos = candidate;
    }
    return isHeaderRow(pos) ? firstSelectableRow() : pos;
}

int TimingReportFilterModel::proxyRowFor(int fileIndex, int trackIndex, bool isError,
                                         bool isEmptyFile) const {
    const int count = rowCount();
    for (int r = 0; r < count; ++r) {
        const QModelIndex idx = index(r, 0);
        if (idx.data(TimingReportModel::IsHeaderRole).toBool()) {
            continue;
        }
        if (idx.data(TimingReportModel::FileIndexRole).toInt() == fileIndex &&
            idx.data(TimingReportModel::TrackIndexRole).toInt() == trackIndex &&
            idx.data(TimingReportModel::IsErrorRole).toBool() == isError &&
            idx.data(TimingReportModel::IsEmptyFileRole).toBool() == isEmptyFile) {
            return r;
        }
    }
    return -1;
}

bool TimingReportFilterModel::filterAcceptsRow(int sourceRow,
                                               const QModelIndex &sourceParent) const {
    if (!issuesOnly_) {
        return true;
    }
    const QAbstractItemModel *src = sourceModel();
    if (!src) {
        return false;
    }
    const QModelIndex idx = src->index(sourceRow, 0, sourceParent);
    if (!idx.isValid()) {
        return false;
    }
    if (!idx.data(TimingReportModel::IsHeaderRole).toBool()) {
        return idx.data(TimingReportModel::IsIssueRole).toBool() ||
               idx.data(TimingReportModel::IsErrorRole).toBool();
    }
    const int fileIndex = idx.data(TimingReportModel::FileIndexRole).toInt();
    const int count = src->rowCount(sourceParent);
    for (int r = sourceRow + 1; r < count; ++r) {
        const QModelIndex child = src->index(r, 0, sourceParent);
        if (child.data(TimingReportModel::FileIndexRole).toInt() != fileIndex) {
            break;
        }
        if (!child.data(TimingReportModel::IsHeaderRole).toBool() &&
            (child.data(TimingReportModel::IsIssueRole).toBool() ||
             child.data(TimingReportModel::IsErrorRole).toBool())) {
            return true;
        }
    }
    return false;
}

bool TimingReportFilterModel::isHeaderRow(int proxyRow) const {
    return index(proxyRow, 0).data(TimingReportModel::IsHeaderRole).toBool();
}
