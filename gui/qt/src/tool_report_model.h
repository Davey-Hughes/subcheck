// Grouped list model and issue-filtering proxy for standalone tool reports: each MKV file emits one
// non-selectable header row followed by either its track rows, one selectable file-error row, or
// one selectable empty-file status row.
#pragma once

#include <QAbstractListModel>
#include <QSortFilterProxyModel>
#include <QString>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <vector>

struct ToolTrackEntry {
    int trackId = -1;
    QString trackName;
    QString verdictKind;
    QString verdictLabel;
    bool isIssue = false;
    QString syncCommand;
    QString detail;
    QVariantMap detailFields;
};

struct ToolFileEntry {
    QString path;
    QString label;
    QString truncatedWarning;
    QString errorText;
    QString emptyBadge;
    QString emptyLabel;
    QString emptyDetail;
    QString renderedText;
    QString renderedVerboseText;
    std::vector<ToolTrackEntry> tracks;
    QVariantMap fileFields;
};

class ToolReportModel : public QAbstractListModel {
    Q_OBJECT

public:
    enum Role {
        IsHeaderRole = Qt::UserRole + 1,
        IsErrorRole,
        IsEmptyFileRole,
        FileIndexRole,
        TrackIndexRole,
        LabelRole,
        PathRole,
        TruncatedWarningRole,
        ErrorTextRole,
        TrackIdRole,
        TrackNameRole,
        VerdictKindRole,
        VerdictLabelRole,
        IsIssueRole,
        HasSyncCommandRole,
        SyncCommandRole,
        DetailRole,
        TrackCountRole,
        IssueCountRole,
        EmptyBadgeRole,
        EmptyLabelRole,
    };

    struct Row {
        enum class Kind { Header, Track, FileError, EmptyFile };

        Kind kind = Kind::Header;
        int fileIndex = -1;
        int trackIndex = -1;
    };

    using QAbstractListModel::QAbstractListModel;

    int rowCount(const QModelIndex &parent = {}) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void clear();
    void appendFile(ToolFileEntry entry);

    int fileCount() const;
    const std::vector<ToolFileEntry> &files() const;
    const ToolFileEntry *fileAt(int fileIndex) const;
    const Row *rowAt(int row) const;

private:
    std::vector<ToolFileEntry> files_;
    std::vector<int> issueCounts_;
    std::vector<Row> rows_;
};

// Filters ToolReportModel between All rows and Issues only: under issuesOnly, clean tracks and
// empty files hide along with their file headers, while issue tracks and file-level error rows
// remain visible with their headers.
class ToolReportFilterModel : public QSortFilterProxyModel {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(bool issuesOnly READ issuesOnly WRITE setIssuesOnly NOTIFY issuesOnlyChanged)

public:
    explicit ToolReportFilterModel(QObject *parent = nullptr);

    bool issuesOnly() const;
    void setIssuesOnly(bool on);

    Q_INVOKABLE int firstSelectableRow() const;
    Q_INVOKABLE int stepSelectableRow(int current, int delta) const;

    int proxyRowFor(int fileIndex, int trackIndex, bool isError, bool isEmptyFile) const;

signals:
    void issuesOnlyChanged();

protected:
    bool filterAcceptsRow(int sourceRow, const QModelIndex &sourceParent) const override;

private:
    bool isHeaderRow(int proxyRow) const;
    int lastSelectableRow() const;

    bool issuesOnly_ = false;
};
