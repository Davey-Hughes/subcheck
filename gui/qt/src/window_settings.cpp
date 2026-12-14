#include "window_settings.h"

#include "words.h"

#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QFontInfo>
#include <QFontMetricsF>
#include <QGuiApplication>
#include <QJSEngine>
#include <QList>
#include <QPoint>
#include <QPointer>
#include <QQuickWindow>
#include <QRect>
#include <QRegion>
#include <QScreen>
#include <QStandardPaths>
#include <QVariantMap>

#include <algorithm>
#include <cmath>

namespace {

// The keys, and the defaults: a window with room for three columns on a laptop's screen.
const QString sizeKey = QStringLiteral("window/size");
const QString placeKey = QStringLiteral("window/place");
const QString maximizedKey = QStringLiteral("window/maximized");
const QString sidebarKey = QStringLiteral("columns/sidebar");
const QString detailsKey = QStringLiteral("columns/details");
const QString listKey = QStringLiteral("columns/list");
const QString paletteKey = QStringLiteral("look/colours");
const QString windowTextKey = QStringLiteral("text/window");
const QString listTextKey = QStringLiteral("text/list");
const QString detailsTextKey = QStringLiteral("text/details");
const QString noFindingsLastKey = QStringLiteral("view/noFindingsLast");
const QString layoutKey = QStringLiteral("view/layout");
const QString defaultLayout = QStringLiteral("list");
const QString videoSizeKey = QStringLiteral("video/size");
const QString videoPlaceKey = QStringLiteral("video/place");
const QString videoFollowsKey = QStringLiteral("video/follows");
const QString lastScanDirKey = QStringLiteral("scan/lastDir");
const QString lastScanLlmKey = QStringLiteral("scan/lastLlm");
const QString lastScanLangsKey = QStringLiteral("scan/lastLangs");
const QString applyKeepBackupKey = QStringLiteral("apply/keepBackup");
const QString applyFullCheckKey = QStringLiteral("apply/fullCheck");
const QString applyKaraokeKey = QStringLiteral("apply/karaoke");
const QString lastTracksDirKey = QStringLiteral("apply/lastTracksDir");
const QString lastToolDirKey = QStringLiteral("tools/lastDir");
const QString lastExtractDirKey = QStringLiteral("tools/lastExtractDir");
const QString reportListWidthKey = QStringLiteral("tools/reportListWidth");
const QString reportSizeKey = QStringLiteral("tools/reportSize");
const QString reportPlaceKey = QStringLiteral("tools/reportPlace");
const QString toolVideoSizeKey = QStringLiteral("tools/videoSize");
const QString toolVideoPlaceKey = QStringLiteral("tools/videoPlace");
const QString rowStyleKey = QStringLiteral("rows/style");
const QString defaultRowStyle = QStringLiteral("twoLines");
const QSize defaultSize(1280, 800);
// The popped-out video's, until it has one of its own: the whole window, its control bar in it.
const QSize defaultVideoSize(960, 540);
const QSize defaultReportSize(960, 620);
const QSize defaultToolVideoSize(800, 500);

struct ReportWindowSpec {
    QString sizeKey;
    QString placeKey;
    QSize defaultSize;
};

QString normalizedReportKey(const QString &toolKey) {
    return toolKey.isEmpty() ? QStringLiteral("timing") : toolKey;
}

ReportWindowSpec reportSpecFor(const QString &normalizedKey) {
    if (normalizedKey == QLatin1String("timing")) {
        return {reportSizeKey, reportPlaceKey, defaultReportSize};
    }
    if (normalizedKey == QLatin1String("toolVideo")) {
        return {toolVideoSizeKey, toolVideoPlaceKey, defaultToolVideoSize};
    }
    return {QStringLiteral("tools/%1ReportSize").arg(normalizedKey),
            QStringLiteral("tools/%1ReportPlace").arg(normalizedKey), defaultReportSize};
}
const int defaultSidebar = 220;
const int defaultDetails = 480;
// One by One's slim list, until it has a width of its own: the list's least (Main.qml's listLeast),
// so that the details panel, One by One's main area, has the most room.
const int defaultList = 260;
constexpr int defaultReportListWidth = 340;
constexpr int minReportListWidth = 220;
constexpr int maxReportListWidth = 900;

// The sizes the Settings window offers, in points. A size kept outside them was not set there, and
// reads as the platform's, so that a file edited by hand cannot make the window's text unreadable.
constexpr qreal leastSize = 6;
constexpr qreal mostSize = 24;

qreal halfPoint(qreal points) { return std::round(points * 2) / 2; }

// The row style `name` names, or Two Lines for a name no style has, so that a name edited into the
// file by hand still draws the list in a style it has.
QString rowStyleNamed(const QString &name) {
    for (const QLatin1String style :
         {QLatin1String("compact"), QLatin1String("twoLines"), QLatin1String("rich")}) {
        if (name == style) {
            return name;
        }
    }
    return defaultRowStyle;
}

// The view `name` names, or List for a name no view has, so that a name edited into the file by
// hand still shows a view the window has.
QString layoutNamed(const QString &name) {
    for (const QLatin1String layout : {QLatin1String("list"), QLatin1String("oneByOne")}) {
        if (name == layout) {
            return name;
        }
    }
    return defaultLayout;
}

// The platform's size of text, as the application's font resolves it: in points, though the
// platform may have set it in pixels.
qreal platformSize() { return halfPoint(QFontInfo(QGuiApplication::font()).pointSizeF()); }

std::optional<QUrl> existingDirUrl(const QString &dir) {
    if (!dir.isEmpty() && QDir::isAbsolutePath(dir) && QDir(dir).exists()) {
        return QUrl::fromLocalFile(dir);
    }
    return std::nullopt;
}

// The screen a frame kept at `place` comes back to, for a window of `size`: the one holding that
// corner, else the one whose free area would show the most of the window, as a window flush with a
// screen's edge can keep a corner just off it. None if no free area would show any of the window.
const QScreen *screenFor(QPoint place, QSize size) {
    if (const QScreen *holding = QGuiApplication::screenAt(place)) {
        return holding;
    }
    const QScreen *most = nullptr;
    qint64 mostShown = 0;
    const QList<QScreen *> screens = QGuiApplication::screens();
    for (const QScreen *each : screens) {
        const QRect part = each->availableGeometry().intersected(QRect(place, size));
        const qint64 shown = qint64(part.width()) * part.height();
        if (shown > mostShown) {
            most = each;
            mostShown = shown;
        }
    }
    return most;
}

} // namespace

