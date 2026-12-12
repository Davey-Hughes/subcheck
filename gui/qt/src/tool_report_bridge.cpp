#include "tool_report_bridge.h"

#include "overloaded.h"
#include "words.h"

#include <QClipboard>
#include <QDir>
#include <QGuiApplication>
#include <QMetaObject>
#include <QSaveFile>

#include <algorithm>
#include <exception>
#include <mutex>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QStringList normalizeTargets(const QStringList &paths) {
    QStringList cleaned;
    cleaned.reserve(paths.size());
    for (const QString &raw : paths) {
        const QString trimmed = raw.trimmed();
        if (trimmed.isEmpty()) {
            continue;
        }
        const QString normalized = QDir::cleanPath(trimmed);
        if (!cleaned.contains(normalized)) {
            cleaned << normalized;
        }
    }
    return cleaned;
}

QString localPathFromUrl(const QUrl &url) {
    if (url.isLocalFile()) {
        return QDir::cleanPath(url.toLocalFile());
    }
    if (url.scheme().isEmpty() && !url.path().isEmpty()) {
        return QDir::cleanPath(url.path());
    }
    return {};
}

QString fileCountWords(int n) {
    return counted(static_cast<uint64_t>(std::max(0, n)), QStringLiteral("file"),
                   QStringLiteral("files"));
}

} // namespace

ToolReportBridge::ToolReportBridge(QObject *parent) : QObject(parent) {
    filter_.setSourceModel(&model_);
}

ToolReportBridge::~ToolReportBridge() { closeRun(); }

QStringList ToolReportBridge::targets() const { return targets_; }

bool ToolReportBridge::running() const { return running_; }

bool ToolReportBridge::cancelling() const { return cancelling_; }

int ToolReportBridge::doneCount() const { return doneCount_; }

int ToolReportBridge::totalCount() const { return totalCount_; }

QString ToolReportBridge::statusText() const { return statusText_; }

QString ToolReportBridge::summaryText() const { return summaryText_; }

QStringList ToolReportBridge::warnings() const { return warnings_; }

QStringList ToolReportBridge::errors() const { return errors_; }

int ToolReportBridge::fileCount() const { return fileCount_; }

int ToolReportBridge::errorCount() const { return errorCount_; }

int ToolReportBridge::syncCommandCount() const { return syncCommandCount_; }

int ToolReportBridge::totalSelectableCount() const { return totalSelectableCount_; }

int ToolReportBridge::issueSelectableCount() const { return issueSelectableCount_; }

ToolReportFilterModel *ToolReportBridge::rows() { return &filter_; }

int ToolReportBridge::selectedRow() const { return selectedRow_; }

QVariantMap ToolReportBridge::selectedDetail() const { return selectedDetail_; }

bool ToolReportBridge::issuesOnly() const { return filter_.issuesOnly(); }

void ToolReportBridge::setIssuesOnly(bool on) {
    if (on == filter_.issuesOnly()) {
        return;
    }
    const std::optional<SelectionKey> previous = currentSelectionKey();
    filter_.setIssuesOnly(on);
    emit issuesOnlyChanged();
    reconcileSelection(previous);
}

void ToolReportBridge::addPaths(const QStringList &paths) {
    if (running_) {
        return;
    }
    QStringList combined = targets_;
    combined.append(paths);
    setTargets(combined);
}

void ToolReportBridge::removeTarget(int index) {
    if (running_ || index < 0 || index >= targets_.size()) {
        return;
    }
    targets_.removeAt(index);
    emit targetsChanged();
}

void ToolReportBridge::clearTargets() {
    if (running_ || targets_.isEmpty()) {
        return;
    }
    targets_.clear();
    emit targetsChanged();
}

void ToolReportBridge::setTargets(const QStringList &paths) {
    if (running_) {
        return;
    }
    const QStringList next = normalizeTargets(paths);
    if (next == targets_) {
        return;
    }
    targets_ = next;
    emit targetsChanged();
}

