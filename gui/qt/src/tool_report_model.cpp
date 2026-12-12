#include "tool_report_model.h"

#include <QHash>
#include <QVariant>

#include <algorithm>
#include <cstdlib>
#include <utility>

namespace {

QString statusDetailForRow(ToolReportModel::Row::Kind kind, const ToolFileEntry &file) {
    if (kind == ToolReportModel::Row::Kind::FileError) {
        return file.errorText;
    }
    if (kind == ToolReportModel::Row::Kind::EmptyFile) {
        return file.emptyDetail;
    }
    return {};
}

} // namespace

int ToolReportModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : static_cast<int>(rows_.size());
}

QVariant ToolReportModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() ||
        !checkIndex(index, CheckIndexOption::IndexIsValid | CheckIndexOption::ParentIsInvalid)) {
        return {};
    }
    const Row &row = rows_[static_cast<size_t>(index.row())];
    const ToolFileEntry &file = files_[static_cast<size_t>(row.fileIndex)];
    const ToolTrackEntry *track = (row.kind == Row::Kind::Track && row.trackIndex >= 0 &&
                                   static_cast<size_t>(row.trackIndex) < file.tracks.size())
                                      ? &file.tracks[static_cast<size_t>(row.trackIndex)]
                                      : nullptr;

    switch (role) {
    case Qt::DisplayRole:
        if (row.kind == Row::Kind::Header) {
            return file.label;
        }
        return track ? track->trackName : statusDetailForRow(row.kind, file);
    case IsHeaderRole:
        return row.kind == Row::Kind::Header;
    case IsErrorRole:
        return row.kind == Row::Kind::FileError ||
               (row.kind == Row::Kind::Header && !file.errorText.isEmpty());
    case IsEmptyFileRole:
        return row.kind == Row::Kind::EmptyFile ||
               (row.kind == Row::Kind::Header && file.errorText.isEmpty() && file.tracks.empty());
    case FileIndexRole:
        return row.fileIndex;
    case TrackIndexRole:
        return row.trackIndex;
    case LabelRole:
        return file.label;
    case PathRole:
        return file.path;
    case TruncatedWarningRole:
        return file.truncatedWarning;
    case ErrorTextRole:
        return file.errorText;
    case TrackIdRole:
        return track ? track->trackId : -1;
    case TrackNameRole:
        return track ? track->trackName : QString();
    case VerdictKindRole:
        return track ? track->verdictKind : QString();
    case VerdictLabelRole:
        if (track) {
            return track->verdictLabel;
        }
        if (row.kind == Row::Kind::FileError) {
            return QStringLiteral("error");
        }
        if (row.kind == Row::Kind::EmptyFile) {
            return file.emptyLabel;
        }
        return QString();
    case IsIssueRole:
        return track ? track->isIssue : false;
    case HasSyncCommandRole:
        return track && !track->syncCommand.isEmpty();
    case SyncCommandRole:
        return track ? track->syncCommand : QString();
    case DetailRole:
        if (track) {
            return track->detail;
        }
        return statusDetailForRow(row.kind, file);
    case TrackCountRole:
        return static_cast<int>(file.tracks.size());
    case IssueCountRole:
        return issueCounts_[static_cast<size_t>(row.fileIndex)];
    case EmptyBadgeRole:
        return file.emptyBadge;
    case EmptyLabelRole:
        return file.emptyLabel;
    default:
        return {};
    }
}

QHash<int, QByteArray> ToolReportModel::roleNames() const {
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
        {EmptyBadgeRole, "emptyBadge"},
        {EmptyLabelRole, "emptyLabel"},
    };
}

void ToolReportModel::clear() {
    if (files_.empty() && rows_.empty()) {
        return;
    }
    beginResetModel();
    files_.clear();
    issueCounts_.clear();
    rows_.clear();
    endResetModel();
}

