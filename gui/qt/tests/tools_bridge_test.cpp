// End-to-end tests for TimingReportBridge, AudioReportBridge, RetimeReportBridge, and ExtractBridge
// against real fixture and generated MKVs, including NAS-stall-safe close/teardown, preflight,
// mid-subprocess cancellation, selection reconciliation on filter toggle, and QML registration.
#include "asr_models_bridge.h"
#include "audio_report_bridge.h"
#include "extract_bridge.h"
#include "offscreen_main.h"
#include "retime_report_bridge.h"
#include "timing_report_bridge.h"
#include "tool_report_model.h"

#include <QClipboard>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QProcess>
#include <QQmlComponent>
#include <QQmlEngine>
#include <QSignalSpy>
#include <QStandardPaths>
#include <QTemporaryDir>
#include <QTest>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>
#include <QtEndian>
#include <QtQml/QQmlExtensionPlugin>

#include <algorithm>
#include <cmath>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <fcntl.h>
#include <functional>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

Q_IMPORT_QML_PLUGIN(SubcheckPlugin)

namespace {

class ThrowingToolCloseBridge : public TimingReportBridge {
public:
    using TimingReportBridge::TimingReportBridge;
    bool closeCalled = false;

protected:
    void closeToolRun(subcheck_ffi::ToolRun &) override {
        closeCalled = true;
        throw std::runtime_error("close panicked");
    }
};

class ThrowingPreflightBridge : public RetimeReportBridge {
public:
    using RetimeReportBridge::RetimeReportBridge;
    bool throws = false;

protected:
    subcheck_ffi::RetimePreflight loadPreflight() const override {
        if (throws) {
            throw std::runtime_error("preflight panicked");
        }
        return RetimeReportBridge::loadPreflight();
    }
};

class FakeAsrModelsBridge : public AsrModelsBridge {
public:
    using AsrModelsBridge::AsrModelsBridge;
    ~FakeAsrModelsBridge() override { closeRun(); }

    struct ScriptedRun final : public RunHandle {
        std::mutex lock;
        std::condition_variable cv;
        std::deque<subcheck_ffi::AsrModelsEvent> events;
        bool holdForCancel = false;
        bool cancelled = false;
        bool closed = false;
        bool throwOnNext = false;
        bool throwOnCancel = false;
        bool throwOnClose = false;
        bool hangOnClose = false;

        std::optional<subcheck_ffi::AsrModelsEvent> nextEvent() override {
            std::unique_lock<std::mutex> guard(lock);
            if (throwOnNext) {
                throwOnNext = false;
                throw std::runtime_error("next_event failed");
            }
            if (!events.empty()) {
                subcheck_ffi::AsrModelsEvent ev = std::move(events.front());
                events.pop_front();
                return ev;
            }
            if (holdForCancel) {
                cv.wait(guard, [&] { return cancelled || closed; });
                holdForCancel = false;
                if (closed && !cancelled) {
                    return std::nullopt;
                }
                if (cancelled) {
                    return subcheck_ffi::AsrModelsEvent(subcheck_ffi::AsrModelsEvent::kFinished{
                        true,
                        std::nullopt,
                        std::nullopt,
                        std::nullopt,
                        std::nullopt,
                        true,
                    });
                }
            }
            if (hangOnClose) {
                cv.wait_for(guard, std::chrono::milliseconds(900), [&] { return false; });
                return std::nullopt;
            }
            return std::nullopt;
        }

        void cancel() override {
            {
                std::lock_guard<std::mutex> guard(lock);
                cancelled = true;
            }
            cv.notify_all();
            if (throwOnCancel) {
                throw std::runtime_error("cancel failed");
            }
        }

        void close() override {
            if (throwOnClose) {
                throw std::runtime_error("close failed");
            }
            {
                std::lock_guard<std::mutex> guard(lock);
                closed = true;
            }
            cv.notify_all();
        }
    };

    subcheck_ffi::AsrModelsDefaults defaultsValue{
        "/tmp/default-models",    std::string("/tmp/config.toml"), true,
        "ggml-small.en-q5_1.bin", "ggml-silero-v6.2.0.bin",
    };
    bool throwOnDefaults = false;
    bool throwOnStart = false;
    std::shared_ptr<ScriptedRun> nextRun;
    std::optional<subcheck_ffi::AsrModelsRequest> lastRequest;

protected:
    subcheck_ffi::AsrModelsDefaults loadDefaults() const override {
        if (throwOnDefaults) {
            throw std::runtime_error("defaults failed");
        }
        return defaultsValue;
    }

    std::shared_ptr<RunHandle> startRun(const subcheck_ffi::AsrModelsRequest &request) override {
        lastRequest = request;
        if (throwOnStart) {
            throw std::runtime_error("start failed");
        }
        return nextRun;
    }
};

QString fixturePath(const QString &name) {
    return QDir::cleanPath(QStringLiteral(SUBCHECK_FIXTURES_DIR) + QLatin1Char('/') + name);
}

QByteArray readAllBytes(const QString &path) {
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return {};
    }
    return file.readAll();
}

void unblockFifo(const QString &fifoPath) {
    const int fd = ::open(QFile::encodeName(fifoPath).constData(), O_WRONLY | O_NONBLOCK);
    if (fd >= 0) {
        ::close(fd);
    }
}

class ScopedEnv {
public:
    ScopedEnv(const char *name, const QByteArray &value)
        : name_(name), had_(qEnvironmentVariableIsSet(name)), prev_(qgetenv(name)) {
        qputenv(name_, value);
    }
    ~ScopedEnv() {
        if (had_) {
            qputenv(name_, prev_);
        } else {
            qunsetenv(name_);
        }
    }
    ScopedEnv(const ScopedEnv &) = delete;
    ScopedEnv &operator=(const ScopedEnv &) = delete;

private:
    const char *name_;
    bool had_;
    QByteArray prev_;
};

bool writeFileBytes(const QString &path, const QByteArray &bytes) {
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return false;
    }
    return file.write(bytes) == bytes.size();
}

bool writeExecutableScript(const QString &path, const QByteArray &body) {
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return false;
    }
    if (file.write(body) != body.size()) {
        return false;
    }
    return file.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner |
                               QFileDevice::ExeOwner);
}

bool runExternal(const QString &program, const QStringList &args) {
    QProcess proc;
    proc.start(program, args);
    if (!proc.waitForFinished(30000)) {
        qWarning() << program << args << "timed out";
        return false;
    }
    if (proc.exitStatus() != QProcess::NormalExit || proc.exitCode() != 0) {
        qWarning() << program << args << "failed:" << proc.readAllStandardError();
        return false;
    }
    return true;
}

std::vector<float> burstSamples(uint64_t seed, double seconds, uint32_t rate, double shiftSeconds) {
    uint64_t state = (seed * UINT64_C(0x9E3779B97F4A7C15)) | 1ULL;
    const auto next = [&state]() -> double {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        return static_cast<double>(state >> 11) / static_cast<double>(1ULL << 53);
    };
    const double rateF = static_cast<double>(rate);
    const size_t len = static_cast<size_t>(seconds * rateF);
    std::vector<float> out(len, 0.0F);
    constexpr double kTau = 6.28318530717958647692;
    const size_t bursts = static_cast<size_t>(seconds * 6.0);
    for (size_t b = 0; b < bursts; ++b) {
        const double centre = 0.2 + next() * (seconds - 0.4) + shiftSeconds;
        const double freq = 300.0 + next() * 2700.0;
        const double width = 0.002 + next() * 0.003;
        const double phase = next() * kTau;
        const size_t from =
            static_cast<size_t>(std::max(0.0, std::floor((centre - 5.0 * width) * rateF)));
        const size_t to =
            std::min(len, static_cast<size_t>(std::ceil((centre + 5.0 * width) * rateF)));
        for (size_t i = from; i < to; ++i) {
            const double t = static_cast<double>(i) / rateF - centre;
            const double env = std::exp(-0.5 * (t / width) * (t / width));
            out[i] += static_cast<float>(0.3 * env * std::sin(kTau * freq * t + phase));
        }
    }
    return out;
}

bool writeMonoPcmWav(const QString &path, const std::vector<float> &samples,
                     uint32_t sampleRate = 48000) {
    const uint32_t dataBytes = static_cast<uint32_t>(samples.size() * sizeof(int16_t));
    QByteArray wav;
    wav.resize(44 + static_cast<qsizetype>(dataBytes));
    uchar *p = reinterpret_cast<uchar *>(wav.data());
    std::memcpy(p, "RIFF", 4);
    qToLittleEndian<uint32_t>(36U + dataBytes, p + 4);
    std::memcpy(p + 8, "WAVEfmt ", 8);
    qToLittleEndian<uint32_t>(16U, p + 16);
    qToLittleEndian<uint16_t>(1U, p + 20);
    qToLittleEndian<uint16_t>(1U, p + 22);
    qToLittleEndian<uint32_t>(sampleRate, p + 24);
    qToLittleEndian<uint32_t>(sampleRate * 2U, p + 28);
    qToLittleEndian<uint16_t>(2U, p + 32);
    qToLittleEndian<uint16_t>(16U, p + 34);
    std::memcpy(p + 36, "data", 4);
    qToLittleEndian<uint32_t>(dataBytes, p + 40);
    for (size_t i = 0; i < samples.size(); ++i) {
        const double scaled = std::clamp(static_cast<double>(samples[i]), -1.0, 1.0) * 32767.0;
        qToLittleEndian<int16_t>(static_cast<int16_t>(std::llround(scaled)),
                                 p + 44 + static_cast<ptrdiff_t>(i * 2));
    }
    return writeFileBytes(path, wav);
}

QString formatAssTimestamp(int64_t ms) {
    return QStringLiteral("%1:%2:%3.%4")
        .arg(ms / 3600000)
        .arg((ms / 60000) % 60, 2, 10, QChar('0'))
        .arg((ms / 1000) % 60, 2, 10, QChar('0'))
        .arg((ms % 1000) / 10, 2, 10, QChar('0'));
}

QString formatSrtTimestamp(int64_t ms) {
    return QStringLiteral("%1:%2:%3,%4")
        .arg(ms / 3600000, 2, 10, QChar('0'))
        .arg((ms / 60000) % 60, 2, 10, QChar('0'))
        .arg((ms / 1000) % 60, 2, 10, QChar('0'))
        .arg(ms % 1000, 3, 10, QChar('0'));
}

struct CueSpec {
    int64_t startMs;
    int64_t endMs;
    QString text;
};

QByteArray buildAsrJsonForCues(const std::vector<CueSpec> &cues) {
    QStringList words;
    QStringList speech;
    for (const CueSpec &cue : cues) {
        const int64_t onset = cue.startMs + 550;
        speech << QStringLiteral("[%1, %2]").arg(onset).arg(onset + 1000);
        const QStringList tokens = cue.text.split(QLatin1Char(' '), Qt::SkipEmptyParts);
        for (int wi = 0; wi < tokens.size(); ++wi) {
            const int64_t ws = onset + static_cast<int64_t>(wi) * 220;
            words << QStringLiteral("[%1, %2, \"%3\", 0.95]").arg(ws).arg(ws + 190).arg(tokens[wi]);
        }
    }
    return QStringLiteral("{\"words\": [%1], \"speech\": [%2]}")
        .arg(words.join(QStringLiteral(", ")), speech.join(QStringLiteral(", ")))
        .toUtf8();
}

QByteArray ebmlEl(const QByteArray &id, const QByteArray &data) {
    QByteArray out = id;
    const qsizetype len = data.size();
    if (len < 0x7F) {
        out.append(static_cast<char>(0x80 | len));
    } else {
        const uint16_t v = static_cast<uint16_t>(0x4000U | static_cast<uint16_t>(len));
        out.append(static_cast<char>(v >> 8));
        out.append(static_cast<char>(v & 0xFF));
    }
    out.append(data);
    return out;
}

QByteArray u64Be(uint64_t value) {
    QByteArray out(8, '\0');
    qToBigEndian<uint64_t>(value, out.data());
    return out;
}

QByteArray u32Be(uint32_t value) {
    QByteArray out(4, '\0');
    qToBigEndian<uint32_t>(value, out.data());
    return out;
}

QByteArray ebmlEl32(const QByteArray &id, const QByteArray &data) {
    QByteArray out = id;
    out.append(u32Be(0x10000000U | static_cast<uint32_t>(data.size())));
    out.append(data);
    return out;
}