void ToolReportBridge::start() {
    if (running_ || !canStart()) {
        return;
    }
    if (targets_.isEmpty()) {
        setStatusText(QStringLiteral("Add at least one file or folder to check."));
        return;
    }

    closeRun();

    model_.clear();
    warnings_.clear();
    errors_.clear();
    doneCount_ = 0;
    totalCount_ = 0;
    fileCount_ = 0;
    errorCount_ = 0;
    syncCommandCount_ = 0;
    totalSelectableCount_ = 0;
    issueSelectableCount_ = 0;
    cancelling_ = false;
    running_ = true;
    statusText_ = QStringLiteral("Scanning files…");
    summaryText_.clear();
    selectedRow_ = -1;
    selectedDetail_.clear();
    resetToolState();

    emit runningChanged();
    emit cancellingChanged();
    emit progressChanged();
    emit diagnosticsChanged();
    emit countsChanged();
    emit summaryChanged();
    emit statusChanged();
    emit selectionChanged();

    std::vector<std::string> reqPaths;
    reqPaths.reserve(static_cast<size_t>(targets_.size()));
    for (const QString &target : targets_) {
        reqPaths.push_back(target.toStdString());
    }

    try {
        run_ = ToolRun::start(buildRequest(reqPaths));
    } catch (const std::exception &e) {
        running_ = false;
        emit runningChanged();
        setStatusText(QString::fromUtf8(e.what()));
        return;
    }

    const uint64_t id = ++runId_;
    auto activeRelay = std::make_shared<Relay>();
    activeRelay->to = this;
    relay_ = activeRelay;
    std::shared_ptr<ToolRun> activeRun = run_;
    reader_.reset(QThread::create([activeRelay, id, activeRun]() {
        const auto post = [&activeRelay](auto &&fn) {
            const std::lock_guard<std::mutex> lock(activeRelay->lock);
            if (activeRelay->to) {
                QMetaObject::invokeMethod(
                    activeRelay->to,
                    [target = activeRelay->to, fn = std::forward<decltype(fn)>(fn)]() mutable {
                        fn(target);
                    },
                    Qt::QueuedConnection);
            }
        };
        QString error;
        try {
            while (std::optional<ToolEvent> ev = activeRun->next_event()) {
                auto shared = std::make_shared<ToolEvent>(std::move(*ev));
                post([id, shared = std::move(shared)](ToolReportBridge *target) {
                    target->onToolEvent(id, *shared);
                });
            }
        } catch (const std::exception &e) {
            error = QString::fromUtf8(e.what());
        }
        post([id, error](ToolReportBridge *target) { target->onReaderEnded(id, error); });
    }));
    reader_->start();
}

void ToolReportBridge::cancel() {
    if (!running_ || !run_ || cancelling_) {
        return;
    }
    cancelling_ = true;
    emit cancellingChanged();
    setStatusText(QStringLiteral("Cancelling…"));
    try {
        run_->cancel();
    } catch (const std::exception &) {
    }
}

void ToolReportBridge::closeRun() {
    ++runId_;
    if (relay_) {
        // Detach before closing or releasing reader_ so a late event from a detached thread
        // never posts to a destroyed ToolReportBridge.
        const std::lock_guard<std::mutex> lock(relay_->lock);
        relay_->to = nullptr;
    }
    bool closedCleanly = true;
    if (run_) {
        try {
            // Unblocks next_event() immediately without joining any stalled NAS worker.
            closeToolRun(*run_);
        } catch (const std::exception &) {
            closedCleanly = false;
        }
    }
    if (reader_) {
        if (closedCleanly) {
            reader_->wait();
            reader_.reset();
        } else if (reader_->wait(500)) {
            reader_.reset();
        } else {
            static_cast<void>(reader_.release());
        }
    }
    relay_.reset();
    run_.reset();

    const bool wasRunning = running_;
    const bool wasCancelling = cancelling_;
    running_ = false;
    cancelling_ = false;
    if (wasRunning) {
        emit runningChanged();
    }
    if (wasCancelling) {
        emit cancellingChanged();
    }
}