WindowSettings::Watch::Watch(QString size, QString place, QString maximized)
    : sizeKey(std::move(size)), placeKey(std::move(place)), maximizedKey(std::move(maximized)) {}

WindowSettings::WindowSettings(std::unique_ptr<QSettings> store, const QString &platform,
                               std::chrono::milliseconds settle, QObject *parent)
    : QObject(parent), store(std::move(store)), placed(places(platform)), settle_(settle),
      mainWatch(sizeKey, placeKey, maximizedKey), videoWatch(videoSizeKey, videoPlaceKey, {}) {
    initWatch(mainWatch);
    initWatch(videoWatch);
    useColours(coloursNamed(this->store->value(paletteKey).toString()));
    // An unset size is the platform's as it is now, so a change of the desktop's font moves it;
    // with no one to say so the window would keep the old size until a restart. The application's
    // fontChanged signal is deprecated, in favour of the event this watches for.
    if (qobject_cast<QGuiApplication *>(QCoreApplication::instance())) {
        QCoreApplication::instance()->installEventFilter(this);
    }
}

bool WindowSettings::eventFilter(QObject *watched, QEvent *event) {
    // The filter sees the events of every object, and Qt sends this one to each window as well as
    // to the application: only the application's own stands for the change, or it would say so
    // once for each window.
    if (event->type() == QEvent::ApplicationFontChange && watched == QCoreApplication::instance()) {
        emit textSizesChanged();
    }
    return QObject::eventFilter(watched, event);
}

