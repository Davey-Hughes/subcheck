// Audio-specific ToolReportBridge subclass driving Check Audio Sync…: exposes per-verdict track
// counts, maps AudioFileReport events into ToolFileEntry rows, and formats mkvmerge --sync
// commands across checked files.
#pragma once

#include "tool_report_bridge.h"

#include <QString>
#include <QtQml/qqmlregistration.h>

#include <string>
#include <vector>

class AudioReportBridge : public ToolReportBridge {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(int offCount READ offCount NOTIFY countsChanged)
    Q_PROPERTY(int followsOffCount READ followsOffCount NOTIFY countsChanged)
    Q_PROPERTY(int driftsCount READ driftsCount NOTIFY countsChanged)
    Q_PROPERTY(int tooQuietCount READ tooQuietCount NOTIFY countsChanged)
    Q_PROPERTY(int inSyncCount READ inSyncCount NOTIFY countsChanged)
    Q_PROPERTY(int referenceCount READ referenceCount NOTIFY countsChanged)
    Q_PROPERTY(int aloneCount READ aloneCount NOTIFY countsChanged)

public:
    explicit AudioReportBridge(QObject *parent = nullptr);
    ~AudioReportBridge() override;

    int offCount() const;
    int followsOffCount() const;
    int driftsCount() const;
    int tooQuietCount() const;
    int inSyncCount() const;
    int referenceCount() const;
    int aloneCount() const;

protected:
    subcheck_ffi::ToolRequest buildRequest(const std::vector<std::string> &paths) const override;
    void resetToolState() override;
    void handleToolEvent(const subcheck_ffi::ToolEvent &event) override;
    QString buildSummaryText() const override;
    QString buildAllSyncCommands() const override;

private:
    int offCount_ = 0;
    int followsOffCount_ = 0;
    int driftsCount_ = 0;
    int tooQuietCount_ = 0;
    int inSyncCount_ = 0;
    int referenceCount_ = 0;
    int aloneCount_ = 0;
    std::vector<subcheck_ffi::AudioFileReport> audioFiles_;
};
