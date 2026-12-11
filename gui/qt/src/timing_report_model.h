// Grouped list model and issue-filtering proxy for standalone timing reports: each MKV file emits
// one non-selectable header row followed by either its track rows, one selectable file-error row,
// or one selectable empty-file status row.
#pragma once

#include "subcheck_ffi.hpp"

#include <QAbstractListModel>
#include <QSortFilterProxyModel>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <vector>

class TimingReportModel : public QAbstractListModel {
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
    void appendFile(subcheck_ffi::TimingFileReport report);

    int fileCount() const;
    const std::vector<subcheck_ffi::TimingFileReport> &files() const;
    const subcheck_ffi::TimingFileReport *fileAt(int fileIndex) const;
    const Row *rowAt(int row) const;

    static QString verdictKindString(subcheck_ffi::TimingVerdictKind kind);

private:
    std::vector<subcheck_ffi::TimingFileReport> files_;
    std::vector<int> issueCounts_;
    std::vector<Row> rows_;
};

// Filters TimingReportModel between All rows and Issues only: under issuesOnly, clean tracks and
// 0-track files hide along with their file headers, while issue tracks and file-level error rows
// remain visible with their headers.
class TimingReportFilterModel : public QSortFilterProxyModel {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(bool issuesOnly READ issuesOnly WRITE setIssuesOnly NOTIFY issuesOnlyChanged)

public:
    explicit TimingReportFilterModel(QObject *parent = nullptr);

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