WindowSettings::~WindowSettings() { keep(); }

bool WindowSettings::places(const QString &platform) {
    return !platform.startsWith(QStringLiteral("wayland"));
}

std::optional<QString> WindowSettings::fileFor(bool mac, const QString &configHome,
                                               const QString &home) {
    const QString file = QStringLiteral("subcheck/subcheck-qt.conf");
    if (QDir::isAbsolutePath(configHome)) {
        return QDir(configHome).filePath(file);
    }
    if (mac) {
        return std::nullopt;
    }
    return QDir(home).filePath(QStringLiteral(".config/") + file);
}

std::unique_ptr<QSettings> WindowSettings::appStore() {
#ifdef Q_OS_MACOS
    constexpr bool mac = true;
#else
    constexpr bool mac = false;
#endif
    const std::optional<QString> file =
        fileFor(mac, qEnvironmentVariable("XDG_CONFIG_HOME"), QDir::homePath());
    return file ? std::make_unique<QSettings>(*file, QSettings::IniFormat)
                : std::make_unique<QSettings>();
}

QPoint WindowSettings::placeBack(QPoint place, QSize size, const QRect &room, const QRegion &free) {
    if (QRegion(QRect(place, size)).subtracted(free).isEmpty()) {
        return place;
    }
    // Not std::clamp, whose bounds are the wrong way round for a window larger than `room`.
    return {std::max(room.x(), std::min(place.x(), room.x() + room.width() - size.width())),
            std::max(room.y(), std::min(place.y(), room.y() + room.height() - size.height()))};
}

std::pair<QSize, bool> WindowSettings::restore(const Watch &watch, QQuickWindow *window, QSize size,
                                               const QScreen *screen) {
    std::optional<QPoint> place;
    if (placed && store->contains(watch.placeKey)) {
        place = store->value(watch.placeKey).toPoint();
    }
    // The screen the window comes back to bounds its size, as until it is placed the window is on
    // the primary one, which can be smaller or larger than that screen.
    const QSize keptSize = store->value(watch.sizeKey).toSize();
    if (keptSize.isValid() && !keptSize.isEmpty()) {
        size = keptSize;
    }
    const QScreen *const there = place ? screenFor(*place, size) : nullptr;
    if (const QScreen *bound = there ? there : screen) {
        size = size.boundedTo(bound->availableSize());
    }
    size = size.expandedTo(window->minimumSize());
    window->resize(size);
    if (!there) {
        return {size, false};
    }
    QRegion free;
    const QList<QScreen *> screens = there->virtualSiblings();
    for (const QScreen *each : screens) {
        free += each->availableGeometry();
    }
    window->setFramePosition(placeBack(*place, size, there->availableGeometry(), free));
    return {size, true};
}

void WindowSettings::watch(Watch &watch, QQuickWindow *window) {
    if (watch.window && watch.window != window) {
        disconnect(watch.window, nullptr, this, nullptr);
    }
    watch.window = window;
    const auto read = [&watch, window] {
        // Held by another window, it has the size and place its holder gives it, not its own.
        if (window->parent()) {
            return;
        }
        const Qt::WindowStates states = window->windowStates();
        watch.said =
            Said{window->size(), window->framePosition(), states.testFlag(Qt::WindowMaximized),
                 (states & (Qt::WindowMaximized | Qt::WindowFullScreen)) != 0};
        watch.settled.start();
    };
    connect(window, &QWindow::widthChanged, this, read);
    connect(window, &QWindow::heightChanged, this, read);
    connect(window, &QWindow::xChanged, this, read);
    connect(window, &QWindow::yChanged, this, read);
    connect(window, &QWindow::windowStateChanged, this, read);
}

