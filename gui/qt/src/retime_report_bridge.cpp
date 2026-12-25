#include "retime_report_bridge.h"

#include "words.h"

#include <QStringList>
#include <QVariant>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>
#include <exception>
#include <optional>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QString verdictKindString(RetimeVerdictKind kind) {
    switch (kind) {
    case RetimeVerdictKind::kRetimed:
        return QStringLiteral("retimed");
    case RetimeVerdictKind::kAlreadyAligned:
        return QStringLiteral("alreadyAligned");
    case RetimeVerdictKind::kSkipped:
        return QStringLiteral("skipped");
    case RetimeVerdictKind::kUnsupportedFormat:
        return QStringLiteral("unsupportedFormat");
    case RetimeVerdictKind::kNoDialogue:
        return QStringLiteral("noDialogue");
    case RetimeVerdictKind::kNoMatchingAudio:
        return QStringLiteral("noMatchingAudio");
    case RetimeVerdictKind::kReadError:
        return QStringLiteral("readError");
    }
    return {};
}

QVariant optionalU64OrNegOne(const std::optional<uint64_t> &value) {
    return value ? QVariant(static_cast<qlonglong>(*value)) : QVariant(static_cast<qlonglong>(-1));
}

// Signed move durations can legitimately equal -1 ms, so std::nullopt stays an invalid QVariant.
QVariant optionalI64OrNull(const std::optional<int64_t> &value) {
    return value ? QVariant(static_cast<qlonglong>(*value)) : QVariant();
}

QVariantList mapPairedTracks(const std::vector<RetimePairedTrack> &paired) {
    QVariantList out;
    out.reserve(static_cast<qsizetype>(paired.size()));
    for (const RetimePairedTrack &item : paired) {
        out << QVariantMap{
            {QStringLiteral("trackId"), static_cast<int>(item.track_id)},
            {QStringLiteral("trackName"), text(item.track_name)},
        };
    }
    return out;
}

QVariantList mapFlaggedCues(const std::vector<RetimeCueItem> &cues) {
    QVariantList out;
    out.reserve(static_cast<qsizetype>(cues.size()));
    for (const RetimeCueItem &cue : cues) {
        out << QVariantMap{
            {QStringLiteral("cueNumber"), static_cast<int>(cue.cue_number)},
            {QStringLiteral("oldRange"), text(cue.old_range)},
            {QStringLiteral("newRange"), text(cue.new_range)},
            {QStringLiteral("oldStartMs"), static_cast<qlonglong>(cue.old_start_ms)},
            {QStringLiteral("newStartMs"), static_cast<qlonglong>(cue.new_start_ms)},
            {QStringLiteral("moveMs"), static_cast<qlonglong>(cue.move_ms)},
            {QStringLiteral("reason"), text(cue.reason)},
            {QStringLiteral("textPreview"), text(cue.text_preview)},
        };
    }
    return out;
}

ToolTrackEntry toToolTrack(const RetimeTrackReport &track) {
    return ToolTrackEntry{
        .trackId = static_cast<int>(track.track_id),
        .trackName = text(track.track_name),
        .verdictKind = verdictKindString(track.verdict_kind),
        .verdictLabel = text(track.verdict_label),
        .isIssue = track.is_issue,
        .syncCommand = QString(),
        .detail = track.detail ? text(*track.detail) : QString(),
        .detailFields =
            {
                {QStringLiteral("sid"), track.sid ? static_cast<int>(*track.sid) : 0},
                {QStringLiteral("pairedTracks"), mapPairedTracks(track.paired_tracks)},
                {QStringLiteral("audioTrackId"),
                 track.audio_track_id ? static_cast<int>(*track.audio_track_id) : -1},
                {QStringLiteral("audioAid"),
                 track.audio_aid ? static_cast<int>(*track.audio_aid) : 0},
                {QStringLiteral("audioName"),
                 track.audio_name ? text(*track.audio_name) : QString()},
                {QStringLiteral("wordMatchPct"),
                 track.word_match_pct ? static_cast<int>(*track.word_match_pct) : -1},
                {QStringLiteral("matchedWords"), optionalU64OrNegOne(track.matched_words)},
                {QStringLiteral("totalWords"), optionalU64OrNegOne(track.total_words)},
                {QStringLiteral("hasVad"), track.has_vad ? QVariant(*track.has_vad) : QVariant()},
                {QStringLiteral("totalCues"), optionalU64OrNegOne(track.total_cues)},
                {QStringLiteral("untouchedBlocks"), static_cast<qlonglong>(track.untouched_blocks)},
                {QStringLiteral("medianMoveMs"), optionalI64OrNull(track.median_move_ms)},
                {QStringLiteral("p90MoveMs"), optionalI64OrNull(track.p90_move_ms)},
                {QStringLiteral("maxMoveMs"), optionalI64OrNull(track.max_move_ms)},
                {QStringLiteral("vadConfirmed"), optionalU64OrNegOne(track.vad_confirmed)},
                {QStringLiteral("wordOnly"), optionalU64OrNegOne(track.word_only)},
                {QStringLiteral("gapFilled"), optionalU64OrNegOne(track.gap_filled)},
                {QStringLiteral("shifted"), optionalU64OrNegOne(track.shifted)},
                {QStringLiteral("sound"), optionalU64OrNegOne(track.sound)},
                {QStringLiteral("flaggedCount"), static_cast<qlonglong>(track.flagged_count)},
                {QStringLiteral("sampleMs"), track.sample_ms
                                                 ? static_cast<qlonglong>(*track.sample_ms)
                                                 : static_cast<qlonglong>(-1)},
                {QStringLiteral("skipReason"),
                 track.skip_reason ? text(*track.skip_reason) : QString()},
                {QStringLiteral("flaggedCues"), mapFlaggedCues(track.flagged_cues)},
            },
    };
}

} // namespace

