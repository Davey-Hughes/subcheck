// Retime-specific ToolReportBridge subclass driving Preview ASR Retime…: exposes [asr]
// preflight gating (live-reloadable via refreshPreflight), language filtering, retime verdict
// counts, and structured track/cue detail fields.
#pragma once

#include "tool_report_bridge.h"

#include <QString>
#include <QtQml/qqmlregistration.h>

#include <string>
#include <vector>

class RetimeReportBridge : public ToolReportBridge {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QString langsText READ langsText WRITE setLangsText NOTIFY langsTextChanged)
    Q_PROPERTY(bool preflightReady READ preflightReady NOTIFY preflightChanged)
    Q_PROPERTY(QString blockedReason READ blockedReason NOTIFY preflightChanged)
    Q_PROPERTY(QString backendLabel READ backendLabel NOTIFY preflightChanged)
    Q_PROPERTY(int retimedCount READ retimedCount NOTIFY countsChanged)
    Q_PROPERTY(int alignedCount READ alignedCount NOTIFY countsChanged)
    Q_PROPERTY(int skippedCount READ skippedCount NOTIFY countsChanged)
    Q_PROPERTY(int flaggedCueCount READ flaggedCueCount NOTIFY countsChanged)

public:
    explicit RetimeReportBridge(QObject *parent = nullptr);
    ~RetimeReportBridge() override;

    QString langsText() const;
    void setLangsText(const QString &text);
    bool preflightReady() const;
    QString blockedReason() const;
    QString backendLabel() const;
    int retimedCount() const;
    int alignedCount() const;
    int skippedCount() const;
    int flaggedCueCount() const;

    Q_INVOKABLE void refreshPreflight();

signals:
    void langsTextChanged();
    void preflightChanged();

protected:
    // The library's answer, which a test replaces with one that throws.
    virtual subcheck_ffi::RetimePreflight loadPreflight() const;
    bool canStart() const override;
    subcheck_ffi::ToolRequest buildRequest(const std::vector<std::string> &paths) const override;
    void resetToolState() override;
    void handleToolEvent(const subcheck_ffi::ToolEvent &event) override;
    QString buildSummaryText() const override;

private:
    QString langsText_;
    bool preflightReady_ = false;
    QString blockedReason_;
    QString backendLabel_;
    int retimedCount_ = 0;
    int alignedCount_ = 0;
    int skippedCount_ = 0;
    int flaggedCueCount_ = 0;
};