void ToolReportBridge::selectRow(int row) {
    if (row == -1) {
        applySelection(-1);
        return;
    }
    if (row < 0 || row >= filter_.rowCount()) {
        return;
    }
    if (filter_.index(row, 0).data(ToolReportModel::IsHeaderRole).toBool()) {
        return;
    }
    applySelection(row);
}

void ToolReportBridge::stepSelection(int delta) {
    const int next = filter_.stepSelectableRow(selectedRow_, delta);
    if (next >= 0) {
        applySelection(next);
    }
}

void ToolReportBridge::copyText(const QString &value) {
    QGuiApplication::clipboard()->setText(value);
}

void ToolReportBridge::copyAllSyncCommands() {
    try {
        const QString formatted = buildAllSyncCommands();
        if (!formatted.isEmpty()) {
            copyText(formatted);
        }
    } catch (const std::exception &e) {
        setStatusText(QString::fromUtf8(e.what()));
    }
}

void ToolReportBridge::copyFullReport() {
    QString out;
    for (const ToolFileEntry &file : model_.files()) {
        out += file.renderedText;
    }
    if (!out.isEmpty()) {
        copyText(out);
    }
}

bool ToolReportBridge::saveReport(const QUrl &fileUrl) {
    const QString path = localPathFromUrl(fileUrl);
    if (path.isEmpty()) {
        setStatusText(QStringLiteral("Failed to save report: invalid file location."));
        return false;
    }
    QString out;
    for (const ToolFileEntry &file : model_.files()) {
        out += file.renderedVerboseText;
    }
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Text)) {
        setStatusText(QStringLiteral("Failed to save report: %1").arg(file.errorString()));
        return false;
    }
    const QByteArray bytes = out.toUtf8();
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatusText(QStringLiteral("Failed to save report: %1").arg(file.errorString()));
        return false;
    }
    setStatusText(QStringLiteral("Saved report to %1").arg(QDir::toNativeSeparators(path)));
    return true;
}

bool ToolReportBridge::canStart() const { return true; }

QString ToolReportBridge::buildAllSyncCommands() const { return {}; }

void ToolReportBridge::closeToolRun(ToolRun &run) { run.close(); }

void ToolReportBridge::recordFileResult(uint64_t done, uint64_t total, ToolFileEntry entry) {
    doneCount_ = static_cast<int>(done);
    totalCount_ = static_cast<int>(total);
    ++fileCount_;
    if (!entry.errorText.isEmpty()) {
        ++errorCount_;
        ++totalSelectableCount_;
        ++issueSelectableCount_;
    } else if (entry.tracks.empty()) {
        ++totalSelectableCount_;
    } else {
        for (const ToolTrackEntry &track : entry.tracks) {
            ++totalSelectableCount_;
            if (track.isIssue) {
                ++issueSelectableCount_;
            }
            if (!track.syncCommand.isEmpty()) {
                ++syncCommandCount_;
            }
        }
    }

    model_.appendFile(std::move(entry));
    if (selectedRow_ < 0) {
        reconcileSelection();
    }

    emit progressChanged();
    emit countsChanged();
    updateSummaryText();

    if (!cancelling_) {
        setStatusText(
            QStringLiteral("Checking %1 of %2…").arg(doneCount_).arg(fileCountWords(totalCount_)));
    }
}

void ToolReportBridge::addErrorCount(int delta) { errorCount_ += delta; }

void ToolReportBridge::setStatusText(const QString &value) {
    if (value == statusText_) {
        return;
    }
    statusText_ = value;
    emit statusChanged();
}

QStringList ToolReportBridge::toQStringList(const std::vector<std::string> &items) {
    QStringList out;
    out.reserve(static_cast<qsizetype>(items.size()));
    for (const std::string &item : items) {
        out << text(item);
    }
    return out;
}

