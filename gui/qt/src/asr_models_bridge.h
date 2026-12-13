// Qt bridge for the Download ASR Models dialog: loads default paths and feature status from core,
// runs streaming GGML model downloads on a background reader thread with mutex-guarded Relay UAF
// protection, supports cooperative cancellation, and exposes the resulting `[asr]` TOML snippet.
#pragma once

#include "subcheck_ffi.hpp"

#include <QObject>
#include <QString>
#include <QThread>
#include <QUrl>
#include <QtQml/qqmlregistration.h>

#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>

class AsrModelsBridge : public QObject {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QString destDir READ destDir WRITE setDestDir NOTIFY destDirChanged)
    Q_PROPERTY(bool vadOnly READ vadOnly WRITE setVadOnly NOTIFY vadOnlyChanged)
    Q_PROPERTY(bool force READ force WRITE setForce NOTIFY forceChanged)
    Q_PROPERTY(bool running READ running NOTIFY runningChanged)
    Q_PROPERTY(bool cancelling READ cancelling NOTIFY cancellingChanged)
    Q_PROPERTY(bool completed READ completed NOTIFY completedChanged)
    Q_PROPERTY(bool progressIndeterminate READ progressIndeterminate NOTIFY progressChanged)
    Q_PROPERTY(double progressValue READ progressValue NOTIFY progressChanged)
    Q_PROPERTY(QString statusMessage READ statusMessage NOTIFY statusChanged)
    Q_PROPERTY(bool statusIsError READ statusIsError NOTIFY statusChanged)
    Q_PROPERTY(QString snippet READ snippet NOTIFY snippetChanged)
    Q_PROPERTY(QString configPath READ configPath NOTIFY defaultsChanged)
    Q_PROPERTY(bool hasAsrFeature READ hasAsrFeature NOTIFY defaultsChanged)
    Q_PROPERTY(bool canStart READ canStart NOTIFY canStartChanged)

public:
    // Seam for offline tests to inject deterministic model download streams without network I/O.
    struct RunHandle {
        virtual ~RunHandle() = default;
        virtual std::optional<subcheck_ffi::AsrModelsEvent> nextEvent() = 0;
        virtual void cancel() = 0;
        virtual void close() = 0;
    };

    explicit AsrModelsBridge(QObject *parent = nullptr);
    ~AsrModelsBridge() override;

    QString destDir() const;
    void setDestDir(const QString &dir);
    bool vadOnly() const;
    void setVadOnly(bool on);
    bool force() const;
    void setForce(bool on);
    bool running() const;
    bool cancelling() const;
    bool completed() const;
    bool progressIndeterminate() const;
    double progressValue() const;
    QString statusMessage() const;
    bool statusIsError() const;
    QString snippet() const;
    QString configPath() const;
    bool hasAsrFeature() const;
    bool canStart() const;

    Q_INVOKABLE void reset();
    Q_INVOKABLE void start();
    Q_INVOKABLE void cancel();
    Q_INVOKABLE void closeRun();
    Q_INVOKABLE void copySnippet();
    Q_INVOKABLE QUrl destFolderUrl() const;

signals:
    void destDirChanged();
    void vadOnlyChanged();
    void forceChanged();
    void runningChanged();
    void cancellingChanged();
    void completedChanged();
    void progressChanged();
    void statusChanged();
    void snippetChanged();
    void defaultsChanged();
    void canStartChanged();

protected:
    virtual subcheck_ffi::AsrModelsDefaults loadDefaults() const;
    virtual std::shared_ptr<RunHandle> startRun(const subcheck_ffi::AsrModelsRequest &request);

private:
    struct Relay {
        std::mutex lock;
        AsrModelsBridge *to = nullptr;
    };

    void onEvent(uint64_t id, const subcheck_ffi::AsrModelsEvent &event);
    void onReaderEnded(uint64_t id, const QString &error);
    void handleProgress(const subcheck_ffi::AsrModelsEvent::kProgress &progress);
    void handleModelDone(const subcheck_ffi::AsrModelsEvent::kModelDone &done);
    void handleFinished(const subcheck_ffi::AsrModelsEvent::kFinished &finished);

    QString destDir_;
    bool vadOnly_ = false;
    bool force_ = false;
    bool running_ = false;
    bool cancelling_ = false;
    bool completed_ = false;
    bool progressIndeterminate_ = false;
    double progressValue_ = 0.0;
    QString statusMessage_;
    bool statusIsError_ = false;
    QString snippet_;
    QString configPath_;
    bool hasAsrFeature_ = true;

    uint64_t runId_ = 0;
    std::shared_ptr<Relay> relay_;
    std::shared_ptr<RunHandle> run_;
    std::unique_ptr<QThread> reader_;
};
