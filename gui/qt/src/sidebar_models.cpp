#include "sidebar_models.h"

#include "overloaded.h"
#include "words.h"

#include <algorithm>
#include <variant>

using namespace subcheck_ffi;

namespace {

bool valid(const QAbstractListModel &model, const QModelIndex &index) {
    return model.checkIndex(index, QAbstractItemModel::CheckIndexOption::IndexIsValid |
                                       QAbstractItemModel::CheckIndexOption::ParentIsInvalid);
}

struct ApplyStageWords {
    const char *queued;
    const char *at;
    const char *done;
    const char *failed;
};

ApplyStageWords applyWords(ApplyKind kind) {
    switch (kind) {
    case ApplyKind::kApply:
        return {"Waiting to apply", "Applying", "Applied", "Apply failed"};
    case ApplyKind::kDryRun:
        return {"Waiting to preview", "Previewing", "Previewed", "Preview failed"};
    case ApplyKind::kTracksOnly:
        return {"Waiting to export", "Exporting", "Exported", "Export failed"};
    case ApplyKind::kCheck:
        return {"Waiting to check", "Checking", "Checked OK", "Check failed"};
    }
    return {"Waiting to apply", "Applying", "Applied", "Apply failed"};
}

} // namespace

int FoldersModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : static_cast<int>(folders.size());
}

QVariant FoldersModel::data(const QModelIndex &index, int role) const {
    if (!valid(*this, index)) {
        return {};
    }
    const FolderView &folder = folders[static_cast<size_t>(index.row())];
    switch (role) {
    case Qt::DisplayRole:
    case NameRole:
        return text(folder.name);
    case PathRole:
        return text(folder.path);
    case CountRole:
        return static_cast<int>(folder.to_review);
    case OpenRole:
        return folder.open;
    default:
        return {};
    }
}

QHash<int, QByteArray> FoldersModel::roleNames() const {
    return {{NameRole, "name"}, {PathRole, "path"}, {CountRole, "count"}, {OpenRole, "open"}};
}

void FoldersModel::set(const std::vector<FolderView> &list) {
    const int wasOpen = openRow();
    const bool same =
        list.size() == folders.size() &&
        std::equal(list.begin(), list.end(), folders.begin(),
                   [](const FolderView &a, const FolderView &b) { return a.path == b.path; });
    if (!same) {
        beginResetModel();
        folders = list;
        endResetModel();
    } else {
        folders = list;
        if (!folders.empty()) {
            emit dataChanged(index(0), index(rowCount() - 1));
        }
    }
    const int open = openRow();
    if (open != wasOpen || (!same && open >= 0)) {
        emit openMoved();
    }
}

std::optional<std::string> FoldersModel::pathAt(int row) const {
    if (row < 0 || row >= rowCount()) {
        return std::nullopt;
    }
    return folders[static_cast<size_t>(row)].path;
}

int FoldersModel::openRow() const {
    const auto open = std::find_if(folders.begin(), folders.end(),
                                   [](const FolderView &folder) { return folder.open; });
    return open == folders.end() ? -1 : static_cast<int>(open - folders.begin());
}

FiltersModel::FiltersModel(QObject *parent)
    : QAbstractListModel(parent), rows{{Filter::kAll, QStringLiteral("All"), 0},
                                       {Filter::kPending, QStringLiteral("To Review"), 0},
                                       {Filter::kAccepted, QStringLiteral("Accepted"), 0},
                                       {Filter::kRejected, QStringLiteral("Rejected"), 0}} {}

int FiltersModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : static_cast<int>(rows.size());
}

QVariant FiltersModel::data(const QModelIndex &index, int role) const {
    if (!valid(*this, index)) {
        return {};
    }
    const Shown &row = rows[static_cast<size_t>(index.row())];
    switch (role) {
    case Qt::DisplayRole:
    case NameRole:
        return row.name;
    case CountRole:
        return static_cast<int>(row.count);
    case CurrentRole:
        return row.filter == current;
    default:
        return {};
    }
}

QHash<int, QByteArray> FiltersModel::roleNames() const {
    return {{NameRole, "name"}, {CountRole, "count"}, {CurrentRole, "current"}};
}

void FiltersModel::show(const Summary &summary) {
    for (Shown &row : rows) {
        switch (row.filter) {
        case Filter::kAll:
            row.count = summary.pending + summary.accepted + summary.rejected;
            break;
        case Filter::kPending:
            row.count = summary.pending;
            break;
        case Filter::kAccepted:
            row.count = summary.accepted;
            break;
        case Filter::kRejected:
            row.count = summary.rejected;
            break;
        }
    }
    current = summary.filter;
    emit dataChanged(index(0), index(rowCount() - 1));
}

std::optional<Filter> FiltersModel::filterAt(int row) const {
    if (row < 0 || row >= rowCount()) {
        return std::nullopt;
    }
    return rows[static_cast<size_t>(row)].filter;
}

Filter FiltersModel::next() const {
    for (size_t i = 0; i < rows.size(); ++i) {
        if (rows[i].filter == current) {
            return rows[(i + 1) % rows.size()].filter;
        }
    }
    return rows.front().filter;
}

QString FiltersModel::heading() const {
    for (const Shown &row : rows) {
        if (row.filter == current) {
            const QString name =
                row.filter == Filter::kAll ? QStringLiteral("All Findings") : row.name;
            return QStringLiteral("%1 · %2").arg(name).arg(row.count);
        }
    }
    return {};
}

int EpisodesModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : static_cast<int>(files.size());
}

