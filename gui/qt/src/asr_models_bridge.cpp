#include "asr_models_bridge.h"

#include "overloaded.h"
#include "words.h"

#include <QClipboard>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QMetaObject>
#include <QStandardPaths>

#include <algorithm>
#include <exception>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

class FfiRunHandle final : public AsrModelsBridge::RunHandle {
public:
    explicit FfiRunHandle(std::shared_ptr<AsrModelsRun> run) : run_(std::move(run)) {}

    std::optional<AsrModelsEvent> nextEvent() override { return run_->next_event(); }
    void cancel() override { run_->cancel(); }
    void close() override { run_->close(); }

private:
    std::shared_ptr<AsrModelsRun> run_;
};

QString formatBytes(uint64_t bytes) {
    constexpr uint64_t kKiB = 1024ULL;
    constexpr uint64_t kMiB = 1024ULL * 1024ULL;
    constexpr uint64_t kGiB = 1024ULL * 1024ULL * 1024ULL;
    uint64_t div = 0;
    const char *label = nullptr;
    if (bytes >= kGiB) {
        div = kGiB;
        label = "GiB";
    } else if (bytes >= kMiB) {
        div = kMiB;
        label = "MiB";
    } else if (bytes >= kKiB) {
        div = kKiB;
        label = "KiB";
    } else {
        return QStringLiteral("%1 B").arg(bytes);
    }
    const double value = static_cast<double>(bytes) / static_cast<double>(div);
    return QStringLiteral("%1 %2").arg(QString::number(value, 'f', 1), QLatin1String(label));
}

} // namespace

AsrModelsBridge::AsrModelsBridge(QObject *parent) : QObject(parent) {}

AsrModelsBridge::~AsrModelsBridge() { closeRun(); }

QString AsrModelsBridge::destDir() const { return destDir_; }

void AsrModelsBridge::setDestDir(const QString &dir) {
    if (running_ || dir == destDir_) {
        return;
    }
    const bool couldStart = canStart();
    destDir_ = dir;
    emit destDirChanged();
    if (canStart() != couldStart) {
        emit canStartChanged();
    }
}

bool AsrModelsBridge::vadOnly() const { return vadOnly_; }

void AsrModelsBridge::setVadOnly(bool on) {
    if (running_ || on == vadOnly_) {
        return;
    }
    vadOnly_ = on;
    emit vadOnlyChanged();
}

bool AsrModelsBridge::force() const { return force_; }

void AsrModelsBridge::setForce(bool on) {
    if (running_ || on == force_) {
        return;
    }
    force_ = on;
    emit forceChanged();
}

bool AsrModelsBridge::running() const { return running_; }

bool AsrModelsBridge::cancelling() const { return cancelling_; }

bool AsrModelsBridge::completed() const { return completed_; }

bool AsrModelsBridge::progressIndeterminate() const { return progressIndeterminate_; }

double AsrModelsBridge::progressValue() const { return progressValue_; }

QString AsrModelsBridge::statusMessage() const { return statusMessage_; }

bool AsrModelsBridge::statusIsError() const { return statusIsError_; }

QString AsrModelsBridge::snippet() const { return snippet_; }

QString AsrModelsBridge::configPath() const { return configPath_; }

bool AsrModelsBridge::hasAsrFeature() const { return hasAsrFeature_; }

bool AsrModelsBridge::canStart() const { return !running_ && !destDir_.trimmed().isEmpty(); }

void AsrModelsBridge::reset() {
    closeRun();

    QString nextDir;
    QString nextConfigPath;
    bool nextHasAsr = true;
    statusMessage_.clear();
    statusIsError_ = false;
    try {
        const AsrModelsDefaults defs = loadDefaults();
        if (!defs.default_dir.empty()) {
            nextDir = QDir::cleanPath(text(defs.default_dir));
        }
        nextConfigPath = defs.config_path ? text(*defs.config_path) : QString();
        nextHasAsr = defs.has_asr_feature;
    } catch (const std::exception &e) {
        statusMessage_ = QString::fromUtf8(e.what());
        statusIsError_ = true;
    }

    destDir_ = nextDir;
    configPath_ = nextConfigPath;
    hasAsrFeature_ = nextHasAsr;
    vadOnly_ = false;
    force_ = false;
    completed_ = false;
    progressIndeterminate_ = false;
    progressValue_ = 0.0;
    snippet_.clear();

    emit destDirChanged();
    emit defaultsChanged();
    emit vadOnlyChanged();
    emit forceChanged();
    emit completedChanged();
    emit progressChanged();
    emit snippetChanged();
    emit statusChanged();
    emit canStartChanged();
}

