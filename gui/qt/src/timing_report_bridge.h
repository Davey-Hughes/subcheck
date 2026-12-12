// Timing-specific ToolReportBridge subclass driving Check Timing…: preserves TimingReportBridge's
// QML properties and maps TimingFileReport events into ToolFileEntry rows.
#pragma once

#include "tool_report_bridge.h"

#include <QString>
#include <QtQml/qqmlregistration.h>

#include <string>
#include <vector>

class TimingReportBridge : public ToolReportBridge {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QString langsText READ langsText WRITE setLangsText NOTIFY langsTextChanged)
    Q_PROPERTY(int shiftedCount READ shiftedCount NOTIFY countsChanged)
    Q_PROPERTY(int partialCount READ partialCount NOTIFY countsChanged)
    Q_PROPERTY(int conflictCount READ conflictCount NOTIFY countsChanged)
    Q_PROPERTY(int unclearCount READ unclearCount NOTIFY countsChanged)
    Q_PROPERTY(int inSyncCount READ inSyncCount NOTIFY countsChanged)

public:
    explicit TimingReportBridge(QObject *parent = nullptr);
    ~TimingReportBridge() override;

    QString langsText() const;
    void setLangsText(const QString &text);
    int shiftedCount() const;
    int partialCount() const;
    int conflictCount() const;
    int unclearCount() const;
    int inSyncCount() const;

signals:
    void langsTextChanged();

protected:
    subcheck_ffi::ToolRequest buildRequest(const std::vector<std::string> &paths) const override;
    void resetToolState() override;
    void handleToolEvent(const subcheck_ffi::ToolEvent &event) override;
    QString buildSummaryText() const override;
    QString buildAllSyncCommands() const override;

private:
    QString langsText_;
    int shiftedCount_ = 0;
    int partialCount_ = 0;
    int conflictCount_ = 0;
    int unclearCount_ = 0;
    int inSyncCount_ = 0;
    std::vector<subcheck_ffi::TimingFileReport> timingFiles_;
};
