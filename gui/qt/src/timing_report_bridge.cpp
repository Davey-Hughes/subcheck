#include "timing_report_bridge.h"

#include "words.h"

#include <QStringList>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QString verdictKindString(TimingVerdictKind kind) {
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

ToolTrackEntry toToolTrack(const TimingTrackReport &track, const QStringList &offsetHeaders) {
    QVariantList stretches;
    stretches.reserve(static_cast<qsizetype>(track.stretches.size()));
    for (const TimingRangeRow &range : track.stretches) {
        stretches << QVariantMap{
            {QStringLiteral("label"), text(range.label)},
            {QStringLiteral("from"), text(range.from)},
            {QStringLiteral("to"), text(range.to)},
            {QStringLiteral("startMs"),
             range.start_ms ? static_cast<qlonglong>(*range.start_ms) : static_cast<qlonglong>(-1)},
            {QStringLiteral("sampleMs"), range.sample_ms ? static_cast<qlonglong>(*range.sample_ms)
                                                         : static_cast<qlonglong>(-1)},
            {QStringLiteral("sampleExactFrame"), range.sample_exact_frame},
        };
    }

    QVariantList styleRows;
    styleRows.reserve(static_cast<qsizetype>(track.style_rows.size()));
    for (const TimingStyleRow &styleRow : track.style_rows) {
        QVariantList counts;
        counts.reserve(static_cast<qsizetype>(styleRow.counts.size()));
        for (uint64_t count : styleRow.counts) {
            counts << static_cast<qlonglong>(count);
        }
        styleRows << QVariantMap{
            {QStringLiteral("style"), text(styleRow.style)},
            {QStringLiteral("counts"), counts},
            {QStringLiteral("used"), styleRow.used},
        };
    }

    QStringList widePeaks;
    widePeaks.reserve(static_cast<qsizetype>(track.wide_peaks.size()));
    for (const std::string &peak : track.wide_peaks) {
        widePeaks << text(peak);
    }

    return ToolTrackEntry{
        .trackId = static_cast<int>(track.track_id),
        .trackName = text(track.track_name),
        .verdictKind = verdictKindString(track.verdict_kind),
        .verdictLabel = text(track.verdict_label),
        .isIssue = track.is_issue,
        .syncCommand = track.sync_command ? text(*track.sync_command) : QString(),
        .detail = track.detail ? text(*track.detail) : QString(),
        .detailFields =
            {
                {QStringLiteral("sid"), track.sid ? static_cast<int>(*track.sid) : 0},
                {QStringLiteral("sampleMs"), track.sample_ms
                                                 ? static_cast<qlonglong>(*track.sample_ms)
                                                 : static_cast<qlonglong>(-1)},
                {QStringLiteral("sampleExactFrame"), track.sample_exact_frame},
                {QStringLiteral("ownVerdictLabel"),
                 track.own_verdict_label ? text(*track.own_verdict_label) : QString()},
                {QStringLiteral("stretches"), stretches},
                {QStringLiteral("rivalNote"),
                 track.rival_note ? text(*track.rival_note) : QString()},
                {QStringLiteral("sharedNote"),
                 track.shared_note ? text(*track.shared_note) : QString()},
                {QStringLiteral("mixedNote"),
                 track.mixed_note ? text(*track.mixed_note) : QString()},
                {QStringLiteral("offsetHeaders"), offsetHeaders},
                {QStringLiteral("styleRows"), styleRows},
                {QStringLiteral("widePeaks"), widePeaks},
            },
    };
}

} // namespace

TimingReportBridge::TimingReportBridge(QObject *parent) : ToolReportBridge(parent) {}

TimingReportBridge::~TimingReportBridge() {
    // Stop active runs before TimingReportBridge members tear down so overridden closeToolRun
    // hooks never dispatch after derived destruction.
    closeRun();
}

QString TimingReportBridge::langsText() const { return langsText_; }

void TimingReportBridge::setLangsText(const QString &text) {
    if (running() || text == langsText_) {
        return;
    }
    langsText_ = text;
    emit langsTextChanged();
}

int TimingReportBridge::shiftedCount() const { return shiftedCount_; }