void AsrModelsBridge::start() {
    if (!canStart()) {
        return;
    }

    closeRun();

    const QString trimmed = destDir_.trimmed();
    const QString cleaned = QDir::cleanPath(trimmed);

    running_ = true;
    cancelling_ = false;
    completed_ = false;
    progressIndeterminate_ = true;
    progressValue_ = 0.0;
    statusMessage_ = QStringLiteral("Starting download…");
    statusIsError_ = false;
    snippet_.clear();

    emit runningChanged();
    emit cancellingChanged();
    emit completedChanged();
    emit progressChanged();
    emit statusChanged();
    emit snippetChanged();
    emit canStartChanged();

    AsrModelsRequest request{
        cleaned.toStdString(),
        vadOnly_,
        force_,
    };

    try {
        run_ = startRun(request);
    } catch (const std::exception &e) {
        running_ = false;
        progressIndeterminate_ = false;
        statusMessage_ = QString::fromUtf8(e.what());
        statusIsError_ = true;
        emit runningChanged();
        emit progressChanged();
        emit statusChanged();
        emit canStartChanged();
        return;
    }

    const uint64_t id = ++runId_;
    auto activeRelay = std::make_shared<Relay>();
    activeRelay->to = this;
    relay_ = activeRelay;
    std::shared_ptr<RunHandle> activeRun = run_;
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
            while (std::optional<AsrModelsEvent> ev = activeRun->nextEvent()) {
                auto shared = std::make_shared<AsrModelsEvent>(std::move(*ev));
                post([id, shared = std::move(shared)](AsrModelsBridge *target) {
                    target->onEvent(id, *shared);
                });
            }
        } catch (const std::exception &e) {
            error = QString::fromUtf8(e.what());
        }
        post([id, error](AsrModelsBridge *target) { target->onReaderEnded(id, error); });
    }));
    reader_->start();
}

void AsrModelsBridge::cancel() {
    if (!running_ || !run_ || cancelling_) {
        return;
    }
    cancelling_ = true;
    statusMessage_ = QStringLiteral("Cancelling…");
    statusIsError_ = false;
    emit cancellingChanged();
    emit statusChanged();
    try {
        run_->cancel();
    } catch (const std::exception &) {
    }
}