void WindowSettings::show(QQuickWindow *window) {
    restore(mainWatch, window, defaultSize, window->screen());
    // Shown at its own size first, which is then the size it is restored to.
    window->show();
    if (store->value(maximizedKey, false).toBool()) {
        window->showMaximized();
    }
    if (mainWatch.window != window) {
        watch(mainWatch, window);
    }
}

void WindowSettings::showAux(Watch &targetWatch, QQuickWindow *target, QSize defaultSize,
                             QQuickWindow *main) {
    if (!target) {
        return;
    }
    const QScreen *const screen = main ? main->screen() : target->screen();
    const auto [size, back] = restore(targetWatch, target, defaultSize, screen);
    if (!back && placed && screen) {
        // Its top left corner in view, should its least size be larger than the free area.
        const QRect room = screen->availableGeometry();
        target->setFramePosition({room.x() + std::max(0, (room.width() - size.width()) / 2),
                                  room.y() + std::max(0, (room.height() - size.height()) / 2)});
    }
    target->show();
    if (targetWatch.window != target) {
        watch(targetWatch, target);
    }
}

void WindowSettings::initWatch(Watch &watch) {
    watch.settled.setSingleShot(true);
    watch.settled.setInterval(settle_);
    // A window manager can report the frame's margins after the window's last move, and a
    // change of margins emits nothing, so the frame's place is read once more as the window
    // settles. Only while it shows, as a window of its own: a closed window has no margins, and
    // would report its contents' corner. Only this window's word is kept: another's can be
    // halfway through a maximize.
    connect(&watch.settled, &QTimer::timeout, this, [this, &watch] {
        QQuickWindow *const shown = watch.window;
        if (placed && watch.said && shown && shown->isVisible() && !shown->parent()) {
            watch.said->place = shown->framePosition();
        }
        keepSaid(watch);
        this->store->sync();
    });
}

WindowSettings::Watch &WindowSettings::reportWatchFor(const QString &toolKey) {
    const QString key = normalizedReportKey(toolKey);
    std::unique_ptr<Watch> &slot = reportWatches_[key];
    if (!slot) {
        ReportWindowSpec spec = reportSpecFor(key);
        slot =
            std::make_unique<Watch>(std::move(spec.sizeKey), std::move(spec.placeKey), QString{});
        initWatch(*slot);
    }
    return *slot;
}

WindowSettings::Watch *WindowSettings::findReportWatch(const QString &toolKey) const {
    const auto it = reportWatches_.find(normalizedReportKey(toolKey));
    return it == reportWatches_.end() ? nullptr : it->second.get();
}

void WindowSettings::showVideo(QQuickWindow *video, QQuickWindow *main) {
    showAux(videoWatch, video, defaultVideoSize, main);
}

void WindowSettings::showReportWindow(QQuickWindow *report, QQuickWindow *main,
                                      const QString &toolKey) {
    if (!report) {
        return;
    }
    Watch &targetWatch = reportWatchFor(toolKey);
    if (targetWatch.window == report && report->isVisible()) {
        return;
    }
    keepSaid(targetWatch);
    const QSize defaultSize = reportSpecFor(normalizedReportKey(toolKey)).defaultSize;
    showAux(targetWatch, report, defaultSize, main);
}

void WindowSettings::prepareVideo(QQuickWindow *video) {
    if (video) {
        // Detaching video from WindowContainer clears its QObject parent, which would otherwise
        // let QML's GC delete it while detached; keep C++ ownership and tie teardown to its owner
        // using video itself as context so main.cpp's disconnect on settings does not drop it.
        if (QJSEngine::objectOwnership(video) != QJSEngine::CppOwnership) {
            QJSEngine::setObjectOwnership(video, QJSEngine::CppOwnership);
            if (QObject *owner = video->QObject::parent()) {
                connect(owner, &QObject::destroyed, video, [video] { delete video; });
            }
        }
        if (!placed) {
            video->create();
        }
    }
}