QVariant EpisodesModel::data(const QModelIndex &index, int role) const {
    if (!valid(*this, index)) {
        return {};
    }
    const FileView &file = files[static_cast<size_t>(index.row())];
    switch (role) {
    case Qt::DisplayRole:
    case LabelRole:
        return text(file.label);
    case PathRole:
        return text(file.path);
    case StageRole:
        return stage(file);
    case CurrentRole:
        return !marked.empty() && file.path == marked;
    case NoFindingsRole:
        return hasNoFindings(file);
    default:
        return {};
    }
}

QHash<int, QByteArray> EpisodesModel::roleNames() const {
    return {{LabelRole, "label"},
            {PathRole, "path"},
            {StageRole, "stage"},
            {CurrentRole, "current"},
            {NoFindingsRole, "noFindings"}};
}

bool EpisodesModel::apply(const FilesSplice &change) {
    if (!splice(*this, files, change.at, change.removed, change.inserted)) {
        return false;
    }
    if (change.removed > change.inserted.size() && rowOf(marked) >= 0) {
        emit followed();
    }
    return true;
}

void EpisodesModel::follow(const std::string &file) {
    if (file == marked) {
        return;
    }
    const int was = rowOf(marked);
    marked = file;
    const int now = rowOf(marked);
    for (int row : {was, now}) {
        if (row >= 0) {
            emit dataChanged(index(row), index(row), {CurrentRole});
        }
    }
    if (now >= 0) {
        emit followed();
    }
}

std::optional<std::string> EpisodesModel::pathAt(int row) const {
    if (row < 0 || row >= rowCount()) {
        return std::nullopt;
    }
    return files[static_cast<size_t>(row)].path;
}

std::optional<std::string> EpisodesModel::labelAt(int row) const {
    if (row < 0 || row >= rowCount()) {
        return std::nullopt;
    }
    return files[static_cast<size_t>(row)].label;
}

std::optional<std::string> EpisodesModel::labelOf(const std::string &file) const {
    return labelAt(rowOf(file));
}

bool EpisodesModel::hasNoFindingsAt(int row) const {
    return row >= 0 && row < rowCount() && hasNoFindings(files[static_cast<size_t>(row)]);
}

std::vector<std::string> EpisodesModel::allPaths() const {
    std::vector<std::string> paths;
    paths.reserve(files.size());
    for (const FileView &file : files) {
        paths.push_back(file.path);
    }
    return paths;
}

int EpisodesModel::rowOf(const std::string &file) const {
    if (file.empty()) {
        return -1;
    }
    for (size_t i = 0; i < files.size(); ++i) {
        if (files[i].path == file) {
            return static_cast<int>(i);
        }
    }
    return -1;
}

QString EpisodesModel::stage(const FileView &file) {
    if (file.applying) {
        return std::visit(
            Overloaded{
                [](const FileApply::kQueued &q) {
                    return QString::fromLatin1(applyWords(q.kind).queued);
                },
                [](const FileApply::kAt &a) { return QString::fromLatin1(applyWords(a.kind).at); },
                [](const FileApply::kDone &d) {
                    return QString::fromLatin1(applyWords(d.kind).done);
                },
                [](const FileApply::kFailed &f) {
                    return QString::fromLatin1(applyWords(f.kind).failed);
                },
            },
            file.applying->get_variant());
    }
    return std::visit(Overloaded{
                          [](const ScanStage::kQueued &) { return QStringLiteral("Waiting"); },
                          [](const ScanStage::kQueuedAgain &) {
                              return QStringLiteral("Waiting to check again");
                          },
                          [](const ScanStage::kReading &) { return QStringLiteral("Checking"); },
                          [](const ScanStage::kAsking &) { return QStringLiteral("Checking"); },
                          [](const ScanStage::kDone &d) {
                              return d.findings == 0 ? QStringLiteral("No findings")
                                                     : QStringLiteral("Checked");
                          },
                          [](const ScanStage::kFailed &) { return QStringLiteral("Failed"); },
                      },
                      file.stage.get_variant());
}

bool EpisodesModel::hasNoFindings(const FileView &file) {
    const auto *done = std::get_if<ScanStage::kDone>(&file.stage.get_variant());
    return !file.applying && done != nullptr && done->findings == 0;
}

EpisodeOrder::EpisodeOrder(EpisodesModel *episodes, QObject *parent)
    : QSortFilterProxyModel(parent) {
    setSourceModel(episodes);
    setDynamicSortFilter(true);
    sort(0);
    connect(episodes, &EpisodesModel::followed, this, &EpisodeOrder::markMoved);
}

bool EpisodeOrder::noFindingsLast() const { return last; }

void EpisodeOrder::setNoFindingsLast(bool on) {
    if (on == last) {
        return;
    }
    last = on;
    invalidate();
    emit noFindingsLastChanged();
    emit reordered();
}

std::optional<int> EpisodeOrder::sourceRow(int row) const {
    if (row < 0 || row >= rowCount()) {
        return std::nullopt;
    }
    return mapToSource(index(row, 0)).row();
}

int EpisodeOrder::markedRow() const {
    const QAbstractItemModel *episodes = sourceModel();
    for (int row = 0; row < episodes->rowCount(); ++row) {
        const QModelIndex at = episodes->index(row, 0);
        if (at.data(EpisodesModel::CurrentRole).toBool()) {
            return mapFromSource(at).row();
        }
    }
    return -1;
}

bool EpisodeOrder::lessThan(const QModelIndex &left, const QModelIndex &right) const {
    if (last) {
        const bool leftNone = left.data(EpisodesModel::NoFindingsRole).toBool();
        const bool rightNone = right.data(EpisodesModel::NoFindingsRole).toBool();
        if (leftNone != rightNone) {
            return rightNone;
        }
    }
    return left.row() < right.row();
}