RetimeReportBridge::RetimeReportBridge(QObject *parent) : ToolReportBridge(parent) {
    refreshPreflight();
}

RetimeReportBridge::~RetimeReportBridge() {
    // Stop active runs before RetimeReportBridge members tear down so overridden closeToolRun hooks
    // never dispatch after derived destruction.
    closeRun();
}

QString RetimeReportBridge::langsText() const { return langsText_; }

void RetimeReportBridge::setLangsText(const QString &text) {
    if (running() || text == langsText_) {
        return;
    }
    langsText_ = text;
    emit langsTextChanged();
}

bool RetimeReportBridge::preflightReady() const { return preflightReady_; }

QString RetimeReportBridge::blockedReason() const { return blockedReason_; }

QString RetimeReportBridge::backendLabel() const { return backendLabel_; }

int RetimeReportBridge::retimedCount() const { return retimedCount_; }

int RetimeReportBridge::alignedCount() const { return alignedCount_; }

int RetimeReportBridge::skippedCount() const { return skippedCount_; }

int RetimeReportBridge::flaggedCueCount() const { return flaggedCueCount_; }

void RetimeReportBridge::refreshPreflight() {
    // The call can throw, as every call into the library can: a contract mismatch, a Rust panic,
    // text that is not UTF-8. Nothing may throw through Qt's event loop, and the constructor runs
    // this as the main window is made, where a throw would end the process before any window
    // could say why. A throw blocks the tool as an [asr] that is not configured does, with its
    // text as the reason.
    bool nextReady = false;
    QString nextBackend;
    QString nextBlocked;
    try {
        const RetimePreflight pre = loadPreflight();
        nextReady = pre.ready;
        nextBackend = pre.backend_label ? text(*pre.backend_label) : QString();
        nextBlocked =
            pre.ready ? QString()
                      : (pre.error ? text(*pre.error) : QStringLiteral("ASR is not configured."));
    } catch (const std::exception &e) {
        nextReady = false;
        nextBackend.clear();
        nextBlocked = QString::fromUtf8(e.what());
    }
    if (nextReady == preflightReady_ && nextBackend == backendLabel_ &&
        nextBlocked == blockedReason_) {
        return;
    }
    preflightReady_ = nextReady;
    backendLabel_ = nextBackend;
    blockedReason_ = nextBlocked;
    emit preflightChanged();
}

RetimePreflight RetimeReportBridge::loadPreflight() const { return retime_preflight(); }

bool RetimeReportBridge::canStart() const { return preflightReady_; }

ToolRequest RetimeReportBridge::buildRequest(const std::vector<std::string> &paths) const {
    return ToolRequest(ToolRequest::kRetime{paths, parse_tool_langs(langsText_.toStdString())});
}

void RetimeReportBridge::resetToolState() {
    retimedCount_ = 0;
    alignedCount_ = 0;
    skippedCount_ = 0;
    flaggedCueCount_ = 0;
}

void RetimeReportBridge::handleToolEvent(const ToolEvent &event) {
    const auto *fileEvent = std::get_if<ToolEvent::kRetimeFile>(&event.get_variant());
    if (!fileEvent) {
        return;
    }

    const RetimeFileReport &report = fileEvent->report;

    ToolFileEntry entry;
    entry.path = text(report.path);
    entry.label = text(report.label);
    entry.truncatedWarning = report.truncated_warning ? text(*report.truncated_warning) : QString();
    if (report.error) {
        entry.errorText =
            report.error->empty() ? QStringLiteral("Unknown error") : text(*report.error);
    }
    entry.emptyBadge = QStringLiteral("0 tracks");
    entry.emptyLabel = QStringLiteral("no subtitle tracks");
    entry.emptyDetail = QStringLiteral("no subtitle tracks to check");
    entry.renderedText = text(report.rendered_text);
    entry.renderedVerboseText = text(report.rendered_verbose_text);

    if (!report.error.has_value()) {
        entry.tracks.reserve(report.tracks.size());
        for (const RetimeTrackReport &track : report.tracks) {
            switch (track.verdict_kind) {
            case RetimeVerdictKind::kRetimed:
                ++retimedCount_;
                break;
            case RetimeVerdictKind::kAlreadyAligned:
                ++alignedCount_;
                break;
            case RetimeVerdictKind::kSkipped:
                ++skippedCount_;
                break;
            case RetimeVerdictKind::kReadError:
                addErrorCount();
                break;
            case RetimeVerdictKind::kUnsupportedFormat:
            case RetimeVerdictKind::kNoDialogue:
            case RetimeVerdictKind::kNoMatchingAudio:
                break;
            }
            flaggedCueCount_ += static_cast<int>(track.flagged_count);
            entry.tracks.push_back(toToolTrack(track));
        }
    }

    recordFileResult(fileEvent->done, fileEvent->total, std::move(entry));
}

QString RetimeReportBridge::buildSummaryText() const {
    QStringList parts;
    if (fileCount() > 0 || errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(fileCount()), QStringLiteral("file"),
                         QStringLiteral("files"));
    }
    if (retimedCount_ > 0) {
        parts << QStringLiteral("%1 retimed").arg(retimedCount_);
    }
    if (alignedCount_ > 0) {
        parts << QStringLiteral("%1 aligned").arg(alignedCount_);
    }
    if (skippedCount_ > 0) {
        parts << QStringLiteral("%1 skipped").arg(skippedCount_);
    }
    if (errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(errorCount()), QStringLiteral("error"),
                         QStringLiteral("errors"));
    }
    return parts.join(QStringLiteral(" · "));
}