void WindowSettings::keepSaid(Watch &watch) {
    watch.settled.stop();
    if (!watch.said) {
        return;
    }
    if (!watch.maximizedKey.isEmpty()) {
        store->setValue(watch.maximizedKey, watch.said->maximized);
    }
    if (!watch.said->whole) {
        store->setValue(watch.sizeKey, watch.said->size);
        if (placed) {
            store->setValue(watch.placeKey, watch.said->place);
        }
    }
    watch.said.reset();
}

void WindowSettings::keep() {
    keepSaid(mainWatch);
    keepSaid(videoWatch);
    for (const auto &entry : reportWatches_) {
        keepSaid(*entry.second);
    }
    // Now, not as the store would, at the event loop's next pass or as it is destroyed: the
    // window's hard end (main.cpp) ends the process straight after this, which runs neither.
    store->sync();
}

void WindowSettings::keepVideo() { keepSaid(videoWatch); }

void WindowSettings::keepReportWindow(const QString &toolKey) {
    if (Watch *existing = findReportWatch(toolKey)) {
        keepSaid(*existing);
    }
}

int WindowSettings::sidebarWidth() const {
    return store->value(sidebarKey, defaultSidebar).toInt();
}

int WindowSettings::detailsWidth() const {
    return store->value(detailsKey, defaultDetails).toInt();
}

int WindowSettings::listWidth() const { return store->value(listKey, defaultList).toInt(); }

void WindowSettings::keepColumns(int sidebar, int details) {
    store->setValue(sidebarKey, sidebar);
    store->setValue(detailsKey, details);
    emit columnsChanged();
}

void WindowSettings::keepListWidth(int width) {
    store->setValue(listKey, width);
    emit columnsChanged();
}

QString WindowSettings::colours() const {
    return coloursKey(coloursNamed(store->value(paletteKey).toString()));
}

void WindowSettings::setColours(const QString &key) {
    const Colours chosen = coloursNamed(key);
    if (coloursKey(chosen) == colours()) {
        return;
    }
    store->setValue(paletteKey, coloursKey(chosen));
    useColours(chosen);
    emit coloursChanged();
}

QVariantList WindowSettings::colourChoices() const {
    QVariantList each;
    for (const Colours colours : everyColours) {
        each << QVariantMap{{QStringLiteral("key"), coloursKey(colours)},
                            {QStringLiteral("label"), coloursLabel(colours)}};
    }
    return each;
}

QString WindowSettings::coloursBeside(const QString &key, int by) {
    const auto at = std::find(everyColours.begin(), everyColours.end(), coloursNamed(key)) -
                    everyColours.begin();
    const auto to = std::clamp<std::ptrdiff_t>(at + by, 0, std::ssize(everyColours) - 1);
    return coloursKey(everyColours[static_cast<size_t>(to)]);
}

qreal WindowSettings::textSize(const QString &key) const {
    bool number = false;
    const qreal kept = store->value(key).toReal(&number);
    // Written so that a kept NaN, which compares false either way, is out of range too.
    if (!number || !(kept >= leastSize && kept <= mostSize)) {
        return platformSize();
    }
    return halfPoint(kept);
}

void WindowSettings::setTextSize(const QString &key, qreal points) {
    const qreal was = textSize(key);
    const qreal size = halfPoint(std::clamp(points, leastSize, mostSize));
    if (size == platformSize()) {
        store->remove(key);
    } else {
        store->setValue(key, size);
    }
    if (textSize(key) != was) {
        emit textSizesChanged();
    }
}

qreal WindowSettings::windowTextSize() const { return textSize(windowTextKey); }

qreal WindowSettings::listTextSize() const { return textSize(listTextKey); }

qreal WindowSettings::detailsTextSize() const { return textSize(detailsTextKey); }