void AsrModelsBridge::closeRun() {
    ++runId_;
    if (relay_) {
        // Detach before closing or releasing reader_ so a late event from a detached thread never
        // posts to a destroyed AsrModelsBridge.
        const std::lock_guard<std::mutex> lock(relay_->lock);
        relay_->to = nullptr;
    }
    bool closedCleanly = true;
    if (run_) {
        try {
            run_->close();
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
    const bool wasIndeterminate = progressIndeterminate_;
    running_ = false;
    cancelling_ = false;
    progressIndeterminate_ = false;
    if (wasRunning) {
        emit runningChanged();
        emit canStartChanged();
    }
    if (wasCancelling) {
        emit cancellingChanged();
    }
    if (wasIndeterminate) {
        emit progressChanged();
    }
}

void AsrModelsBridge::copySnippet() {
    if (!snippet_.isEmpty()) {
        QGuiApplication::clipboard()->setText(snippet_);
    }
}

QUrl AsrModelsBridge::destFolderUrl() const {
    const QString trimmed = destDir_.trimmed();
    if (!trimmed.isEmpty()) {
        QString candidate = QDir::cleanPath(trimmed);
        if (QDir::isAbsolutePath(candidate)) {
            while (!candidate.isEmpty()) {
                if (QDir(candidate).exists()) {
                    return QUrl::fromLocalFile(candidate);
                }
                const QString parent = QFileInfo(candidate).dir().absolutePath();
                if (parent == candidate) {
                    break;
                }
                candidate = parent;
            }
        }
    }
    return QUrl::fromLocalFile(QStandardPaths::writableLocation(QStandardPaths::HomeLocation));
}

AsrModelsDefaults AsrModelsBridge::loadDefaults() const { return asr_models_defaults(); }

std::shared_ptr<AsrModelsBridge::RunHandle>
AsrModelsBridge::startRun(const AsrModelsRequest &request) {
    return std::make_shared<FfiRunHandle>(AsrModelsRun::start(request));
}

void AsrModelsBridge::onEvent(uint64_t id, const AsrModelsEvent &event) {
    if (id != runId_ || !run_) {
        return;
    }
    std::visit(Overloaded{
                   [this](const AsrModelsEvent::kProgress &p) { handleProgress(p); },
                   [this](const AsrModelsEvent::kModelDone &d) { handleModelDone(d); },
                   [this](const AsrModelsEvent::kFinished &f) { handleFinished(f); },
               },
               event.get_variant());
}

void AsrModelsBridge::onReaderEnded(uint64_t id, const QString &error) {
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
        progressIndeterminate_ = false;
        emit runningChanged();
        emit cancellingChanged();
        emit progressChanged();
        emit canStartChanged();
        if (!error.isEmpty()) {
            statusMessage_ = error;
            statusIsError_ = true;
            emit statusChanged();
        }
    }
}

void AsrModelsBridge::handleProgress(const AsrModelsEvent::kProgress &progress) {
    const uint64_t totalModels = std::max<uint64_t>(1, progress.total_models);
    const double totalModelsD = static_cast<double>(totalModels);
    const double completedModels = static_cast<double>(std::min(progress.model_index, totalModels));
    const QString filename = text(progress.filename);
    const uint64_t displayIndex = std::min(progress.model_index + 1, totalModels);

    if (progress.total && *progress.total > 0) {
        const double frac = std::clamp(static_cast<double>(progress.downloaded) /
                                           static_cast<double>(*progress.total),
                                       0.0, 1.0);
        progressIndeterminate_ = false;
        progressValue_ = std::clamp((completedModels + frac) / totalModelsD, 0.0, 1.0);
        if (!cancelling_) {
            statusMessage_ =
                QStringLiteral("Downloading %1 (%2/%3): %4 / %5")
                    .arg(filename)
                    .arg(displayIndex)
                    .arg(totalModels)
                    .arg(formatBytes(progress.downloaded), formatBytes(*progress.total));
            statusIsError_ = false;
        }
    } else {
        progressIndeterminate_ = true;
        progressValue_ = std::clamp(completedModels / totalModelsD, 0.0, 1.0);
        if (!cancelling_) {
            statusMessage_ = progress.downloaded > 0 ? QStringLiteral("Downloading %1 (%2/%3): %4")
                                                           .arg(filename)
                                                           .arg(displayIndex)
                                                           .arg(totalModels)
                                                           .arg(formatBytes(progress.downloaded))
                                                     : QStringLiteral("Downloading %1 (%2/%3)…")
                                                           .arg(filename)
                                                           .arg(displayIndex)
                                                           .arg(totalModels);
            statusIsError_ = false;
        }
    }
    emit progressChanged();
    emit statusChanged();
}

void AsrModelsBridge::handleModelDone(const AsrModelsEvent::kModelDone &done) {
    const uint64_t totalModels = std::max<uint64_t>(1, done.total_models);
    const double nextCompleted = static_cast<double>(std::min(done.model_index + 1, totalModels));
    progressIndeterminate_ = false;
    progressValue_ = std::clamp(nextCompleted / static_cast<double>(totalModels), 0.0, 1.0);
    if (!cancelling_) {
        const QString filename = text(done.filename);
        statusMessage_ =
            done.up_to_date
                ? QStringLiteral("Up to date: %1 (%2)").arg(filename, formatBytes(done.bytes))
                : QStringLiteral("Downloaded %1 (%2)").arg(filename, formatBytes(done.bytes));
        statusIsError_ = false;
    }
    emit progressChanged();
    emit statusChanged();
}

void AsrModelsBridge::handleFinished(const AsrModelsEvent::kFinished &finished) {
    running_ = false;
    cancelling_ = false;
    progressIndeterminate_ = false;

    const QString nextConfig = finished.config_path ? text(*finished.config_path) : QString();
    const bool defaultsModified =
        (nextConfig != configPath_) || (finished.has_asr_feature != hasAsrFeature_);
    configPath_ = nextConfig;
    hasAsrFeature_ = finished.has_asr_feature;

    bool dirModified = false;
    if (finished.cancelled) {
        completed_ = false;
        snippet_.clear();
        statusMessage_ = QStringLiteral("Download cancelled.");
        statusIsError_ = false;
    } else if (finished.error) {
        completed_ = false;
        snippet_.clear();
        statusMessage_ = text(*finished.error);
        statusIsError_ = true;
    } else {
        completed_ = true;
        progressValue_ = 1.0;
        if (finished.dest_dir && !finished.dest_dir->empty()) {
            const QString resolvedDir = QDir::cleanPath(text(*finished.dest_dir));
            if (resolvedDir != destDir_) {
                destDir_ = resolvedDir;
                dirModified = true;
            }
        }
        snippet_ = finished.snippet ? text(*finished.snippet) : QString();
        statusMessage_ = finished.dest_dir && !finished.dest_dir->empty()
                             ? QStringLiteral("Models ready in %1")
                                   .arg(QDir::toNativeSeparators(text(*finished.dest_dir)))
                             : QStringLiteral("Models ready.");
        statusIsError_ = false;
    }

    if (defaultsModified) {
        emit defaultsChanged();
    }
    if (dirModified) {
        emit destDirChanged();
    }
    emit runningChanged();
    emit cancellingChanged();
    emit completedChanged();
    emit progressChanged();
    emit snippetChanged();
    emit statusChanged();
    emit canStartChanged();
}