void ToolReportModel::appendFile(ToolFileEntry entry) {
    const int fileIndex = static_cast<int>(files_.size());
    int issues = 0;
    for (const ToolTrackEntry &track : entry.tracks) {
        if (track.isIssue) {
            ++issues;
        }
    }

    std::vector<Row> added;
    added.push_back(Row{Row::Kind::Header, fileIndex, -1});
    if (!entry.errorText.isEmpty()) {
        added.push_back(Row{Row::Kind::FileError, fileIndex, -1});
    } else if (entry.tracks.empty()) {
        added.push_back(Row{Row::Kind::EmptyFile, fileIndex, -1});
    } else {
        added.reserve(1 + entry.tracks.size());
        for (size_t i = 0; i < entry.tracks.size(); ++i) {
            added.push_back(Row{Row::Kind::Track, fileIndex, static_cast<int>(i)});
        }
    }

    // Insert the header and all child rows in one batch so proxy filtering sees the file's
    // children immediately when evaluating the header row.
    const int first = static_cast<int>(rows_.size());
    const int last = first + static_cast<int>(added.size()) - 1;
    beginInsertRows({}, first, last);
    files_.push_back(std::move(entry));
    issueCounts_.push_back(issues);
    rows_.insert(rows_.end(), added.begin(), added.end());
    endInsertRows();
}

int ToolReportModel::fileCount() const { return static_cast<int>(files_.size()); }

const std::vector<ToolFileEntry> &ToolReportModel::files() const { return files_; }

const ToolFileEntry *ToolReportModel::fileAt(int fileIndex) const {
    if (fileIndex < 0 || static_cast<size_t>(fileIndex) >= files_.size()) {
        return nullptr;
    }
    return &files_[static_cast<size_t>(fileIndex)];
}

const ToolReportModel::Row *ToolReportModel::rowAt(int row) const {
    if (row < 0 || static_cast<size_t>(row) >= rows_.size()) {
        return nullptr;
    }
    return &rows_[static_cast<size_t>(row)];
}

ToolReportFilterModel::ToolReportFilterModel(QObject *parent) : QSortFilterProxyModel(parent) {
    setDynamicSortFilter(true);
}

bool ToolReportFilterModel::issuesOnly() const { return issuesOnly_; }

void ToolReportFilterModel::setIssuesOnly(bool on) {
    if (on == issuesOnly_) {
        return;
    }
    beginFilterChange();
    issuesOnly_ = on;
    endFilterChange(QSortFilterProxyModel::Direction::Rows);
    emit issuesOnlyChanged();
}

int ToolReportFilterModel::firstSelectableRow() const {
    const int count = rowCount();
    for (int r = 0; r < count; ++r) {
        if (!isHeaderRow(r)) {
            return r;
        }
    }
    return -1;
}

int ToolReportFilterModel::lastSelectableRow() const {
    for (int r = rowCount() - 1; r >= 0; --r) {
        if (!isHeaderRow(r)) {
            return r;
        }
    }
    return -1;
}

int ToolReportFilterModel::stepSelectableRow(int current, int delta) const {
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

int ToolReportFilterModel::proxyRowFor(int fileIndex, int trackIndex, bool isError,
                                       bool isEmptyFile) const {
    const int count = rowCount();
    for (int r = 0; r < count; ++r) {
        const QModelIndex idx = index(r, 0);
        if (idx.data(ToolReportModel::IsHeaderRole).toBool()) {
            continue;
        }
        if (idx.data(ToolReportModel::FileIndexRole).toInt() == fileIndex &&
            idx.data(ToolReportModel::TrackIndexRole).toInt() == trackIndex &&
            idx.data(ToolReportModel::IsErrorRole).toBool() == isError &&
            idx.data(ToolReportModel::IsEmptyFileRole).toBool() == isEmptyFile) {
            return r;
        }
    }
    return -1;
}

bool ToolReportFilterModel::filterAcceptsRow(int sourceRow, const QModelIndex &sourceParent) const {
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
    if (!idx.data(ToolReportModel::IsHeaderRole).toBool()) {
        return idx.data(ToolReportModel::IsIssueRole).toBool() ||
               idx.data(ToolReportModel::IsErrorRole).toBool();
    }
    const int fileIndex = idx.data(ToolReportModel::FileIndexRole).toInt();
    const int count = src->rowCount(sourceParent);
    for (int r = sourceRow + 1; r < count; ++r) {
        const QModelIndex child = src->index(r, 0, sourceParent);
        if (child.data(ToolReportModel::FileIndexRole).toInt() != fileIndex) {
            break;
        }
        if (!child.data(ToolReportModel::IsHeaderRole).toBool() &&
            (child.data(ToolReportModel::IsIssueRole).toBool() ||
             child.data(ToolReportModel::IsErrorRole).toBool())) {
            return true;
        }
    }
    return false;
}

bool ToolReportFilterModel::isHeaderRow(int proxyRow) const {
    return index(proxyRow, 0).data(ToolReportModel::IsHeaderRole).toBool();
}