int WindowSettings::leastHalfPoints() const { return qRound(leastSize * 2); }

int WindowSettings::mostHalfPoints() const { return qRound(mostSize * 2); }

void WindowSettings::setWindowTextSize(qreal points) { setTextSize(windowTextKey, points); }

void WindowSettings::setListTextSize(qreal points) { setTextSize(listTextKey, points); }

void WindowSettings::setDetailsTextSize(qreal points) { setTextSize(detailsTextKey, points); }

void WindowSettings::useSystemTextSizes() {
    bool any = false;
    for (const QString &key : {windowTextKey, listTextKey, detailsTextKey}) {
        any = any || store->contains(key);
        store->remove(key);
    }
    if (any) {
        emit textSizesChanged();
    }
}

QString WindowSettings::sizeWords(int halfPoints) {
    return QStringLiteral("%1 pt").arg(QString::number(halfPoints / 2.0));
}

int WindowSettings::widestSize(const QFont &font, int from, int to) {
    const QFontMetricsF metrics(font);
    int widest = from;
    qreal most = metrics.horizontalAdvance(sizeWords(from));
    for (int halfPoints = from + 1; halfPoints <= to; ++halfPoints) {
        const qreal wide = metrics.horizontalAdvance(sizeWords(halfPoints));
        if (wide > most) {
            most = wide;
            widest = halfPoints;
        }
    }
    return widest;
}

bool WindowSettings::noFindingsLast() const {
    // Not QVariant's toBool, which reads as true any text but "", "0" and "false", and an INI file
    // gives every value back as text: a value set by hand to anything but true leaves it off.
    return store->value(noFindingsLastKey).toString() == QLatin1String("true");
}

void WindowSettings::setNoFindingsLast(bool on) {
    if (on == noFindingsLast()) {
        return;
    }
    store->setValue(noFindingsLastKey, on);
    emit noFindingsLastChanged();
}

QString WindowSettings::rowStyle() const {
    return rowStyleNamed(store->value(rowStyleKey).toString());
}

void WindowSettings::setRowStyle(const QString &name) {
    const QString style = rowStyleNamed(name);
    if (style == rowStyle()) {
        return;
    }
    store->setValue(rowStyleKey, style);
    emit rowStyleChanged();
}

QString WindowSettings::layout() const { return layoutNamed(store->value(layoutKey).toString()); }

void WindowSettings::setLayout(const QString &name) {
    const QString chosen = layoutNamed(name);
    if (chosen == layout()) {
        return;
    }
    store->setValue(layoutKey, chosen);
    emit layoutChanged();
}

bool WindowSettings::videoFollows() const {
    // Not QVariant's toBool, which reads "" and "0" as false too: only the false this keeps turns
    // it off, so that a value set by hand to anything else leaves it on.
    return store->value(videoFollowsKey).toString() != QLatin1String("false");
}

void WindowSettings::setVideoFollows(bool on) {
    if (on == videoFollows()) {
        return;
    }
    store->setValue(videoFollowsKey, on);
    emit videoFollowsChanged();
}

bool WindowSettings::setStringKey(const QString &key, const QString &value) {
    if (value == store->value(key).toString()) {
        return false;
    }
    if (value.isEmpty()) {
        store->remove(key);
    } else {
        store->setValue(key, value);
    }
    return true;
}

QString WindowSettings::lastScanDir() const { return store->value(lastScanDirKey).toString(); }

void WindowSettings::setLastScanDir(const QString &dir) {
    if (setStringKey(lastScanDirKey, dir)) {
        emit lastScanDirChanged();
    }
}

QUrl WindowSettings::lastScanFolderUrl() const {
    if (std::optional<QUrl> url = existingDirUrl(lastScanDir())) {
        return *url;
    }
    return QUrl::fromLocalFile(QStandardPaths::writableLocation(QStandardPaths::HomeLocation));
}

QString WindowSettings::lastScanLlm() const {
    return store->value(lastScanLlmKey).toString().trimmed();
}