bool buildPartialTimingMkv(const QString &path) {
    constexpr uint64_t kFrameNs = 41708333ULL;
    const auto frameMs = [](int64_t n) -> int64_t {
        return static_cast<int64_t>((static_cast<unsigned __int128>(n) * kFrameNs + 500000ULL) /
                                    1000000ULL);
    };

    std::vector<int64_t> cuts;
    cuts.reserve(140);
    uint64_t seed = 0x2545f4914f6cdd1dULL;
    int64_t at = 240;
    for (int i = 0; i < 140; ++i) {
        cuts.push_back(at);
        seed = seed * 6364136223846793005ULL + 1442695040888963407ULL;
        at += 8 + static_cast<int64_t>((seed >> 33) % 112ULL);
    }

    const QByteArray info = ebmlEl32(QByteArray::fromHex("1549A966"),
                                     ebmlEl32(QByteArray::fromHex("2AD7B1"), u64Be(1000000)));
    const QByteArray videoEntry =
        ebmlEl32(QByteArray::fromHex("D7"), u64Be(1)) +
        ebmlEl32(QByteArray::fromHex("73C5"), u64Be(1)) +
        ebmlEl32(QByteArray::fromHex("83"), u64Be(1)) +
        ebmlEl32(QByteArray::fromHex("86"), QByteArrayLiteral("V_MPEG4/ISO/AVC")) +
        ebmlEl32(QByteArray::fromHex("23E383"), u64Be(kFrameNs));
    const QByteArray subEntry =
        ebmlEl32(QByteArray::fromHex("D7"), u64Be(2)) +
        ebmlEl32(QByteArray::fromHex("73C5"), u64Be(2)) +
        ebmlEl32(QByteArray::fromHex("83"), u64Be(0x11)) +
        ebmlEl32(QByteArray::fromHex("86"), QByteArrayLiteral("S_TEXT/ASS")) +
        ebmlEl32(QByteArray::fromHex("22B59C"), QByteArrayLiteral("eng")) +
        ebmlEl32(QByteArray::fromHex("536E"), QByteArrayLiteral("Partial"));
    const QByteArray tracks = ebmlEl32(QByteArray::fromHex("1654AE6B"),
                                       ebmlEl32(QByteArray::fromHex("AE"), videoEntry) +
                                           ebmlEl32(QByteArray::fromHex("AE"), subEntry));

    QByteArray cuePoints;
    for (const int64_t cut : cuts) {
        const QByteArray pos =
            ebmlEl32(QByteArray::fromHex("B7"), ebmlEl32(QByteArray::fromHex("F7"), u64Be(1)) +
                                                    ebmlEl32(QByteArray::fromHex("F1"), u64Be(0)));
        cuePoints += ebmlEl32(
            QByteArray::fromHex("BB"),
            ebmlEl32(QByteArray::fromHex("B3"), u64Be(static_cast<uint64_t>(frameMs(cut)))) + pos);
    }
    const QByteArray cues = ebmlEl32(QByteArray::fromHex("1C53BB6B"), cuePoints);

    QByteArray clusters;
    int readOrder = 0;
    const auto addLine = [&](int64_t startMs, int64_t endMs, const QString &lineText) {
        const uint64_t dur = static_cast<uint64_t>(std::max<int64_t>(1, endMs - startMs));
        const QByteArray payload =
            QStringLiteral("%1,0,D,,0,0,0,,%2").arg(readOrder++).arg(lineText).toUtf8();
        const QByteArray block =
            ebmlEl32(QByteArray::fromHex("A1"), QByteArray::fromHex("82000000") + payload);
        const QByteArray group = ebmlEl32(QByteArray::fromHex("A0"),
                                          block + ebmlEl32(QByteArray::fromHex("9B"), u64Be(dur)));
        clusters += ebmlEl32(
            QByteArray::fromHex("1F43B675"),
            ebmlEl32(QByteArray::fromHex("E7"), u64Be(static_cast<uint64_t>(startMs))) + group);
    };
    for (size_t i = 0; i + 1 < cuts.size(); ++i) {
        const int64_t cut = cuts[i];
        const int64_t next = cuts[i + 1];
        const int64_t late = frameMs(cut) >= 180000 ? 1 : 0;
        const int64_t mid = cut + (next - cut) / 2;
        addLine(frameMs(cut + late), frameMs(mid + late), QStringLiteral("Line %1a").arg(i));
        addLine(frameMs(mid + 3 + late), frameMs(next + late), QStringLiteral("Line %1b").arg(i));
    }

    const QByteArray ebml = ebmlEl32(QByteArray::fromHex("1A45DFA3"), {});
    const QByteArray seg =
        ebmlEl32(QByteArray::fromHex("18538067"), info + tracks + cues + clusters);
    return writeFileBytes(path, ebml + seg);
}

bool buildMinimalSrtMkv(const QString &path) {
    const QByteArray ebml = ebmlEl(QByteArray::fromHex("1A45DFA3"), {});
    const QByteArray info = ebmlEl(QByteArray::fromHex("1549A966"),
                                   ebmlEl(QByteArray::fromHex("2AD7B1"), u32Be(1000000)));

    QByteArray audioEntry;
    audioEntry += ebmlEl(QByteArray::fromHex("D7"), QByteArray(1, '\x01'));
    audioEntry += ebmlEl(QByteArray::fromHex("73C5"), u64Be(100));
    audioEntry += ebmlEl(QByteArray::fromHex("83"), QByteArray(1, '\x02'));
    audioEntry += ebmlEl(QByteArray::fromHex("86"), QByteArrayLiteral("A_FLAC"));
    audioEntry += ebmlEl(QByteArray::fromHex("22B59C"), QByteArrayLiteral("eng"));
    audioEntry += ebmlEl(QByteArray::fromHex("88"), QByteArray(1, '\x01'));

    QByteArray subEntry;
    subEntry += ebmlEl(QByteArray::fromHex("D7"), QByteArray(1, '\x02'));
    subEntry += ebmlEl(QByteArray::fromHex("73C5"), u64Be(200));
    subEntry += ebmlEl(QByteArray::fromHex("83"), QByteArray(1, '\x11'));
    subEntry += ebmlEl(QByteArray::fromHex("86"), QByteArrayLiteral("S_TEXT/UTF8"));
    subEntry += ebmlEl(QByteArray::fromHex("22B59C"), QByteArrayLiteral("eng"));
    subEntry += ebmlEl(QByteArray::fromHex("88"), QByteArray(1, '\x01'));

    const QByteArray tracksBody =
        ebmlEl(QByteArray::fromHex("AE"), audioEntry) + ebmlEl(QByteArray::fromHex("AE"), subEntry);
    const QByteArray tracks = ebmlEl(QByteArray::fromHex("1654AE6B"), tracksBody);

    QByteArray blockBody = QByteArray::fromHex("82000000") + QByteArrayLiteral("Hello world");
    const QByteArray groupBody = ebmlEl(QByteArray::fromHex("A1"), blockBody) +
                                 ebmlEl(QByteArray::fromHex("9B"), u64Be(1000));
    const QByteArray clusterBody = ebmlEl(QByteArray::fromHex("E7"), u64Be(1000)) +
                                   ebmlEl(QByteArray::fromHex("A0"), groupBody);
    const QByteArray cluster = ebmlEl(QByteArray::fromHex("1F43B675"), clusterBody);
    const QByteArray seg = ebmlEl(QByteArray::fromHex("18538067"), info + tracks + cluster);
    return writeFileBytes(path, ebml + seg);
}

} // namespace

class ToolsBridgeTest : public QObject {
    Q_OBJECT

private slots:
    void timingTargetManagementAndDeduplication() {
        TimingReportBridge bridge;
        QSignalSpy targetsSpy(&bridge, &TimingReportBridge::targetsChanged);
        QSignalSpy langsSpy(&bridge, &TimingReportBridge::langsTextChanged);

        // Starting with empty targets sets a status prompt without launching a run.
        bridge.start();
        QVERIFY(!bridge.running());
        QVERIFY(!bridge.statusText().isEmpty());

        // An empty directory completes cleanly with 0 files and no errors.
        {
            QTemporaryDir emptyDir;
            QVERIFY(emptyDir.isValid());
            TimingReportBridge emptyBridge;
            emptyBridge.setTargets({emptyDir.path()});
            emptyBridge.start();
            QVERIFY(QTest::qWaitFor([&] { return !emptyBridge.running(); }, 10000));
            QCOMPARE(emptyBridge.fileCount(), 0);
            QCOMPARE(emptyBridge.totalCount(), 0);
            QCOMPARE(emptyBridge.statusText(), "No MKV files found.");
        }

        // Checking only a nonexistent path surfaces the discovery error in statusText.
        {
            TimingReportBridge missingBridge;
            missingBridge.setTargets({fixturePath("does-not-exist.mkv")});
            missingBridge.start();
            QVERIFY(QTest::qWaitFor([&] { return !missingBridge.running(); }, 10000));
            QCOMPARE(missingBridge.fileCount(), 0);
            QCOMPARE(missingBridge.errorCount(), 1);
            QCOMPARE(missingBridge.errors().size(), 1);
            QCOMPARE(missingBridge.summaryText(), "0 files · 1 error");
            QVERIFY2(missingBridge.statusText().contains("does-not-exist.mkv"),
                     qPrintable(missingBridge.statusText()));
            QCOMPARE(missingBridge.statusText(), missingBridge.errors().constFirst());
        }

        const QString t1 = fixturePath("timing.mkv");
        const QString t2 = fixturePath("audio.mkv");

        bridge.addPaths({t1, "", t1, t2});
        QCOMPARE(targetsSpy.count(), 1);
        QCOMPARE(bridge.targets(), (QStringList{t1, t2}));

        bridge.removeTarget(0);
        QCOMPARE(bridge.targets(), (QStringList{t2}));
        bridge.removeTarget(99);
        QCOMPARE(bridge.targets(), (QStringList{t2}));

        bridge.setTargets({t1, t2, t1});
        QCOMPARE(bridge.targets(), (QStringList{t1, t2}));
        bridge.setTargets({t1, t2});
        QCOMPARE(targetsSpy.count(), 3);

        bridge.setLangsText("eng, jpn");
        QCOMPARE(langsSpy.count(), 1);
        bridge.setLangsText("eng, jpn");
        QCOMPARE(langsSpy.count(), 1);
        QCOMPARE(bridge.langsText(), "eng, jpn");

        bridge.clearTargets();
        bridge.clearTargets();
        QCOMPARE(bridge.targets(), QStringList{});
    }