int TimingReportBridge::partialCount() const { return partialCount_; }

int TimingReportBridge::conflictCount() const { return conflictCount_; }

int TimingReportBridge::unclearCount() const { return unclearCount_; }

int TimingReportBridge::inSyncCount() const { return inSyncCount_; }

ToolRequest TimingReportBridge::buildRequest(const std::vector<std::string> &paths) const {
    return ToolRequest(ToolRequest::kTiming{paths, parse_tool_langs(langsText_.toStdString())});
}

void TimingReportBridge::resetToolState() {
    shiftedCount_ = 0;
    partialCount_ = 0;
    conflictCount_ = 0;
    unclearCount_ = 0;
    inSyncCount_ = 0;
    timingFiles_.clear();
}

void TimingReportBridge::handleToolEvent(const ToolEvent &event) {
    const auto *fileEvent = std::get_if<ToolEvent::kTimingFile>(&event.get_variant());
    if (!fileEvent) {
        return;
    }

    const TimingFileReport &report = fileEvent->report;
    timingFiles_.push_back(report);

    ToolFileEntry entry;
    entry.path = text(report.path);
    entry.label = text(report.label);
    entry.truncatedWarning = report.truncated_warning ? text(*report.truncated_warning) : QString();
    if (report.error) {
        entry.errorText =
            report.error->empty() ? QStringLiteral("Unknown error") : text(*report.error);
    }
    entry.emptyBadge = QStringLiteral("0 tracks");
    entry.emptyLabel = QStringLiteral("no text tracks");
    entry.emptyDetail = QStringLiteral("no text subtitle tracks to check");
    entry.renderedText = text(report.rendered_text);
    entry.renderedVerboseText = text(report.rendered_verbose_text);
    entry.fileFields = {
        {QStringLiteral("videoFps"), report.video_fps ? text(*report.video_fps) : QString()},
        {QStringLiteral("cutsSummary"),
         report.cuts_summary ? text(*report.cuts_summary) : QString()},
    };

    if (!report.error.has_value()) {
        entry.tracks.reserve(report.tracks.size());
        for (const TimingTrackReport &track : report.tracks) {
            switch (track.verdict_kind) {
            case TimingVerdictKind::kInSync:
                ++inSyncCount_;
                break;
            case TimingVerdictKind::kShifted:
                ++shiftedCount_;
                break;
            case TimingVerdictKind::kPartial:
                ++partialCount_;
                break;
            case TimingVerdictKind::kConflict:
                ++conflictCount_;
                break;
            case TimingVerdictKind::kUnclear:
                ++unclearCount_;
                break;
            case TimingVerdictKind::kReadError:
                addErrorCount();
                break;
            case TimingVerdictKind::kTooFew:
            case TimingVerdictKind::kUnsupported:
                break;
            }
            entry.tracks.push_back(toToolTrack(track, toQStringList(track.offset_headers)));
        }
    }

    recordFileResult(fileEvent->done, fileEvent->total, std::move(entry));
}

QString TimingReportBridge::buildSummaryText() const {
    QStringList parts;
    if (fileCount() > 0 || errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(fileCount()), QStringLiteral("file"),
                         QStringLiteral("files"));
    }
    if (shiftedCount_ > 0) {
        parts << QStringLiteral("%1 shifted").arg(shiftedCount_);
    }
    if (partialCount_ > 0) {
        parts << QStringLiteral("%1 partial").arg(partialCount_);
    }
    if (conflictCount_ > 0) {
        parts << counted(static_cast<uint64_t>(conflictCount_), QStringLiteral("conflict"),
                         QStringLiteral("conflicts"));
    }
    if (unclearCount_ > 0) {
        parts << QStringLiteral("%1 unclear").arg(unclearCount_);
    }
    if (inSyncCount_ > 0) {
        parts << QStringLiteral("%1 in sync").arg(inSyncCount_);
    }
    if (errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(errorCount()), QStringLiteral("error"),
                         QStringLiteral("errors"));
    }
    return parts.join(QStringLiteral(" · "));
}

QString TimingReportBridge::buildAllSyncCommands() const {
    return text(format_timing_sync_commands(timingFiles_));
}