void WindowSettings::setLastScanLlm(const QString &llm) {
    if (setStringKey(lastScanLlmKey, llm.trimmed())) {
        emit scanPrefsChanged();
    }
}

QString WindowSettings::lastScanLangs() const {
    return store->value(lastScanLangsKey).toString().trimmed();
}

void WindowSettings::setLastScanLangs(const QString &langs) {
    if (setStringKey(lastScanLangsKey, langs.trimmed())) {
        emit scanPrefsChanged();
    }
}

bool WindowSettings::applyKeepBackup() const {
    return store->value(applyKeepBackupKey).toString() != QLatin1String("false");
}

void WindowSettings::setApplyKeepBackup(bool on) {
    if (on == applyKeepBackup()) {
        return;
    }
    store->setValue(applyKeepBackupKey, on);
    emit applyPrefsChanged();
}

bool WindowSettings::applyFullCheck() const {
    return store->value(applyFullCheckKey).toString() == QLatin1String("true");
}

void WindowSettings::setApplyFullCheck(bool on) {
    if (on == applyFullCheck()) {
        return;
    }
    store->setValue(applyFullCheckKey, on);
    emit applyPrefsChanged();
}

bool WindowSettings::applyKaraoke() const {
    return store->value(applyKaraokeKey).toString() == QLatin1String("true");
}

void WindowSettings::setApplyKaraoke(bool on) {
    if (on == applyKaraoke()) {
        return;
    }
    store->setValue(applyKaraokeKey, on);
    emit applyPrefsChanged();
}

QString WindowSettings::lastTracksDir() const { return store->value(lastTracksDirKey).toString(); }

void WindowSettings::setLastTracksDir(const QString &dir) {
    if (setStringKey(lastTracksDirKey, dir)) {
        emit lastTracksDirChanged();
    }
}

QUrl WindowSettings::lastTracksFolderUrl() const {
    if (std::optional<QUrl> url = existingDirUrl(lastTracksDir())) {
        return *url;
    }
    return lastScanFolderUrl();
}

QString WindowSettings::lastToolDir() const { return store->value(lastToolDirKey).toString(); }

void WindowSettings::setLastToolDir(const QString &dir) {
    if (setStringKey(lastToolDirKey, dir)) {
        emit lastToolDirChanged();
    }
}

QUrl WindowSettings::lastToolFolderUrl() const {
    if (std::optional<QUrl> url = existingDirUrl(lastToolDir())) {
        return *url;
    }
    return lastScanFolderUrl();
}

QString WindowSettings::lastExtractDir() const {
    return store->value(lastExtractDirKey).toString();
}

void WindowSettings::setLastExtractDir(const QString &dir) {
    if (setStringKey(lastExtractDirKey, dir)) {
        emit lastExtractDirChanged();
    }
}

QUrl WindowSettings::lastExtractFolderUrl(const QString &fallbackFile) const {
    if (std::optional<QUrl> url = existingDirUrl(lastExtractDir())) {
        return *url;
    }
    if (!fallbackFile.isEmpty() && QDir::isAbsolutePath(fallbackFile)) {
        if (std::optional<QUrl> url = existingDirUrl(QFileInfo(fallbackFile).absolutePath())) {
            return *url;
        }
    }
    return lastToolFolderUrl();
}

int WindowSettings::reportListWidth() const {
    bool ok = false;
    const int kept = store->value(reportListWidthKey).toInt(&ok);
    if (!ok) {
        return defaultReportListWidth;
    }
    return std::clamp(kept, minReportListWidth, maxReportListWidth);
}

void WindowSettings::setReportListWidth(int width) {
    const int clamped = std::clamp(width, minReportListWidth, maxReportListWidth);
    if (clamped == reportListWidth()) {
        return;
    }
    store->setValue(reportListWidthKey, clamped);
    emit reportListWidthChanged();
}