    // Runs TimingReportBridge against timing.mkv, audio.mkv (0 text subtitle tracks), and a
    // nonexistent path; checks counts, selectedDetail, selection reconciliation on issuesOnly,
    // copy/save, and errors.
    void timingBridgeRunsChecksCountsSelectionCopyAndSave() {
        TimingReportBridge bridge;
        QSignalSpy runningSpy(&bridge, &TimingReportBridge::runningChanged);

        const QString timingMkv = fixturePath("timing.mkv");
        const QString audioMkv = fixturePath("audio.mkv");
        const QString missingMkv = fixturePath("does-not-exist.mkv");
        bridge.setTargets({timingMkv, audioMkv, missingMkv});

        bridge.start();
        QVERIFY(bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(runningSpy.count(), 2);

        QCOMPARE(bridge.totalCount(), 2);
        QCOMPARE(bridge.doneCount(), 2);
        QCOMPARE(bridge.fileCount(), 2);
        QCOMPARE(bridge.shiftedCount(), 2);
        QCOMPARE(bridge.partialCount(), 0);
        QCOMPARE(bridge.conflictCount(), 0);
        QCOMPARE(bridge.unclearCount(), 0);
        QCOMPARE(bridge.inSyncCount(), 1);
        QCOMPARE(bridge.errorCount(), 1);
        QCOMPARE(bridge.syncCommandCount(), 2);
        QCOMPARE(bridge.warnings(), QStringList{});
        QCOMPARE(bridge.errors().size(), 1);
        QVERIFY(bridge.errors()[0].contains("does-not-exist.mkv"));
        QVERIFY(!bridge.summaryText().isEmpty());
        QVERIFY(!bridge.statusText().isEmpty());

        // timing.mkv has 4 tracks, audio.mkv has 1 empty-file row -> 5 selectable rows, 2 issues.
        QCOMPARE(bridge.totalSelectableCount(), 5);
        QCOMPARE(bridge.issueSelectableCount(), 2);

        // Header/out-of-range selectRow calls do not leave selection on a header; selectRow(-1)
        // clears selection cleanly.
        ToolReportFilterModel *rows = bridge.rows();
        QVERIFY(rows != nullptr);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(0);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(999);
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        bridge.selectRow(-1);
        QCOMPARE(bridge.selectedRow(), -1);
        QVERIFY(bridge.selectedDetail().isEmpty());
        bridge.selectRow(rows->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("isEmptyFile").toBool(), true);

        // Step across audio.mkv -> timing.mkv track 1 -> track 2 -> track 4.
        bridge.stepSelection(1);
        const int timingTrack1Row = bridge.selectedRow();
        const QVariantMap track1 = bridge.selectedDetail();
        QCOMPARE(track1.value("trackId").toInt(), 1);
        QCOMPARE(track1.value("verdictKind").toString(), "inSync");
        QCOMPARE(track1.value("sid").toInt(), 1);
        QVERIFY(track1.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(track1.value("sampleExactFrame").toBool(), false);

        bridge.stepSelection(1);
        const QVariantMap track2 = bridge.selectedDetail();
        QCOMPARE(track2.value("trackId").toInt(), 2);
        QCOMPARE(track2.value("sid").toInt(), 2);
        QVERIFY(track2.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(track2.value("sampleExactFrame").toBool(), true);
        QCOMPARE(track2.value("offsetHeaders").toStringList(),
                 (QStringList{"-3", "-2", "-1", "0", "+1", "+2", "+3"}));
        const QVariantList styleRows = track2.value("styleRows").toList();
        QVERIFY(!styleRows.isEmpty());
        const QVariantMap style0 = styleRows[0].toMap();
        QCOMPARE(style0.value("style").toString(), "Default");
        QCOMPARE(style0.value("used").toBool(), true);
        QCOMPARE(style0.value("counts").toList().size(), 7);

        bridge.stepSelection(2);
        const QVariantMap track4 = bridge.selectedDetail();
        QCOMPARE(track4.value("trackId").toInt(), 4);
        QCOMPARE(track4.value("sid").toInt(), 4);
        QVERIFY(track4.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(track4.value("sampleExactFrame").toBool(), false);
        QCOMPARE(track4.value("ownVerdictLabel").toString(), "too few lines");
        QVERIFY(track4.value("sharedNote").toString().contains("timed as track 2"));
        QCOMPARE(track4.value("syncCommand").toString(), "mkvmerge --sync 4:-500");
        QCOMPARE(track4.value("offsetHeaders").toStringList(),
                 (QStringList{"-3", "-2", "-1", "0", "+1", "+2", "+3"}));

        // Selecting clean track 1 then enabling issuesOnly moves selection to the first remaining
        // issue row (track 2) rather than leaving it on a header or stale index.
        bridge.selectRow(timingTrack1Row);
        QCOMPARE(bridge.selectedDetail().value("trackId").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "inSync");

        QSignalSpy issuesSpy(&bridge, &TimingReportBridge::issuesOnlyChanged);
        bridge.setIssuesOnly(true);
        QCOMPARE(issuesSpy.count(), 1);
        QVERIFY(bridge.issuesOnly());
        QCOMPARE(bridge.selectedRow(), rows->firstSelectableRow());
        QVERIFY(!rows->data(rows->index(bridge.selectedRow(), 0), ToolReportModel::IsHeaderRole)
                     .toBool());
        QCOMPARE(bridge.selectedDetail().value("trackId").toInt(), 2);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "shifted");

        // Clipboard helpers.
        bridge.copyText("custom snippet");
        QCOMPARE(QGuiApplication::clipboard()->text(), "custom snippet");

        bridge.copyAllSyncCommands();
        QCOMPARE(QGuiApplication::clipboard()->text(),
                 "# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500");

        bridge.copyFullReport();
        const QString fullReport = QGuiApplication::clipboard()->text();
        QVERIFY(fullReport.contains("timing.mkv"));
        QVERIFY(fullReport.contains("audio.mkv"));
        QVERIFY(fullReport.contains("no text subtitle tracks to check"));
        QVERIFY(fullReport.contains("mkvmerge --sync 4:-500"));
        QVERIFY(!fullReport.contains("keyframes"));
        QVERIFY(!fullReport.contains("style"));

        // Save verbose report atomically via QSaveFile.
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString reportPath = dir.filePath("timing-report.txt");
        bridge.saveReport(QUrl::fromLocalFile(reportPath));
        const QString saved = QString::fromUtf8(readAllBytes(reportPath));
        QVERIFY(saved.contains("timing.mkv"));
        QVERIFY(saved.contains("keyframes"));
        QVERIFY(saved.contains("style"));
        QVERIFY(saved.contains("Default"));
        QVERIFY(saved.contains("used"));
        QVERIFY(saved.contains("no text subtitle tracks to check"));
        QVERIFY(bridge.statusText().contains(QDir::toNativeSeparators(reportPath)));

        // Reporting error on unwritable path or non-local URL without crashing.
        const QString badPath = dir.filePath("missing-subdir/report.txt");
        QVERIFY(!bridge.saveReport(QUrl::fromLocalFile(badPath)));
        QVERIFY(!QFileInfo::exists(badPath));
        QVERIFY(bridge.statusText().contains("Failed to save report"));
        QVERIFY(!bridge.saveReport(QUrl(QStringLiteral("http://example.com/report.txt"))));
        QVERIFY(bridge.statusText().contains("Failed to save report"));

        // Partial timing tracks carry per-stretch startMs, sampleMs, and sampleExactFrame.
        const QString partialMkv = dir.filePath("timing-partial.mkv");
        QVERIFY(buildPartialTimingMkv(partialMkv));
        TimingReportBridge partialBridge;
        partialBridge.setTargets({partialMkv});
        partialBridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !partialBridge.running(); }, 10000));
        const QVariantMap partialDetail = partialBridge.selectedDetail();
        QCOMPARE(partialDetail.value("verdictKind").toString(), QStringLiteral("partial"));
        QCOMPARE(partialDetail.value("sid").toInt(), 1);
        QVERIFY(partialDetail.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(partialDetail.value("sampleExactFrame").toBool(), true);
        const QVariantList partialStretches = partialDetail.value("stretches").toList();
        QCOMPARE(partialStretches.size(), 2);
        const QVariantMap s0 = partialStretches[0].toMap();
        QCOMPARE(s0.value("startMs").toLongLong(), -1);
        QVERIFY(s0.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(s0.value("sampleExactFrame").toBool(), false);
        const QVariantMap s1 = partialStretches[1].toMap();
        QVERIFY(s1.value("startMs").toLongLong() >= 0);
        QVERIFY(s1.value("sampleMs").toLongLong() >= 0);
        QCOMPARE(s1.value("sampleExactFrame").toBool(), true);
        QCOMPARE(partialDetail.value("sampleMs").toLongLong(), s1.value("sampleMs").toLongLong());
    }

    // File-level errors stay visible under issuesOnly, while running with issuesOnly on a file
    // that has zero issues clears selection to -1.
    void timingBridgeFileErrorVisibilityAndEmptyFilterSelectionClear() {
        // Corrupt MKV (file open error) + track-level read error (patched track 1 block).
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString emptyPath = dir.filePath("audio.mkv");
        QVERIFY(QFile::copy(fixturePath("audio.mkv"), emptyPath));
        const QString corruptPath = dir.filePath("corrupt.mkv");
        {
            QFile corrupt(corruptPath);
            QVERIFY(corrupt.open(QIODevice::WriteOnly));
            corrupt.write("not a Matroska file");
        }
        const QString badTrackPath = dir.filePath("badtrack.mkv");
        {
            QByteArray bytes = readAllBytes(fixturePath("timing.mkv"));
            const QByteArray header = QByteArray::fromHex("A0B0A1AA82");
            const qsizetype idx = bytes.indexOf(header);
            QVERIFY(idx >= 0);
            bytes[idx + 4] = '\0';
            QFile badTrack(badTrackPath);
            QVERIFY(badTrack.open(QIODevice::WriteOnly));
            QCOMPARE(badTrack.write(bytes), bytes.size());
        }

        TimingReportBridge bridge;
        bridge.setTargets({emptyPath, badTrackPath, corruptPath});
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.fileCount(), 3);
        QCOMPARE(bridge.errorCount(), 2);
        QCOMPARE(bridge.totalSelectableCount(), 6);
        QCOMPARE(bridge.issueSelectableCount(), 4);

        // Select the audio.mkv empty-file row, then enable issuesOnly: audio.mkv hides and
        // selection moves onto badtrack.mkv's track 1 readError row.
        bridge.selectRow(bridge.rows()->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("isEmptyFile").toBool(), true);

        bridge.setIssuesOnly(true);
        QVERIFY(bridge.rows()->rowCount() > 0);
        QCOMPARE(bridge.selectedRow(), bridge.rows()->firstSelectableRow());
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(), "readError");
        QVERIFY(bridge.selectedDetail().value("verdictLabel").toString().contains("cannot read:"));
        QCOMPARE(bridge.selectedDetail().value("sid").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("sampleMs").toLongLong(), -1);
        QCOMPARE(bridge.selectedDetail().value("sampleExactFrame").toBool(), false);

        // Step to corrupt.mkv's file-level error row and confirm it stays visible under issuesOnly.
        bridge.stepSelection(3);
        QCOMPARE(bridge.selectedDetail().value("isError").toBool(), true);
        QVERIFY(bridge.selectedDetail().value("errorText").toString().contains("parse error"));

        // Run against audio.mkv alone while issuesOnly is true -> selectedRow resets to -1.
        bridge.setTargets({fixturePath("audio.mkv")});
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.rows()->rowCount(), 0);
        QCOMPARE(bridge.selectedRow(), -1);
        QVERIFY(bridge.selectedDetail().isEmpty());
    }

    void timingBridgeLanguageFilterAndCancel() {
        TimingReportBridge langBridge;
        langBridge.setTargets({fixturePath("multi.mkv")});
        langBridge.setLangsText("jpn");
        langBridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !langBridge.running(); }, 10000));
        QCOMPARE(langBridge.totalSelectableCount(), 1);
        QCOMPARE(langBridge.selectedDetail().value("trackId").toInt(), 3);
        QCOMPARE(langBridge.selectedDetail().value("verdictKind").toString(), "unsupported");

        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 100; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        TimingReportBridge cancelBridge;
        cancelBridge.setTargets(many);
        cancelBridge.start();
        QVERIFY(cancelBridge.running());
        QVERIFY(QTest::qWaitFor([&] { return cancelBridge.totalCount() == 100; }, 10000));
        cancelBridge.cancel();
        QVERIFY(cancelBridge.cancelling() || !cancelBridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !cancelBridge.running(); }, 10000));
        QVERIFY(!cancelBridge.cancelling());
        QVERIFY(cancelBridge.doneCount() < 100);
        QVERIFY(cancelBridge.statusText().startsWith("Cancelled after"));
    }

    // closeRun() and ~TimingReportBridge() unblock and return promptly during an active ToolRun
    // without waiting for remaining files to finish.
    void timingBridgeCloseRunUnblocksActiveRunPromptly() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 200; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        auto bridge = std::make_unique<TimingReportBridge>();
        bridge->setTargets(many);
        bridge->start();
        QVERIFY(QTest::qWaitFor([&] { return bridge->doneCount() >= 1; }, 10000));
        QVERIFY(bridge->running());

        QElapsedTimer timer;
        timer.start();
        bridge->closeRun();
        QVERIFY(!bridge->running());
        QVERIFY(!bridge->cancelling());
        bridge.reset();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY2(elapsedMs < 500, qPrintable(QStringLiteral("closeRun took %1 ms").arg(elapsedMs)));
    }

    // A close() that throws and times out detaching the reader must clear Relay::to before
    // ~TimingReportBridge() destroys the bridge, so late reader posts never UAF.
    void timingBridgeDetachedReaderAfterThrowingCloseDoesNotTouchDestroyedBridge() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QStringList many;
        const QString timingSrc = fixturePath("timing.mkv");
        for (int i = 0; i < 300; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            many << link;
        }

        auto bridge = std::make_unique<ThrowingToolCloseBridge>();
        bridge->setTargets(many);
        bridge->start();
        QVERIFY(QTest::qWaitFor([&] { return bridge->doneCount() >= 1; }, 10000));
        QVERIFY(bridge->running());

        QElapsedTimer timer;
        timer.start();
        bridge->closeRun();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY(bridge->closeCalled);
        QVERIFY2(elapsedMs < 1500,
                 qPrintable(QStringLiteral("closeRun took %1 ms").arg(elapsedMs)));
        QVERIFY(!bridge->running());
        QVERIFY(!bridge->cancelling());

        // Destroy the bridge while the detached reader thread is still iterating the remaining
        // files and attempting to post events, then give the reader time to drain and exit.
        bridge.reset();
        QTest::qWait(1500);
    }

    void extractBridgeInspectsSelectsTracksAndExtracts() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString multiMkv = fixturePath("multi.mkv");

        ExtractBridge bridge;
        bridge.reset(multiMkv);
        QVERIFY(bridge.inspecting());
        QVERIFY(!bridge.canExtract());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));

        QCOMPARE(bridge.sourcePath(), multiMkv);
        QCOMPARE(bridge.truncatedWarning(), "");
        QCOMPARE(bridge.tracks().size(), 3);
        QCOMPARE(bridge.selectedTrackIndex(), 0);
        QCOMPARE(bridge.outputCustomized(), false);
        QCOMPARE(bridge.outputPath(),
                 QDir::cleanPath(QFileInfo(multiMkv).absolutePath() + "/multi.track1.ass"));

        bridge.selectTrack(1);
        QCOMPARE(bridge.selectedTrackIndex(), 1);
        QCOMPARE(bridge.outputPath(),
                 QDir::cleanPath(QFileInfo(multiMkv).absolutePath() + "/multi.track2.ass"));

        const QString customOut = dir.filePath("extracted.ass");
        bridge.setOutputFile(customOut);
        QCOMPARE(bridge.outputCustomized(), true);
        QCOMPARE(bridge.outputPath(), customOut);
        QCOMPARE(bridge.outputExists(), false);
        QCOMPARE(bridge.canExtract(), true);

        // Changing track after setOutputFile preserves the custom output path.
        bridge.selectTrack(0);
        QCOMPARE(bridge.selectedTrackIndex(), 0);
        QCOMPARE(bridge.outputPath(), customOut);

        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QVERIFY(bridge.statusMessage().contains("Extracted"));
        QVERIFY(QFileInfo::exists(customOut));
        QCOMPARE(readAllBytes(customOut), readAllBytes(fixturePath("expected/multi.track1.ass")));

        // Re-extracting to existing file is blocked until overwrite = true.
        QCOMPARE(bridge.outputExists(), true);
        QCOMPARE(bridge.overwrite(), false);
        QCOMPARE(bridge.canExtract(), false);
        bridge.extract();
        QVERIFY(bridge.statusIsError());

        bridge.setOverwrite(true);
        QCOMPARE(bridge.canExtract(), true);
        bridge.selectTrack(1);
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QCOMPARE(readAllBytes(customOut), readAllBytes(fixturePath("expected/multi.track2.ass")));

        // Removing the file and calling refreshOutputExists clears outputExists.
        QVERIFY(QFile::remove(customOut));
        bridge.refreshOutputExists();
        QCOMPARE(bridge.outputExists(), false);
        bridge.refreshOutputExists();

        // Extracting to an unwritable directory surfaces ExtractOutcome::kErr cleanly.
        bridge.setOutputFile(dir.filePath("missing-subdir/out.ass"));
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(bridge.statusIsError());
        QVERIFY(!bridge.statusMessage().isEmpty());

        // Resetting with empty path clears all state and disables extract.
        bridge.setOverwrite(true);
        bridge.setOverwrite(true);
        bridge.selectTrack(-1);
        bridge.selectTrack(99);
        bridge.reset("");
        QCOMPARE(bridge.sourcePath(), "");
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QCOMPARE(bridge.outputPath(), "");
        QCOMPARE(bridge.outputCustomized(), false);
        QCOMPARE(bridge.overwrite(), false);
        QVERIFY(!bridge.canExtract());
        bridge.extract();
        QVERIFY(bridge.statusIsError());
    }

    // A tick of Overwrite is for the output it was ticked for: another output, a track's default
    // or a typed one, starts unticked. And the source MKV is never the output, by any spelling.
    void extractBridgeDisarmsOverwriteOnANewOutputAndRefusesTheSource() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString source = dir.filePath("source.mkv");
        QVERIFY(QFile::copy(fixturePath("multi.mkv"), source));
        const QByteArray sourceBytes = readAllBytes(source);
        QVERIFY(!sourceBytes.isEmpty());
        const QString first = dir.filePath("source.track1.ass");
        const QString second = dir.filePath("source.track2.ass");
        const QString other = dir.filePath("other.ass");
        for (const QString &path : {first, second, other}) {
            QVERIFY(writeFileBytes(path, "kept\n"));
        }

        ExtractBridge bridge;
        bridge.reset(source);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QCOMPARE(bridge.tracks().size(), 3);
        QCOMPARE(bridge.outputPath(), first);
        QCOMPARE(bridge.outputExists(), true);

        // Ticked for the first track's default; the second track's default exists too.
        QSignalSpy overwriteSpy(&bridge, &ExtractBridge::overwriteChanged);
        bridge.setOverwrite(true);
        QCOMPARE(bridge.canExtract(), true);
        bridge.selectTrack(1);
        QCOMPARE(bridge.outputPath(), second);
        QCOMPARE(bridge.overwrite(), false);
        QCOMPARE(overwriteSpy.count(), 2);
        QCOMPARE(bridge.canExtract(), false);

        // Ticked for a typed output. The same path again keeps the tick, as the field sends its
        // text at every keystroke, a trailing space among them; another path does not.
        bridge.setOutputFile(other);
        bridge.setOverwrite(true);
        bridge.setOutputFile(other + QLatin1Char(' '));
        QCOMPARE(bridge.outputPath(), other);
        QCOMPARE(bridge.overwrite(), true);
        bridge.setOutputFile(first);
        QCOMPARE(bridge.overwrite(), false);
        QCOMPARE(bridge.canExtract(), false);
        bridge.extract();
        QVERIFY(!bridge.extracting());
        QVERIFY(bridge.statusIsError());
        for (const QString &path : {first, second, other}) {
            QCOMPARE(readAllBytes(path), QByteArray("kept\n"));
        }

        // The source as the output, with Overwrite ticked, is refused before anything starts; so
        // is a link to it.
        const QString link = dir.filePath("link.ass");
        QVERIFY(QFile::link(source, link));
        for (const QString &output : {source, link}) {
            bridge.setOutputFile(output);
            bridge.setOverwrite(true);
            bridge.extract();
            QVERIFY(!bridge.extracting());
            QVERIFY(bridge.statusIsError());
            QVERIFY2(bridge.statusMessage().contains("source MKV"),
                     qPrintable(bridge.statusMessage()));
        }
        QCOMPARE(readAllBytes(source), sourceBytes);
    }

    // 0-track MKVs (audio.mkv) and missing MKVs clear tracks and disable extract; truncated MKVs
    // set truncatedWarning; rapid or stalled pathA -> pathB switches ignore late pathA results.
    void extractBridgeHandlesEmptyMissingTruncatedAndStaleInspectRace() {
        ExtractBridge bridge;

        // audio.mkv has 0 text subtitle tracks.
        bridge.reset(fixturePath("audio.mkv"));
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QVERIFY(!bridge.canExtract());
        QVERIFY(!bridge.statusMessage().isEmpty());
        QVERIFY(!bridge.statusIsError());

        // Missing MKV reports error and disables extract.
        bridge.setSourceFile(fixturePath("missing.mkv"));
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.tracks().isEmpty());
        QCOMPARE(bridge.selectedTrackIndex(), -1);
        QVERIFY(!bridge.canExtract());
        QVERIFY(bridge.statusIsError());
        QVERIFY(!bridge.statusMessage().isEmpty());

        // Truncated MKV surfaces truncatedWarning while still listing tracks.
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString truncPath = dir.filePath("trunc.mkv");
        QVERIFY(QFile::copy(fixturePath("ass-plain.mkv"), truncPath));
        {
            QFile f(truncPath);
            QVERIFY(f.open(QIODevice::ReadWrite));
            QVERIFY(f.resize(f.size() - 1));
        }
        bridge.setSourceFile(truncPath);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QVERIFY(bridge.truncatedWarning().contains("truncated"));
        QCOMPARE(bridge.tracks().size(), 1);
        const QString truncOut = dir.filePath("trunc-out.ass");
        bridge.setOutputFile(truncOut);
        bridge.extract();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.extracting(); }, 10000));
        QVERIFY(!bridge.statusIsError());
        QVERIFY(bridge.truncatedWarning().contains("truncated"));

        // Blank path clears source/tracks via reset("").
        bridge.setSourceFile("   ");
        QCOMPARE(bridge.sourcePath(), "");
        QVERIFY(bridge.tracks().isEmpty());

        // Rapid-fire setSourceFile(pathA) then setSourceFile(pathB).
        const QString pathA = fixturePath("ass-plain.mkv");
        const QString pathB = fixturePath("multi.mkv");
        bridge.setSourceFile(pathA);
        bridge.setSourceFile(pathB);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);

        // Deterministic late-arrival race: stall pathA on a FIFO, switch to pathB, wait for pathB
        // to complete, then unblock pathA and confirm pathB state is untouched.
        const QString fifoPath = dir.filePath("slow.mkv");
        QCOMPARE(::mkfifo(QFile::encodeName(fifoPath).constData(), 0600), 0);
        bridge.setSourceFile(fifoPath);
        QTest::qWait(25);
        bridge.setSourceFile(pathB);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.inspecting(); }, 10000));
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);
        QVERIFY(!bridge.statusIsError());

        unblockFifo(fifoPath);
        QTest::qWait(50);
        QCOMPARE(bridge.sourcePath(), pathB);
        QCOMPARE(bridge.tracks().size(), 3);
        QVERIFY(!bridge.statusIsError());
        QCOMPARE(bridge.selectedTrackIndex(), 0);
    }

    void extractBridgeDestructorBoundsStalledWorker() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString fifoPath = dir.filePath("stalled-extract.mkv");
        QCOMPARE(::mkfifo(QFile::encodeName(fifoPath).constData(), 0600), 0);

        auto bridge = std::make_unique<ExtractBridge>();
        bridge->setSourceFile(fifoPath);
        QTest::qWait(25);

        QElapsedTimer timer;
        timer.start();
        bridge.reset();
        const qint64 elapsedMs = timer.elapsed();
        QVERIFY2(elapsedMs < 1500,
                 qPrintable(QStringLiteral("~ExtractBridge took %1 ms").arg(elapsedMs)));

        unblockFifo(fifoPath);
    }

    void audioReportBridgeRunsFiltersExportsAndCancels() {
        if (QStandardPaths::findExecutable(QStringLiteral("ffmpeg")).isEmpty()) {
            if (!qEnvironmentVariable("SUBCHECK_NEED_FFMPEG").isEmpty()) {
                QFAIL("ffmpeg not found, and SUBCHECK_NEED_FFMPEG is set");
            }
            QSKIP("ffmpeg is not on PATH");
        }
        if (QStandardPaths::findExecutable(QStringLiteral("mkvmerge")).isEmpty()) {
            if (!qEnvironmentVariable("SUBCHECK_NEED_MKVMERGE").isEmpty()) {
                QFAIL("mkvmerge not found, and SUBCHECK_NEED_MKVMERGE is set");
            }
            QSKIP("mkvmerge is not on PATH");
        }

        QTemporaryDir dir;
        QVERIFY(dir.isValid());

        constexpr uint32_t kRate = 48000;
        constexpr double kDurationSec = 1.5;
        const std::vector<float> mainSig = burstSamples(1, kDurationSec, kRate, 0.0);
        const std::vector<float> extraNoise = burstSamples(2, kDurationSec, kRate, 0.0);
        const std::vector<float> shiftedSig = burstSamples(1, kDurationSec, kRate, 0.050);
        std::vector<float> refSamples(mainSig.size());
        std::vector<float> offSamples(shiftedSig.size());
        const std::vector<float> silentSamples(mainSig.size(), 0.0F);
        for (size_t i = 0; i < refSamples.size(); ++i) {
            refSamples[i] = 0.65F * mainSig[i] + 0.65F * extraNoise[i];
            offSamples[i] = 0.85F * shiftedSig[i];
        }

        const QString refWav = dir.filePath("ref.wav");
        const QString offWav = dir.filePath("off.wav");
        const QString silentWav = dir.filePath("silent.wav");
        const QString refFlac = dir.filePath("ref.flac");
        const QString offFlac = dir.filePath("off.flac");
        const QString silentFlac = dir.filePath("silent.flac");
        QVERIFY(writeMonoPcmWav(refWav, refSamples, kRate));
        QVERIFY(writeMonoPcmWav(offWav, offSamples, kRate));
        QVERIFY(writeMonoPcmWav(silentWav, silentSamples, kRate));
        QVERIFY(runExternal("ffmpeg", {"-nostdin", "-loglevel", "error", "-y", "-i", refWav, "-c:a",
                                       "flac", refFlac}));
        QVERIFY(runExternal("ffmpeg", {"-nostdin", "-loglevel", "error", "-y", "-i", offWav, "-c:a",
                                       "flac", offFlac}));
        QVERIFY(runExternal("ffmpeg", {"-nostdin", "-loglevel", "error", "-y", "-i", silentWav,
                                       "-c:a", "flac", silentFlac}));

        const QString multiMkv = dir.filePath("multi-audio.mkv");
        QVERIFY(runExternal("mkvmerge", {"--quiet",        "--deterministic",
                                         "2026",           "--timestamp-scale",
                                         "1000000",        "-o",
                                         multiMkv,         "--language",
                                         "0:eng",          "--track-name",
                                         "0:Main",         refFlac,
                                         "--language",     "0:eng",
                                         "--track-name",   "0:Delayed",
                                         offFlac,          "--language",
                                         "0:eng",          "--track-name",
                                         "0:Delayed Copy", offFlac}));

        const QString alignedMkv = dir.filePath("aligned-audio.mkv");
        QVERIFY(runExternal("mkvmerge", {"--quiet", "--deterministic", "2026", "--timestamp-scale",
                                         "1000000", "-o", alignedMkv, "--language", "0:eng",
                                         "--track-name", "0:Main", refFlac, "--language", "0:eng",
                                         "--track-name", "0:Aligned Copy", refFlac}));

        const QString quietMkv = dir.filePath("quiet-audio.mkv");
        QVERIFY(runExternal("mkvmerge", {"--quiet", "--deterministic", "2026", "--timestamp-scale",
                                         "1000000", "-o", quietMkv, "--language", "0:eng",
                                         "--track-name", "0:Main", refFlac, "--language", "0:eng",
                                         "--track-name", "0:Silence", silentFlac}));

        const QString singleMkv = dir.filePath("single-audio.mkv");
        QVERIFY(runExternal("mkvmerge", {"--quiet", "--deterministic", "2026", "--timestamp-scale",
                                         "1000000", "-o", singleMkv, "--language", "0:eng",
                                         "--track-name", "0:Solo", refFlac}));

        const QString corruptMkv = dir.filePath("corrupt-audio.mkv");
        QVERIFY(writeFileBytes(corruptMkv, "not a Matroska file"));

        const QString emptyMkv = fixturePath("empty.mkv");
        const QString audioFixture = fixturePath("audio.mkv");
        const QString missingMkv = dir.filePath("missing-audio.mkv");

        AudioReportBridge bridge;
        QSignalSpy runningSpy(&bridge, &AudioReportBridge::runningChanged);
        bridge.setTargets({multiMkv, alignedMkv, quietMkv, singleMkv, emptyMkv, audioFixture,
                           corruptMkv, missingMkv});
        bridge.start();
        QVERIFY(bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 15000));
        QCOMPARE(runningSpy.count(), 2);

        QCOMPARE(bridge.fileCount(), 7);
        QCOMPARE(bridge.doneCount(), 7);
        QCOMPARE(bridge.totalCount(), 7);
        QCOMPARE(bridge.errorCount(), 2);
        QCOMPARE(bridge.referenceCount(), 3);
        QCOMPARE(bridge.inSyncCount(), 1);
        QCOMPARE(bridge.offCount(), 2);
        QCOMPARE(bridge.followsOffCount(), 1);
        QCOMPARE(bridge.driftsCount(), 1);
        QCOMPARE(bridge.aloneCount(), 1);
        QCOMPARE(bridge.tooQuietCount(), 2);
        QCOMPARE(bridge.syncCommandCount(), 3);
        QVERIFY(bridge.summaryText().contains("7 files"));
        QVERIFY(bridge.summaryText().contains("2 off"));
        QVERIFY(bridge.summaryText().contains("1 follows"));
        QVERIFY(bridge.summaryText().contains("1 drifts"));
        QVERIFY(bridge.summaryText().contains("2 too quiet"));
        QVERIFY(bridge.summaryText().contains("1 in sync"));
        QVERIFY(bridge.summaryText().contains("2 errors"));

        ToolReportFilterModel *rows = bridge.rows();
        QVERIFY(rows != nullptr);

        const auto findRowByLabelAndTrack = [&](const QString &label, int trackId,
                                                bool emptyRow = false) -> int {
            for (int r = 0; r < rows->rowCount(); ++r) {
                const QModelIndex idx = rows->index(r, 0);
                if (idx.data(ToolReportModel::IsHeaderRole).toBool()) {
                    continue;
                }
                if (idx.data(ToolReportModel::LabelRole).toString() != label) {
                    continue;
                }
                if (emptyRow && idx.data(ToolReportModel::IsEmptyFileRole).toBool()) {
                    return r;
                }
                if (!emptyRow && idx.data(ToolReportModel::TrackIdRole).toInt() == trackId) {
                    return r;
                }
            }
            return -1;
        };

        // Check 1-track and 0-track empty badges/details.
        const int singleRow = findRowByLabelAndTrack("single-audio.mkv", -1, true);
        QVERIFY(singleRow >= 0);
        const QModelIndex singleIdx = rows->index(singleRow, 0);
        QCOMPARE(singleIdx.data(ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("1 track"));
        QCOMPARE(singleIdx.data(ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("1 audio track"));
        QCOMPARE(singleIdx.data(ToolReportModel::DetailRole).toString(),
                 QStringLiteral("one audio track, nothing to compare"));

        const int emptyRow = findRowByLabelAndTrack("empty.mkv", -1, true);
        QVERIFY(emptyRow >= 0);
        const QModelIndex emptyIdx = rows->index(emptyRow, 0);
        QCOMPARE(emptyIdx.data(ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("0 tracks"));
        QCOMPARE(emptyIdx.data(ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("no audio tracks"));

        // Opposite pairWindows headings for Track 0 (Ref) vs Track 1 (Off) keep the same raw
        // lagMs, alongside Track 2 FollowsOff + Advice::With.
        const int refRow = findRowByLabelAndTrack("multi-audio.mkv", 0);
        QVERIFY(refRow >= 0);
        bridge.selectRow(refRow);
        const QVariantMap refDetail = bridge.selectedDetail();
        QCOMPARE(refDetail.value("verdictKind").toString(), QStringLiteral("reference"));
        QCOMPARE(refDetail.value("aid").toInt(), 1);
        QCOMPARE(refDetail.value("referenceTrackId").toInt(), -1);
        const QVariantList refPairs = refDetail.value("pairWindows").toList();
        QCOMPARE(refPairs.size(), 2);
        const QVariantMap refPair0 = refPairs[0].toMap();
        QCOMPARE(refPair0.value("trackA").toInt(), 0);
        QCOMPARE(refPair0.value("trackB").toInt(), 1);
        QCOMPARE(refPair0.value("aidA").toInt(), 1);
        QCOMPARE(refPair0.value("aidB").toInt(), 2);
        QCOMPARE(refPair0.value("labelA").toString(), QStringLiteral("Track 0 (Main)"));
        QCOMPARE(refPair0.value("labelB").toString(), QStringLiteral("Track 1 (Delayed)"));
        QCOMPARE(refPair0.value("heading").toString(),
                 QStringLiteral("Track 1 (Delayed) against this track"));
        const QVariantMap refWin0 = refPair0.value("windows").toList()[0].toMap();
        QCOMPARE(refWin0.value("startMs").toLongLong(), 0);
        const QString refLag = refWin0.value("lagMs").toString();
        QCOMPARE(refLag, QStringLiteral("+50.00 ms"));

        const int offRow = findRowByLabelAndTrack("multi-audio.mkv", 1);
        QVERIFY(offRow >= 0);
        bridge.selectRow(offRow);
        const QVariantMap offDetail = bridge.selectedDetail();
        QCOMPARE(offDetail.value("verdictKind").toString(), QStringLiteral("off"));
        QCOMPARE(offDetail.value("aid").toInt(), 2);
        QCOMPARE(offDetail.value("referenceTrackId").toInt(), 0);
        QCOMPARE(offDetail.value("syncCommand").toString(),
                 QStringLiteral("mkvmerge --sync 1:-50"));
        const QVariantList offPairs = offDetail.value("pairWindows").toList();
        QCOMPARE(offPairs.size(), 2);
        const QVariantMap offPair0 = offPairs[0].toMap();
        QCOMPARE(offPair0.value("trackA").toInt(), 0);
        QCOMPARE(offPair0.value("trackB").toInt(), 1);
        QCOMPARE(offPair0.value("aidA").toInt(), 1);
        QCOMPARE(offPair0.value("aidB").toInt(), 2);
        QCOMPARE(offPair0.value("labelA").toString(), QStringLiteral("Track 0 (Main)"));
        QCOMPARE(offPair0.value("labelB").toString(), QStringLiteral("Track 1 (Delayed)"));
        QCOMPARE(offPair0.value("heading").toString(), QStringLiteral("Against Track 0 (Main)"));
        const QVariantMap offWin0 = offPair0.value("windows").toList()[0].toMap();
        QCOMPARE(offWin0.value("startMs").toLongLong(), 0);
        QCOMPARE(offWin0.value("lagMs").toString(), refLag);

        const int followsRow = findRowByLabelAndTrack("multi-audio.mkv", 2);
        QVERIFY(followsRow >= 0);
        bridge.selectRow(followsRow);
        const QVariantMap followsDetail = bridge.selectedDetail();
        QCOMPARE(followsDetail.value("verdictKind").toString(), QStringLiteral("followsOff"));
        QCOMPARE(followsDetail.value("aid").toInt(), 3);
        QCOMPARE(followsDetail.value("isIssue").toBool(), true);
        QCOMPARE(followsDetail.value("referenceTrackId").toInt(), 1);
        QCOMPARE(followsDetail.value("syncCommand").toString(),
                 QStringLiteral("mkvmerge --sync 2:-50"));
        QCOMPARE(followsDetail.value("adviceNote").toString(),
                 QStringLiteral("the same move as track 1's"));

        const int quietRow = findRowByLabelAndTrack("quiet-audio.mkv", 0);
        QVERIFY(quietRow >= 0);
        bridge.selectRow(quietRow);
        const QVariantMap quietDetail = bridge.selectedDetail();
        QCOMPARE(quietDetail.value("verdictKind").toString(), QStringLiteral("tooQuiet"));
        const QVariantMap quietWin0 = quietDetail.value("pairWindows")
                                          .toList()[0]
                                          .toMap()
                                          .value("windows")
                                          .toList()[0]
                                          .toMap();
        QCOMPARE(quietWin0.value("status").toString(), QStringLiteral("quiet"));
        QCOMPARE(quietWin0.value("lagMs").toString(), QString());
        QCOMPARE(quietWin0.value("score").toString(), QString());

        // issuesOnly hides 1-track, 0-track, InSync, Reference, and Alone while keeping FollowsOff,
        // TooQuiet, and file errors.
        bridge.setIssuesOnly(true);
        QVERIFY(findRowByLabelAndTrack("single-audio.mkv", -1, true) < 0);
        QVERIFY(findRowByLabelAndTrack("empty.mkv", -1, true) < 0);
        QVERIFY(findRowByLabelAndTrack("aligned-audio.mkv", 1) < 0);
        QVERIFY(findRowByLabelAndTrack("multi-audio.mkv", 0) < 0);
        QVERIFY(findRowByLabelAndTrack("audio.mkv", 3) < 0);
        QVERIFY(findRowByLabelAndTrack("multi-audio.mkv", 1) >= 0);
        QVERIFY(findRowByLabelAndTrack("multi-audio.mkv", 2) >= 0);
        QVERIFY(findRowByLabelAndTrack("audio.mkv", 2) >= 0);
        QVERIFY(findRowByLabelAndTrack("quiet-audio.mkv", 0) >= 0);
        QVERIFY(findRowByLabelAndTrack("corrupt-audio.mkv", -1) >= 0);

        // copyAllSyncCommands includes both Track 1 and Track 2 from multi-audio.mkv.
        bridge.copyAllSyncCommands();
        const QString allSync = QGuiApplication::clipboard()->text();
        QVERIFY2(
            allSync.contains("# multi-audio.mkv\nmkvmerge --sync 1:-50\nmkvmerge --sync 2:-50"),
            qPrintable(allSync));
        QVERIFY2(allSync.contains("# audio.mkv\nmkvmerge --sync 1:-27"), qPrintable(allSync));

        // Compare copyFullReport() and saveReport() byte-for-byte against ToolRun's
        // rendered_text / rendered_verbose_text on the fast temp MKVs.
        AudioReportBridge exportBridge;
        exportBridge.setTargets({multiMkv, alignedMkv, quietMkv, singleMkv, emptyMkv});
        exportBridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !exportBridge.running(); }, 15000));

        QString expectedText;
        QString expectedVerbose;
        {
            std::shared_ptr<subcheck_ffi::ToolRun> refRun = subcheck_ffi::ToolRun::start(
                subcheck_ffi::ToolRequest(subcheck_ffi::ToolRequest::kAudio{
                    {multiMkv.toStdString(), alignedMkv.toStdString(), quietMkv.toStdString(),
                     singleMkv.toStdString(), emptyMkv.toStdString()}}));
            while (std::optional<subcheck_ffi::ToolEvent> ev = refRun->next_event()) {
                if (const auto *fileEv =
                        std::get_if<subcheck_ffi::ToolEvent::kAudioFile>(&ev->get_variant())) {
                    expectedText += QString::fromStdString(fileEv->report.rendered_text);
                    expectedVerbose += QString::fromStdString(fileEv->report.rendered_verbose_text);
                }
            }
        }
        exportBridge.copyFullReport();
        QCOMPARE(QGuiApplication::clipboard()->text(), expectedText);

        const QString savedPath = dir.filePath("audio-report.txt");
        QVERIFY(exportBridge.saveReport(QUrl::fromLocalFile(savedPath)));
        QCOMPARE(QString::fromUtf8(readAllBytes(savedPath)), expectedVerbose);

        // Mid-run closeRun() cleanly cancels without waiting for remaining files.
        QStringList manyAudio;
        for (int i = 0; i < 40; ++i) {
            const QString link =
                dir.filePath(QStringLiteral("aud_%1.mkv").arg(i, 2, 10, QChar('0')));
            QVERIFY(QFile::link(multiMkv, link));
            manyAudio << link;
        }
        auto cancelBridge = std::make_unique<AudioReportBridge>();
        cancelBridge->setTargets(manyAudio);
        cancelBridge->start();
        QVERIFY(QTest::qWaitFor([&] { return cancelBridge->doneCount() >= 1; }, 10000));
        QVERIFY(cancelBridge->running());
        QElapsedTimer closeTimer;
        closeTimer.start();
        cancelBridge->closeRun();
        QVERIFY(!cancelBridge->running());
        QVERIFY(!cancelBridge->cancelling());
        cancelBridge.reset();
        QVERIFY2(closeTimer.elapsed() < 500,
                 qPrintable(QStringLiteral("Audio closeRun took %1 ms").arg(closeTimer.elapsed())));
    }

    void retimeReportBridgePreflightRunsFiltersExportsAndCancels() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());

        const QString cfgPath = dir.filePath("config.toml");
        QVERIFY(writeFileBytes(cfgPath, "[llm.local]\ncommand = \"true\"\n"));
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        // 1. Unconfigured [asr] blocks start() and exposes config.toml + [asr] in blockedReason.
        RetimeReportBridge bridge;
        QVERIFY(!bridge.preflightReady());
        QVERIFY2(bridge.blockedReason().contains("config.toml"),
                 qPrintable(bridge.blockedReason()));
        QVERIFY2(bridge.blockedReason().contains("[asr]"), qPrintable(bridge.blockedReason()));
        QVERIFY(bridge.backendLabel().isEmpty());

        bridge.setTargets({fixturePath("srt.mkv")});
        bridge.start();
        QVERIFY(!bridge.running());
        QCOMPARE(bridge.fileCount(), 0);

        // 2. Slow stub command cancel and /tmp/subcheck-asr-* temp directory cleanup.
        const QString fakeFfmpeg = dir.filePath("fake-ffmpeg.sh");
        QVERIFY(writeExecutableScript(fakeFfmpeg, "#!/bin/sh\n"
                                                  "if [ \"$1\" = -version ]; then exit 0; fi\n"
                                                  "printf '\\000\\000\\000\\000'\n"));
        const QString markerPath = dir.filePath("tempwav.dir");
        const QString tmpMarkerPath = dir.filePath("tempwav.dir.tmp");
        const QString slowAsr = dir.filePath("slow-asr.sh");
        QVERIFY(writeExecutableScript(
            slowAsr, QStringLiteral("#!/bin/sh\n"
                                    "dirname \"$SUBCHECK_ASR_AUDIO\" > '%1' && mv '%1' '%2'\n"
                                    "sleep 30\n")
                         .arg(tmpMarkerPath, markerPath)
                         .toUtf8()));

        QVERIFY(writeFileBytes(
            cfgPath, QStringLiteral("[asr]\ncommand = \"'%1' \\\"$@\\\"\"\nffmpeg = \"%2\"\n")
                         .arg(slowAsr, fakeFfmpeg)
                         .toUtf8()));

        QSignalSpy preflightSpy(&bridge, &RetimeReportBridge::preflightChanged);
        bridge.refreshPreflight();
        QCOMPARE(preflightSpy.count(), 1);
        QVERIFY(bridge.preflightReady());
        QCOMPARE(bridge.blockedReason(), QString());
        QVERIFY(!bridge.backendLabel().isEmpty());
        bridge.refreshPreflight();
        QCOMPARE(preflightSpy.count(), 1);

        const QString minimalSrtMkv = dir.filePath("minimal-srt.mkv");
        QVERIFY(buildMinimalSrtMkv(minimalSrtMkv));

        bridge.setTargets({minimalSrtMkv});
        bridge.start();
        QVERIFY(bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running() || QFileInfo::exists(markerPath); },
                                5000));
        QVERIFY2(QFileInfo::exists(markerPath), qPrintable(bridge.statusText()));
        const QString tempWavDir = QString::fromUtf8(readAllBytes(markerPath)).trimmed();
        QVERIFY2(QFileInfo(tempWavDir).fileName().startsWith("subcheck-asr-"),
                 qPrintable(tempWavDir));
        QVERIFY(QDir(tempWavDir).exists());

        QElapsedTimer cancelTimer;
        cancelTimer.start();
        bridge.cancel();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 5000));
        QVERIFY2(cancelTimer.elapsed() < 1000,
                 qPrintable(QStringLiteral("Retime cancel took %1 ms").arg(cancelTimer.elapsed())));
        QVERIFY(!bridge.cancelling());
        QVERIFY(bridge.statusText().startsWith("Cancelled"));
        QVERIFY2(!QDir(tempWavDir).exists(),
                 qPrintable(QStringLiteral("temp WAV dir left behind: %1").arg(tempWavDir)));

        // 3. Full RetimeReportBridge run with real ffmpeg + mkvmerge fixtures.
        if (QStandardPaths::findExecutable(QStringLiteral("ffmpeg")).isEmpty()) {
            if (!qEnvironmentVariable("SUBCHECK_NEED_FFMPEG").isEmpty()) {
                QFAIL("ffmpeg not found, and SUBCHECK_NEED_FFMPEG is set");
            }
            QSKIP("ffmpeg is not on PATH");
        }
        if (QStandardPaths::findExecutable(QStringLiteral("mkvmerge")).isEmpty()) {
            if (!qEnvironmentVariable("SUBCHECK_NEED_MKVMERGE").isEmpty()) {
                QFAIL("mkvmerge not found, and SUBCHECK_NEED_MKVMERGE is set");
            }
            QSKIP("mkvmerge is not on PATH");
        }

        const std::vector<CueSpec> matchedCues = {
            {1000, 2500, QStringLiteral("alpha bravo charlie delta")},
            {4000, 5500, QStringLiteral("echo foxtrot golf hotel")},
            {7000, 8500, QStringLiteral("india juliet kilo lima")},
            {10000, 11500, QStringLiteral("mike november oscar papa")},
            {13000, 14500, QStringLiteral("quebec romeo sierra tango")},
            {16000, 17500, QStringLiteral("uniform victor whiskey xray")},
        };
        const QByteArray asrJson = buildAsrJsonForCues(matchedCues);

        const auto assDocument = [](const QString &events) -> QByteArray {
            return QStringLiteral(
                       "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\n"
                       "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, "
                       "OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, "
                       "ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, "
                       "MarginL, MarginR, MarginV, Encoding\n"
                       "Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,"
                       "0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n\n[Events]\n"
                       "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, "
                       "Effect, Text\n%1")
                .arg(events)
                .toUtf8();
        };

        QString matchedEvents;
        for (const CueSpec &cue : matchedCues) {
            matchedEvents +=
                QStringLiteral("Dialogue: 0,%1,%2,Default,,0,0,0,,%3\n")
                    .arg(formatAssTimestamp(cue.startMs), formatAssTimestamp(cue.endMs), cue.text);
        }
        QString assEvents = QStringLiteral(
            "Dialogue: 0,0:00:00.50,0:00:00.90,Default,,0,0,0,,{\\an8\\i1}Hold on!\n");
        assEvents += matchedEvents;
        assEvents += QStringLiteral(
            "Dialogue: 0,0:00:02.00,0:00:03.50,Default,,0,0,0,,{\\pos(320,240)}Store Sign\n");
        assEvents += QStringLiteral(
            "Dialogue: 0,0:00:18.00,0:00:19.50,Default,,0,0,0,,{\\k50}La {\\k50}la\n");

        const QString assPath = dir.filePath("subs.ass");
        const QString subsetAssPath = dir.filePath("subs-subset.ass");
        QVERIFY(writeFileBytes(assPath, assDocument(assEvents)));
        QVERIFY(writeFileBytes(subsetAssPath, assDocument(matchedEvents)));

        QString alignedSrt;
        for (size_t i = 0; i < matchedCues.size(); ++i) {
            const CueSpec &cue = matchedCues[i];
            alignedSrt += QStringLiteral("%1\n%2 --> %3\n%4\n\n")
                              .arg(i + 1)
                              .arg(formatSrtTimestamp(cue.startMs + 400),
                                   formatSrtTimestamp(cue.endMs + 400), cue.text);
        }
        const QString alignedSrtPath = dir.filePath("aligned.srt");
        QVERIFY(writeFileBytes(alignedSrtPath, alignedSrt.toUtf8()));

        const QString silentFlac = dir.filePath("silent.flac");
        QVERIFY(runExternal("ffmpeg",
                            {"-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
                             "anullsrc=r=16000:cl=mono", "-t", "20", "-c:a", "flac", silentFlac}));

        const QString retimeAssMkv = dir.filePath("retime-ass.mkv");
        QVERIFY(runExternal("mkvmerge", {"--quiet",
                                         "--deterministic",
                                         "2026",
                                         "--timestamp-scale",
                                         "1000000",
                                         "-o",
                                         retimeAssMkv,
                                         "--language",
                                         "0:eng",
                                         "--track-name",
                                         "0:English",
                                         silentFlac,
                                         "--language",
                                         "0:eng",
                                         "--track-name",
                                         "0:English ASS",
                                         assPath,
                                         "--language",
                                         "0:eng",
                                         "--track-name",
                                         "0:English Subset",
                                         subsetAssPath}));

        const QString retimeAlignedMkv = dir.filePath("retime-aligned.mkv");
        QVERIFY(
            runExternal("mkvmerge", {"--quiet", "--deterministic", "2026", "--timestamp-scale",
                                     "1000000", "-o", retimeAlignedMkv, "--language", "0:eng",
                                     "--track-name", "0:English", silentFlac, "--language", "0:eng",
                                     "--track-name", "0:Aligned SRT", alignedSrtPath}));

        const QString skippedSrtPath = dir.filePath("skipped.srt");
        QVERIFY(writeFileBytes(skippedSrtPath,
                               "1\n00:00:01,000 --> 00:00:02,000\nCompletely unrelated line\n\n"));
        const QString skippedMkv = dir.filePath("skipped.mkv");
        QVERIFY(runExternal(
            "mkvmerge", {"--quiet", "--deterministic", "2026", "--timestamp-scale", "1000000", "-o",
                         skippedMkv, "--language", "0:eng", "--track-name", "0:English", silentFlac,
                         "--language", "0:eng", "--track-name", "0:Skipped SRT", skippedSrtPath}));

        const QString corruptMkv = dir.filePath("corrupt-retime.mkv");
        QVERIFY(writeFileBytes(corruptMkv, "not a valid Matroska file"));

        const QString badTrackMkv = dir.filePath("badtrack-retime.mkv");
        {
            QByteArray bytes = readAllBytes(fixturePath("timing.mkv"));
            const QByteArray header = QByteArray::fromHex("A0B0A1AA82");
            const qsizetype idx = bytes.indexOf(header);
            QVERIFY(idx >= 0);
            bytes[idx + 4] = '\0';
            QVERIFY(writeFileBytes(badTrackMkv, bytes));
        }

        const QString realAsr = dir.filePath("real-asr.sh");
        QVERIFY(writeExecutableScript(realAsr, QStringLiteral("#!/bin/sh\nprintf '%s\\n' '%1'\n")
                                                   .arg(QString::fromUtf8(asrJson))
                                                   .toUtf8()));
        QVERIFY(writeFileBytes(
            cfgPath,
            QStringLiteral("[asr]\ncommand = \"'%1' \\\"$@\\\"\"\n").arg(realAsr).toUtf8()));
        bridge.refreshPreflight();
        QVERIFY(bridge.preflightReady());

        const QString srtMkv = fixturePath("srt.mkv");
        const QString emptyMkv = fixturePath("empty.mkv");
        const QString pgsMkv = fixturePath("apply-lavf-pgs-dts.mkv");
        const QString audioMkv = fixturePath("audio.mkv");

        QSignalSpy langsSpy(&bridge, &RetimeReportBridge::langsTextChanged);
        bridge.setLangsText("eng");
        QCOMPARE(langsSpy.count(), 1);
        bridge.setLangsText("eng");
        QCOMPARE(langsSpy.count(), 1);
        QCOMPARE(bridge.langsText(), QStringLiteral("eng"));
        bridge.setLangsText("");
        QCOMPARE(langsSpy.count(), 2);

        bridge.setTargets({retimeAssMkv, retimeAlignedMkv, skippedMkv, srtMkv, emptyMkv, pgsMkv,
                           audioMkv, badTrackMkv, corruptMkv});
        bridge.start();
        QVERIFY(bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 15000));

        QCOMPARE(bridge.fileCount(), 9);
        QCOMPARE(bridge.errorCount(), 2);
        QCOMPARE(bridge.retimedCount(), 1);
        QCOMPARE(bridge.alignedCount(), 1);
        QCOMPARE(bridge.skippedCount(), 2);
        QVERIFY(bridge.flaggedCueCount() >= 1);
        QCOMPARE(bridge.syncCommandCount(), 0);
        QVERIFY(bridge.summaryText().contains("9 files"));
        QVERIFY(bridge.summaryText().contains("1 retimed"));
        QVERIFY(bridge.summaryText().contains("1 aligned"));
        QVERIFY(bridge.summaryText().contains("2 skipped"));
        QVERIFY(bridge.summaryText().contains("2 errors"));

        ToolReportFilterModel *rows = bridge.rows();
        const auto findRetimeRow = [&](const QString &label, int trackId,
                                       bool emptyRow = false) -> int {
            for (int r = 0; r < rows->rowCount(); ++r) {
                const QModelIndex idx = rows->index(r, 0);
                if (idx.data(ToolReportModel::IsHeaderRole).toBool()) {
                    continue;
                }
                if (idx.data(ToolReportModel::LabelRole).toString() != label) {
                    continue;
                }
                if (emptyRow && idx.data(ToolReportModel::IsEmptyFileRole).toBool()) {
                    return r;
                }
                if (!emptyRow && idx.data(ToolReportModel::TrackIdRole).toInt() == trackId) {
                    return r;
                }
            }
            return -1;
        };

        const int retimedRow = findRetimeRow("retime-ass.mkv", 1);
        QVERIFY(retimedRow >= 0);
        bridge.selectRow(retimedRow);
        const QVariantMap retimed = bridge.selectedDetail();
        QCOMPARE(retimed.value("verdictKind").toString(), QStringLiteral("retimed"));
        QCOMPARE(retimed.value("isIssue").toBool(), true);
        QCOMPARE(retimed.value("sid").toInt(), 1);
        QCOMPARE(retimed.value("audioTrackId").toInt(), 0);
        QCOMPARE(retimed.value("audioAid").toInt(), 1);
        QCOMPARE(retimed.value("audioName").toString(), QStringLiteral("English"));
        QCOMPARE(retimed.value("wordMatchPct").toInt(), 92);
        QCOMPARE(retimed.value("matchedWords").toLongLong(), 24);
        QCOMPARE(retimed.value("totalWords").toLongLong(), 26);
        QCOMPARE(retimed.value("hasVad").toBool(), true);
        QCOMPARE(retimed.value("totalCues").toLongLong(), 7);
        QCOMPARE(retimed.value("untouchedBlocks").toLongLong(), 2);
        QCOMPARE(retimed.value("medianMoveMs").toLongLong(), 400);
        QVERIFY(retimed.value("p90MoveMs").isValid());
        QVERIFY(retimed.value("maxMoveMs").isValid());
        QVERIFY(retimed.value("vadConfirmed").toLongLong() >= 0);
        QVERIFY(retimed.value("wordOnly").toLongLong() >= 0);
        QVERIFY(retimed.value("gapFilled").toLongLong() >= 0);
        QVERIFY(retimed.value("shifted").toLongLong() >= 0);
        QVERIFY(retimed.value("sound").toLongLong() >= 0);
        const QVariantList paired = retimed.value("pairedTracks").toList();
        QCOMPARE(paired.size(), 1);
        QCOMPARE(paired[0].toMap().value("trackId").toInt(), 2);
        QCOMPARE(paired[0].toMap().value("trackName").toString(), QStringLiteral("English Subset"));
        const QVariantList flagged = retimed.value("flaggedCues").toList();
        QVERIFY(!flagged.isEmpty());
        QCOMPARE(retimed.value("flaggedCount").toLongLong(), flagged.size());
        const QVariantMap cue0 = flagged[0].toMap();
        QCOMPARE(cue0.value("cueNumber").toInt(), 1);
        QVERIFY(!cue0.value("oldRange").toString().isEmpty());
        QVERIFY(!cue0.value("newRange").toString().isEmpty());
        QCOMPARE(cue0.value("oldStartMs").toLongLong(), 500);
        QVERIFY(cue0.value("newStartMs").toLongLong() > 0);
        QCOMPARE(retimed.value("sampleMs").toLongLong(), cue0.value("newStartMs").toLongLong());
        QVERIFY(!cue0.value("reason").toString().isEmpty());
        QCOMPARE(cue0.value("textPreview").toString(), QStringLiteral("Hold on!"));

        // Check empty, alreadyAligned, unsupportedFormat, noDialogue, noMatchingAudio, skipped.
        const int emptyAudioRow = findRetimeRow("audio.mkv", -1, true);
        QVERIFY(emptyAudioRow >= 0);
        QCOMPARE(rows->index(emptyAudioRow, 0).data(ToolReportModel::EmptyBadgeRole).toString(),
                 QStringLiteral("0 tracks"));
        QCOMPARE(rows->index(emptyAudioRow, 0).data(ToolReportModel::EmptyLabelRole).toString(),
                 QStringLiteral("no subtitle tracks"));
        QCOMPARE(rows->index(emptyAudioRow, 0).data(ToolReportModel::DetailRole).toString(),
                 QStringLiteral("no subtitle tracks to check"));

        const int alignedRow = findRetimeRow("retime-aligned.mkv", 1);
        QVERIFY(alignedRow >= 0);
        QCOMPARE(rows->index(alignedRow, 0).data(ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("alreadyAligned"));
        bridge.selectRow(alignedRow);
        QCOMPARE(bridge.selectedDetail().value("sid").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("audioAid").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("sampleMs").toLongLong(), 1400);

        const int noMatchRow = findRetimeRow("srt.mkv", 0);
        QVERIFY(noMatchRow >= 0);
        QCOMPARE(rows->index(noMatchRow, 0).data(ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("noMatchingAudio"));

        const int noDialogueRow = findRetimeRow("empty.mkv", 1);
        QVERIFY(noDialogueRow >= 0);
        QCOMPARE(rows->index(noDialogueRow, 0).data(ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("noDialogue"));

        const int pgsRow = findRetimeRow("apply-lavf-pgs-dts.mkv", 1);
        QVERIFY(pgsRow >= 0);
        QCOMPARE(rows->index(pgsRow, 0).data(ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("unsupportedFormat"));
        bridge.selectRow(pgsRow);
        QCOMPARE(bridge.selectedDetail().value("sid").toInt(), 0);
        QCOMPARE(bridge.selectedDetail().value("audioAid").toInt(), 0);
        QCOMPARE(bridge.selectedDetail().value("sampleMs").toLongLong(), -1);

        const int skippedRow = findRetimeRow("skipped.mkv", 1);
        QVERIFY(skippedRow >= 0);
        bridge.selectRow(skippedRow);
        QCOMPARE(bridge.selectedDetail().value("verdictKind").toString(),
                 QStringLiteral("skipped"));
        QCOMPARE(bridge.selectedDetail().value("sid").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("audioAid").toInt(), 1);
        QCOMPARE(bridge.selectedDetail().value("sampleMs").toLongLong(), 1000);
        QVERIFY(!bridge.selectedDetail().value("skipReason").toString().isEmpty());

        const int readErrRow = findRetimeRow("badtrack-retime.mkv", 1);
        QVERIFY(readErrRow >= 0);
        QCOMPARE(rows->index(readErrRow, 0).data(ToolReportModel::VerdictKindRole).toString(),
                 QStringLiteral("readError"));

        bridge.setIssuesOnly(true);
        QVERIFY(findRetimeRow("retime-ass.mkv", 1) >= 0);
        QVERIFY(findRetimeRow("skipped.mkv", 1) >= 0);
        QVERIFY(findRetimeRow("badtrack-retime.mkv", 1) >= 0);
        QVERIFY(findRetimeRow("corrupt-retime.mkv", -1) >= 0);
        QVERIFY(findRetimeRow("retime-aligned.mkv", 1) < 0);
        QVERIFY(findRetimeRow("srt.mkv", 0) < 0);
        QVERIFY(findRetimeRow("empty.mkv", 1) < 0);
        QVERIFY(findRetimeRow("apply-lavf-pgs-dts.mkv", 1) < 0);
        // Its SRT was tried against the file's one audio track, which is untagged.
        QVERIFY(findRetimeRow("apply-lavf-pgs-dts.mkv", 2) >= 0);
        QVERIFY(findRetimeRow("audio.mkv", -1, true) < 0);

        bridge.copyFullReport();
        const QString copiedReport = QGuiApplication::clipboard()->text();
        QVERIFY(copiedReport.contains("retime-ass.mkv"));
        QVERIFY(copiedReport.contains("no subtitle tracks to check"));
        QVERIFY(!copiedReport.contains("cue #1"));

        const QString savedPath = dir.filePath("retime-report.txt");
        QVERIFY(bridge.saveReport(QUrl::fromLocalFile(savedPath)));
        const QString savedReport = QString::fromUtf8(readAllBytes(savedPath));
        QVERIFY(savedReport.contains("retime-ass.mkv"));
        QVERIFY(savedReport.contains("moves: median 400 ms"));
        QVERIFY(savedReport.contains("cue #1"));
        QVERIFY(savedReport.contains("Hold on!"));
    }

    // A preflight that throws blocks the tool with the throw's text, as an unconfigured [asr]
    // does, instead of throwing through the caller; the next one that answers replaces it.
    void retimeReportBridgeBlocksOnAPreflightThatThrows() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString cfgPath = dir.filePath("config.toml");
        QVERIFY(writeFileBytes(cfgPath, "[llm.local]\ncommand = \"true\"\n"));
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        ThrowingPreflightBridge bridge;
        QVERIFY(!bridge.preflightReady());
        QVERIFY2(bridge.blockedReason().contains("[asr]"), qPrintable(bridge.blockedReason()));

        QSignalSpy preflightSpy(&bridge, &RetimeReportBridge::preflightChanged);
        bridge.throws = true;
        bridge.refreshPreflight();
        QCOMPARE(preflightSpy.count(), 1);
        QVERIFY(!bridge.preflightReady());
        QCOMPARE(bridge.blockedReason(), QStringLiteral("preflight panicked"));
        QVERIFY(bridge.backendLabel().isEmpty());

        bridge.setTargets({fixturePath("srt.mkv")});
        bridge.start();
        QVERIFY(!bridge.running());
        QCOMPARE(bridge.fileCount(), 0);

        bridge.throws = false;
        bridge.refreshPreflight();
        QCOMPARE(preflightSpy.count(), 2);
        QVERIFY(!bridge.preflightReady());
        QVERIFY2(bridge.blockedReason().contains("[asr]"), qPrintable(bridge.blockedReason()));
    }

    void asrModelsBridgeCoversProgressCompletionCancelErrorsAndLiveOfflineFfi() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString modelsDir = dir.filePath("nested/models");

        FakeAsrModelsBridge bridge;
        bridge.defaultsValue.default_dir = modelsDir.toStdString();
        bridge.defaultsValue.config_path = std::string("/etc/subcheck/config.toml");
        bridge.defaultsValue.has_asr_feature = false;

        bridge.reset();
        QCOMPARE(bridge.destDir(), modelsDir);
        QCOMPARE(bridge.configPath(), "/etc/subcheck/config.toml");
        QCOMPARE(bridge.hasAsrFeature(), false);
        QCOMPARE(bridge.vadOnly(), false);
        QCOMPARE(bridge.force(), false);
        QCOMPARE(bridge.canStart(), true);
        QCOMPARE(bridge.statusMessage(), "");
        QCOMPARE(bridge.statusIsError(), false);
        QCOMPARE(bridge.snippet(), "");

        // destFolderUrl walks up to the existing parent when nested/models does not exist yet,
        // returns the exact folder once created, and falls back to HomeLocation for relative/blank.
        QCOMPARE(bridge.destFolderUrl(), QUrl::fromLocalFile(dir.path()));
        QVERIFY(QDir().mkpath(modelsDir));
        QCOMPARE(bridge.destFolderUrl(), QUrl::fromLocalFile(modelsDir));
        bridge.setDestDir("relative/models");
        QCOMPARE(bridge.destFolderUrl(), QUrl::fromLocalFile(QStandardPaths::writableLocation(
                                             QStandardPaths::HomeLocation)));
        bridge.setDestDir("   ");
        QCOMPARE(bridge.canStart(), false);
        bridge.start();
        QVERIFY(!bridge.running());
        bridge.setDestDir(modelsDir);
        bridge.setDestDir(modelsDir);
        QCOMPARE(bridge.canStart(), true);

        bridge.setVadOnly(true);
        bridge.setVadOnly(true);
        bridge.setForce(true);
        bridge.setForce(true);
        QCOMPARE(bridge.vadOnly(), true);
        QCOMPARE(bridge.force(), true);

        // 1. Full progress (B, KiB, MiB, GiB + unknown total) -> ModelDone (downloaded &
        // up-to-date)
        //    -> Finished with snippet + copySnippet().
        auto runOk = std::make_shared<FakeAsrModelsBridge::ScriptedRun>();
        runOk->events.push_back(subcheck_ffi::AsrModelsEvent(
            subcheck_ffi::AsrModelsEvent::kProgress{0, 2, "w.bin", 0, std::nullopt}));
        runOk->events.push_back(subcheck_ffi::AsrModelsEvent(
            subcheck_ffi::AsrModelsEvent::kProgress{0, 2, "w.bin", 512, std::nullopt}));
        runOk->events.push_back(subcheck_ffi::AsrModelsEvent(
            subcheck_ffi::AsrModelsEvent::kProgress{0, 2, "w.bin", 2048, 4096}));
        runOk->events.push_back(subcheck_ffi::AsrModelsEvent(
            subcheck_ffi::AsrModelsEvent::kModelDone{0, 2, "w.bin", false, 2ULL * 1024 * 1024}));
        runOk->events.push_back(
            subcheck_ffi::AsrModelsEvent(subcheck_ffi::AsrModelsEvent::kModelDone{
                1, 2, "v.bin", true, 2ULL * 1024 * 1024 * 1024}));
        runOk->events.push_back(
            subcheck_ffi::AsrModelsEvent(subcheck_ffi::AsrModelsEvent::kFinished{
                false,
                std::nullopt,
                std::string(modelsDir.toStdString() + "/resolved"),
                std::string("[asr]\nenabled = true\n"),
                std::string("/home/user/.config/subcheck/config.toml"),
                true,
            }));
        bridge.nextRun = runOk;

        QStringList seenStatuses;
        QObject::connect(&bridge, &AsrModelsBridge::statusChanged, &bridge,
                         [&] { seenStatuses << bridge.statusMessage(); });

        bridge.start();
        QVERIFY(bridge.running());
        // Mutating properties while running is ignored.
        bridge.setDestDir("/ignored");
        bridge.setVadOnly(false);
        bridge.setForce(false);
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));

        QVERIFY(bridge.lastRequest.has_value());
        QCOMPARE(bridge.lastRequest->vad_only, true);
        QCOMPARE(bridge.lastRequest->force, true);
        QCOMPARE(bridge.completed(), true);
        QCOMPARE(bridge.progressIndeterminate(), false);
        QCOMPARE(bridge.progressValue(), 1.0);
        QCOMPARE(bridge.statusIsError(), false);
        QVERIFY(bridge.statusMessage().contains("Models ready in"));
        QCOMPARE(bridge.destDir(), QDir::cleanPath(modelsDir + "/resolved"));
        QCOMPARE(bridge.configPath(), "/home/user/.config/subcheck/config.toml");
        QCOMPARE(bridge.hasAsrFeature(), true);
        QCOMPARE(bridge.snippet(), "[asr]\nenabled = true\n");
        QVERIFY(seenStatuses.contains("Downloading w.bin (1/2)…"));
        QVERIFY(seenStatuses.contains("Downloading w.bin (1/2): 512 B"));
        QVERIFY(seenStatuses.contains("Downloading w.bin (1/2): 2.0 KiB / 4.0 KiB"));
        QVERIFY(seenStatuses.contains("Downloaded w.bin (2.0 MiB)"));
        QVERIFY(seenStatuses.contains("Up to date: v.bin (2.0 GiB)"));

        bridge.copySnippet();
        QCOMPARE(QGuiApplication::clipboard()->text(), "[asr]\nenabled = true\n");

        // 2. Cooperative cancel while in flight (including throwing cancel() ignored safely).
        auto runCancel = std::make_shared<FakeAsrModelsBridge::ScriptedRun>();
        runCancel->events.push_back(subcheck_ffi::AsrModelsEvent(
            subcheck_ffi::AsrModelsEvent::kProgress{0, 1, "v.bin", 100, 1000}));
        runCancel->holdForCancel = true;
        runCancel->throwOnCancel = true;
        bridge.nextRun = runCancel;

        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return bridge.progressValue() > 0.0; }, 10000));
        bridge.cancel();
        bridge.cancel();
        QVERIFY(bridge.cancelling() || !bridge.running());
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.cancelling(), false);
        QCOMPARE(bridge.completed(), false);
        QCOMPARE(bridge.statusIsError(), false);
        QCOMPARE(bridge.statusMessage(), "Download cancelled.");
        QCOMPARE(bridge.snippet(), "");

        // 3. Error paths: Finished error, throwing nextEvent, throwing startRun, throwing defaults,
        //    and throwing closeRun with detached reader.
        auto runErr = std::make_shared<FakeAsrModelsBridge::ScriptedRun>();
        runErr->events.push_back(
            subcheck_ffi::AsrModelsEvent(subcheck_ffi::AsrModelsEvent::kFinished{
                false,
                std::string("SHA-256 mismatch"),
                std::nullopt,
                std::nullopt,
                std::nullopt,
                true,
            }));
        bridge.nextRun = runErr;
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.statusIsError(), true);
        QCOMPARE(bridge.statusMessage(), "SHA-256 mismatch");
        QCOMPARE(bridge.snippet(), "");

        auto runNextThrow = std::make_shared<FakeAsrModelsBridge::ScriptedRun>();
        runNextThrow->throwOnNext = true;
        bridge.nextRun = runNextThrow;
        bridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !bridge.running(); }, 10000));
        QCOMPARE(bridge.statusIsError(), true);
        QCOMPARE(bridge.statusMessage(), "next_event failed");

        bridge.throwOnStart = true;
        bridge.start();
        QVERIFY(!bridge.running());
        QCOMPARE(bridge.statusIsError(), true);
        QCOMPARE(bridge.statusMessage(), "start failed");
        bridge.throwOnStart = false;

        bridge.throwOnDefaults = true;
        bridge.reset();
        QCOMPARE(bridge.statusIsError(), true);
        QCOMPARE(bridge.statusMessage(), "defaults failed");
        bridge.throwOnDefaults = false;
        bridge.reset();
        QCOMPARE(bridge.statusIsError(), false);
        QCOMPARE(bridge.statusMessage(), "");

        {
            auto bridgePtr = std::make_unique<FakeAsrModelsBridge>();
            bridgePtr->defaultsValue.default_dir = modelsDir.toStdString();
            bridgePtr->reset();
            auto runCloseThrow = std::make_shared<FakeAsrModelsBridge::ScriptedRun>();
            runCloseThrow->throwOnClose = true;
            runCloseThrow->hangOnClose = true;
            bridgePtr->nextRun = runCloseThrow;
            bridgePtr->start();
            QVERIFY(bridgePtr->running());
            bridgePtr->closeRun();
            QVERIFY(!bridgePtr->running());
            bridgePtr.reset();
            QTest::qWait(1000);
        }

        // 4. Live FFI AsrModelsBridge offline check: regular file destination fails cleanly without
        //    making any network request.
        const QString regularFile = dir.filePath("not-a-dir");
        QVERIFY(writeFileBytes(regularFile, "file"));
        AsrModelsBridge liveBridge;
        liveBridge.reset();
        QVERIFY(!liveBridge.destDir().isEmpty());
        liveBridge.setDestDir(regularFile);
        liveBridge.setVadOnly(true);
        liveBridge.start();
        QVERIFY(QTest::qWaitFor([&] { return !liveBridge.running(); }, 10000));
        QCOMPARE(liveBridge.statusIsError(), true);
        QVERIFY2(liveBridge.statusMessage().contains("regular file"),
                 qPrintable(liveBridge.statusMessage()));
    }

    void qmlTypesAreRegisteredInSubcheckModule() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(
            R"qml(
                import QtQuick
                import Subcheck

                Item {
                    property ToolReportFilterModel filterModel: timingBridge.rows
                    property TimingReportBridge timing: timingBridge
                    property AudioReportBridge audio: audioBridge
                    property RetimeReportBridge retime: retimeBridge
                    property ExtractBridge extractor: extractBridge
                    property AsrModelsBridge asrModels: asrModelsBridge

                    TimingReportBridge { id: timingBridge }
                    AudioReportBridge { id: audioBridge }
                    RetimeReportBridge { id: retimeBridge }
                    ExtractBridge { id: extractBridge }
                    AsrModelsBridge { id: asrModelsBridge }
                }
            )qml",
            QUrl(QStringLiteral("qrc:/test_tools_types.qml")));
        QVERIFY2(component.isReady(), qPrintable(component.errorString()));
        std::unique_ptr<QObject> obj(component.create());
        QVERIFY(obj != nullptr);
        QVERIFY(obj->property("filterModel").value<ToolReportFilterModel *>() != nullptr);
        QVERIFY(obj->property("timing").value<TimingReportBridge *>() != nullptr);
        QVERIFY(obj->property("audio").value<AudioReportBridge *>() != nullptr);
        QVERIFY(obj->property("retime").value<RetimeReportBridge *>() != nullptr);
        QVERIFY(obj->property("extractor").value<ExtractBridge *>() != nullptr);
        QVERIFY(obj->property("asrModels").value<AsrModelsBridge *>() != nullptr);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(ToolsBridgeTest)
#include "tools_bridge_test.moc"
