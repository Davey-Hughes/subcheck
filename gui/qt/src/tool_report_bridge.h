// Shared QObject base class for streaming standalone ToolRun bridges: owns the reader thread,
// mutex-guarded Relay UAF guard, target normalization, header-safe selection reconciliation, and
// clipboard / QSaveFile export, delegating tool-specific request/event/summary work to subclasses.
#pragma once

#include "subcheck_ffi.hpp"
#include "tool_report_model.h"

#include <QObject>
#include <QString>
#include <QStringList>
#include <QThread>
#include <QUrl>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <vector>

class ToolReportBridge : public QObject {
    Q_OBJECT
    QML_ANONYMOUS
    Q_PROPERTY(QStringList targets READ targets WRITE setTargets NOTIFY targetsChanged)
    Q_PROPERTY(bool running READ running NOTIFY runningChanged)
    Q_PROPERTY(bool cancelling READ cancelling NOTIFY cancellingChanged)
    Q_PROPERTY(int doneCount READ doneCount NOTIFY progressChanged)
    Q_PROPERTY(int totalCount READ totalCount NOTIFY progressChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString summaryText READ summaryText NOTIFY summaryChanged)
    Q_PROPERTY(QStringList warnings READ warnings NOTIFY diagnosticsChanged)
    Q_PROPERTY(QStringList errors READ errors NOTIFY diagnosticsChanged)
    Q_PROPERTY(int fileCount READ fileCount NOTIFY countsChanged)
    Q_PROPERTY(int errorCount READ errorCount NOTIFY countsChanged)
    Q_PROPERTY(int syncCommandCount READ syncCommandCount NOTIFY countsChanged)
    Q_PROPERTY(int totalSelectableCount READ totalSelectableCount NOTIFY countsChanged)
    Q_PROPERTY(int issueSelectableCount READ issueSelectableCount NOTIFY countsChanged)
    Q_PROPERTY(ToolReportFilterModel *rows READ rows CONSTANT)
    Q_PROPERTY(int selectedRow READ selectedRow NOTIFY selectionChanged)
    Q_PROPERTY(QVariantMap selectedDetail READ selectedDetail NOTIFY selectionChanged)
    Q_PROPERTY(bool issuesOnly READ issuesOnly WRITE setIssuesOnly NOTIFY issuesOnlyChanged)

public:
    explicit ToolReportBridge(QObject *parent = nullptr);
    ~ToolReportBridge() override;

    QStringList targets() const;
    bool running() const;
    bool cancelling() const;
    int doneCount() const;
    int totalCount() const;
    QString statusText() const;
    QString summaryText() const;
    QStringList warnings() const;
    QStringList errors() const;
    int fileCount() const;
    int errorCount() const;
    int syncCommandCount() const;
    int totalSelectableCount() const;
    int issueSelectableCount() const;
    ToolReportFilterModel *rows();
    int selectedRow() const;
    QVariantMap selectedDetail() const;
    bool issuesOnly() const;
    void setIssuesOnly(bool on);

    Q_INVOKABLE void addPaths(const QStringList &paths);
    Q_INVOKABLE void removeTarget(int index);
    Q_INVOKABLE void clearTargets();
    Q_INVOKABLE void setTargets(const QStringList &paths);
    Q_INVOKABLE void start();
    Q_INVOKABLE void cancel();
    Q_INVOKABLE void closeRun();
    Q_INVOKABLE void selectRow(int row);
    Q_INVOKABLE void stepSelection(int delta);
    Q_INVOKABLE void copyText(const QString &text);
    Q_INVOKABLE void copyAllSyncCommands();
    Q_INVOKABLE void copyFullReport();
    Q_INVOKABLE bool saveReport(const QUrl &fileUrl);

signals:
    void targetsChanged();
    void runningChanged();
    void cancellingChanged();
    void progressChanged();
    void statusChanged();
    void summaryChanged();
    void diagnosticsChanged();
    void countsChanged();
    void selectionChanged();
    void issuesOnlyChanged();

protected:
    virtual bool canStart() const;
    virtual subcheck_ffi::ToolRequest buildRequest(const std::vector<std::string> &paths) const = 0;
    virtual void resetToolState() = 0;
    virtual void handleToolEvent(const subcheck_ffi::ToolEvent &event) = 0;
    virtual QString buildSummaryText() const = 0;
    virtual QString buildAllSyncCommands() const;
    virtual void closeToolRun(subcheck_ffi::ToolRun &run);

    void recordFileResult(uint64_t done, uint64_t total, ToolFileEntry entry);
    void addErrorCount(int delta = 1);
    void setStatusText(const QString &text);
    static QStringList toQStringList(const std::vector<std::string> &items);

private:
    struct Relay {
        std::mutex lock;
        ToolReportBridge *to = nullptr;
    };

    struct SelectionKey {
        int fileIndex = -1;
        int trackIndex = -1;
        bool isError = false;
        bool isEmptyFile = false;
    };

    void onToolEvent(uint64_t id, const subcheck_ffi::ToolEvent &event);
    void onReaderEnded(uint64_t id, const QString &error);
    void handleStarted(const subcheck_ffi::ToolEvent::kStarted &started);
    void handleFinished(const subcheck_ffi::ToolEvent::kFinished &finished);

    void updateSummaryText();
    std::optional<SelectionKey> currentSelectionKey() const;
    void reconcileSelection(std::optional<SelectionKey> preferred = std::nullopt);
    void applySelection(int proxyRow);
    QVariantMap buildSelectedDetail(int proxyRow) const;

    ToolReportModel model_;
    ToolReportFilterModel filter_;
    QStringList targets_;
    bool running_ = false;
    bool cancelling_ = false;
    int doneCount_ = 0;
    int totalCount_ = 0;
    QString statusText_;
    QString summaryText_;
    QStringList warnings_;
    QStringList errors_;
    int fileCount_ = 0;
    int errorCount_ = 0;
    int syncCommandCount_ = 0;
    int totalSelectableCount_ = 0;
    int issueSelectableCount_ = 0;
    int selectedRow_ = -1;
    QVariantMap selectedDetail_;

    uint64_t runId_ = 0;
    std::shared_ptr<Relay> relay_;
    std::shared_ptr<subcheck_ffi::ToolRun> run_;
    std::unique_ptr<QThread> reader_;
};