void ToolReportBridge::onToolEvent(uint64_t id, const ToolEvent &event) {
    if (id != runId_ || !run_) {
        return;
    }
    std::visit(Overloaded{
                   [this](const ToolEvent::kStarted &started) { handleStarted(started); },
                   [this](const ToolEvent::kFinished &finished) { handleFinished(finished); },
                   [this, &event](const ToolEvent::kTimingFile &) { handleToolEvent(event); },
                   [this, &event](const ToolEvent::kAudioFile &) { handleToolEvent(event); },
                   [this, &event](const ToolEvent::kRetimeFile &) { handleToolEvent(event); },
               },
               event.get_variant());
}

void ToolReportBridge::onReaderEnded(uint64_t id, const QString &error) {
    if (id != runId_) {
        return;
    }
    if (reader_) {
        reader_->wait();
        reader_.reset();
    }
    relay_.reset();
    run_.reset();
    if (running_ || cancelling_) {
        running_ = false;
        cancelling_ = false;
        emit runningChanged();
        emit cancellingChanged();
        if (!error.isEmpty()) {
            setStatusText(error);
        }
    }
}

void ToolReportBridge::handleStarted(const ToolEvent::kStarted &started) {
    totalCount_ = static_cast<int>(started.total);
    doneCount_ = 0;
    warnings_ = toQStringList(started.warnings);
    errors_ = toQStringList(started.errors);
    errorCount_ += static_cast<int>(started.errors.size());

    emit progressChanged();
    emit diagnosticsChanged();
    emit countsChanged();
    updateSummaryText();

    if (totalCount_ > 0) {
        setStatusText(QStringLiteral("Checking 0 of %1…").arg(fileCountWords(totalCount_)));
    } else if (!errors_.isEmpty()) {
        setStatusText(errors_.constFirst());
    } else {
        setStatusText(QStringLiteral("No MKV files found."));
    }
}

void ToolReportBridge::handleFinished(const ToolEvent::kFinished &finished) {
    running_ = false;
    cancelling_ = false;
    emit runningChanged();
    emit cancellingChanged();
    reconcileSelection(currentSelectionKey());
    updateSummaryText();

    if (finished.cancelled) {
        if (totalCount_ > 0) {
            setStatusText(QStringLiteral("Cancelled after %1 of %2")
                              .arg(doneCount_)
                              .arg(fileCountWords(totalCount_)));
        } else {
            setStatusText(QStringLiteral("Cancelled"));
        }
        return;
    }

    if (fileCount_ == 0 && !errors_.isEmpty()) {
        setStatusText(errors_.constFirst());
    } else if (!summaryText_.isEmpty()) {
        setStatusText(summaryText_);
    } else {
        setStatusText(QStringLiteral("No MKV files found."));
    }
}

void ToolReportBridge::updateSummaryText() {
    const QString next = buildSummaryText();
    if (next != summaryText_) {
        summaryText_ = next;
        emit summaryChanged();
    }
}

std::optional<ToolReportBridge::SelectionKey> ToolReportBridge::currentSelectionKey() const {
    if (selectedRow_ < 0 || selectedRow_ >= filter_.rowCount()) {
        return std::nullopt;
    }
    const QModelIndex idx = filter_.index(selectedRow_, 0);
    if (!idx.isValid() || idx.data(ToolReportModel::IsHeaderRole).toBool()) {
        return std::nullopt;
    }
    return SelectionKey{
        idx.data(ToolReportModel::FileIndexRole).toInt(),
        idx.data(ToolReportModel::TrackIndexRole).toInt(),
        idx.data(ToolReportModel::IsErrorRole).toBool(),
        idx.data(ToolReportModel::IsEmptyFileRole).toBool(),
    };
}

