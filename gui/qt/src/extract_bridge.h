// Qt bridge for the Extract Subtitle Track dialog: inspects text subtitle tracks off the UI
// thread with generation-counter race protection, manages default/custom output paths and overwrite
// checks, and extracts the chosen track off the UI thread.
#pragma once

#include "subcheck_ffi.hpp"

#include <QObject>
#include <QString>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <memory>
#include <mutex>

class ExtractBridge : public QObject {
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QString sourcePath READ sourcePath NOTIFY sourceChanged)
    Q_PROPERTY(QString truncatedWarning READ truncatedWarning NOTIFY inspectChanged)
    Q_PROPERTY(QVariantList tracks READ tracks NOTIFY tracksChanged)
    Q_PROPERTY(int selectedTrackIndex READ selectedTrackIndex NOTIFY selectedTrackChanged)
    Q_PROPERTY(QString outputPath READ outputPath NOTIFY outputChanged)
    Q_PROPERTY(bool outputCustomized READ outputCustomized NOTIFY outputChanged)
    Q_PROPERTY(bool outputExists READ outputExists NOTIFY outputChanged)
    Q_PROPERTY(bool overwrite READ overwrite WRITE setOverwrite NOTIFY overwriteChanged)
    Q_PROPERTY(bool inspecting READ inspecting NOTIFY inspectingChanged)
    Q_PROPERTY(bool extracting READ extracting NOTIFY extractingChanged)
    Q_PROPERTY(QString statusMessage READ statusMessage NOTIFY statusChanged)
    Q_PROPERTY(bool statusIsError READ statusIsError NOTIFY statusChanged)
    Q_PROPERTY(bool canExtract READ canExtract NOTIFY canExtractChanged)

public:
    explicit ExtractBridge(QObject *parent = nullptr);
    ~ExtractBridge() override;

    QString sourcePath() const;
    QString truncatedWarning() const;
    QVariantList tracks() const;
    int selectedTrackIndex() const;
    QString outputPath() const;
    bool outputCustomized() const;
    bool outputExists() const;
    bool overwrite() const;
    void setOverwrite(bool on);
    bool inspecting() const;
    bool extracting() const;
    QString statusMessage() const;
    bool statusIsError() const;
    bool canExtract() const;

    Q_INVOKABLE void reset(const QString &initialSourcePath);
    Q_INVOKABLE void setSourceFile(const QString &path);
    Q_INVOKABLE void selectTrack(int index);
    Q_INVOKABLE void setOutputFile(const QString &path);
    Q_INVOKABLE void refreshOutputExists();
    Q_INVOKABLE void extract();

signals:
    void sourceChanged();
    void inspectChanged();
    void tracksChanged();
    void selectedTrackChanged();
    void outputChanged();
    void overwriteChanged();
    void inspectingChanged();
    void extractingChanged();
    void statusChanged();
    void canExtractChanged();

private:
    struct Relay {
        std::mutex lock;
        ExtractBridge *to = nullptr;
        std::atomic<uint64_t> generation{0};
        std::condition_variable cv;
        size_t activeWorkers = 0;
    };

    template <typename WorkFn, typename DoneFn>
    void spawnWorker(uint64_t gen, WorkFn work, DoneFn done);
    void onInspectDone(uint64_t gen, const subcheck_ffi::InspectTracksOutcome &outcome);
    void onExtractDone(uint64_t gen, const subcheck_ffi::ExtractOutcome &outcome);
    bool updateOutputExists();
    void applyTrackDefaultOutput();
    void disarmOverwrite();

    std::shared_ptr<Relay> relay_;
    QString sourcePath_;
    QString truncatedWarning_;
    QVariantList tracks_;
    int selectedTrackIndex_ = -1;
    QString outputPath_;
    bool outputCustomized_ = false;
    bool outputExists_ = false;
    bool overwrite_ = false;
    bool inspecting_ = false;
    bool extracting_ = false;
    QString statusMessage_;
    bool statusIsError_ = false;
};