void ToolReportBridge::reconcileSelection(std::optional<SelectionKey> preferred) {
    int nextRow = -1;
    if (preferred) {
        nextRow = filter_.proxyRowFor(preferred->fileIndex, preferred->trackIndex,
                                      preferred->isError, preferred->isEmptyFile);
    }
    if (nextRow < 0) {
        nextRow = filter_.firstSelectableRow();
    }
    applySelection(nextRow);
}

void ToolReportBridge::applySelection(int proxyRow) {
    const QVariantMap detail = buildSelectedDetail(proxyRow);
    if (proxyRow == selectedRow_ && detail == selectedDetail_) {
        return;
    }
    selectedRow_ = proxyRow;
    selectedDetail_ = detail;
    emit selectionChanged();
}

QVariantMap ToolReportBridge::buildSelectedDetail(int proxyRow) const {
    if (proxyRow < 0 || proxyRow >= filter_.rowCount()) {
        return {};
    }
    const QModelIndex proxyIdx = filter_.index(proxyRow, 0);
    if (!proxyIdx.isValid() || proxyIdx.data(ToolReportModel::IsHeaderRole).toBool()) {
        return {};
    }
    const int sourceRow = filter_.mapToSource(proxyIdx).row();
    const ToolReportModel::Row *row = model_.rowAt(sourceRow);
    const ToolFileEntry *file = row ? model_.fileAt(row->fileIndex) : nullptr;
    if (!row || !file) {
        return {};
    }

    QVariantMap out{
        {QStringLiteral("valid"), true},
        {QStringLiteral("isError"), row->kind == ToolReportModel::Row::Kind::FileError},
        {QStringLiteral("isEmptyFile"), row->kind == ToolReportModel::Row::Kind::EmptyFile},
        {QStringLiteral("isTrack"), row->kind == ToolReportModel::Row::Kind::Track},
        {QStringLiteral("fileIndex"), row->fileIndex},
        {QStringLiteral("trackIndex"), row->trackIndex},
        {QStringLiteral("label"), file->label},
        {QStringLiteral("path"), file->path},
        {QStringLiteral("truncatedWarning"), file->truncatedWarning},
        {QStringLiteral("errorText"), file->errorText},
        {QStringLiteral("emptyBadge"), file->emptyBadge},
        {QStringLiteral("emptyLabel"), file->emptyLabel},
    };
    for (auto it = file->fileFields.cbegin(); it != file->fileFields.cend(); ++it) {
        out.insert(it.key(), it.value());
    }

    if (row->kind != ToolReportModel::Row::Kind::Track || row->trackIndex < 0 ||
        static_cast<size_t>(row->trackIndex) >= file->tracks.size()) {
        out.insert(QStringLiteral("trackId"), -1);
        out.insert(QStringLiteral("trackName"), QString());
        out.insert(QStringLiteral("verdictKind"), QString());
        out.insert(QStringLiteral("verdictLabel"),
                   row->kind == ToolReportModel::Row::Kind::FileError ? QStringLiteral("error")
                                                                      : file->emptyLabel);
        out.insert(QStringLiteral("isIssue"), false);
        out.insert(QStringLiteral("detail"), row->kind == ToolReportModel::Row::Kind::FileError
                                                 ? file->errorText
                                                 : file->emptyDetail);
        out.insert(QStringLiteral("syncCommand"), QString());
        return out;
    }

    const ToolTrackEntry &track = file->tracks[static_cast<size_t>(row->trackIndex)];
    out.insert(QStringLiteral("trackId"), track.trackId);
    out.insert(QStringLiteral("trackName"), track.trackName);
    out.insert(QStringLiteral("verdictKind"), track.verdictKind);
    out.insert(QStringLiteral("verdictLabel"), track.verdictLabel);
    out.insert(QStringLiteral("isIssue"), track.isIssue);
    out.insert(QStringLiteral("detail"), track.detail);
    out.insert(QStringLiteral("syncCommand"), track.syncCommand);
    for (auto it = track.detailFields.cbegin(); it != track.detailFields.cend(); ++it) {
        out.insert(it.key(), it.value());
    }
    return out;
}
