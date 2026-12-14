// What the window asked of review, each action as one line, and a bridge that keeps each line as
// it sends the action on, or holds the action back from review: so that a test of a key, a menu
// item or a click checks the action it sends, not only what review then did.
#pragma once

#include "overloaded.h"
#include "session_bridge.h"

#include <QString>
#include <QStringList>

#include <utility>
#include <variant>

inline QString told(const subcheck_ffi::Filter filter) {
    using subcheck_ffi::Filter;
    switch (filter) {
    case Filter::kAll:
        return QStringLiteral("All");
    case Filter::kPending:
        return QStringLiteral("Pending");
    case Filter::kAccepted:
        return QStringLiteral("Accepted");
    case Filter::kRejected:
        return QStringLiteral("Rejected");
    }
    return QStringLiteral("?");
}

inline QString told(const subcheck_ffi::Action &action) {
    using namespace subcheck_ffi;
    const auto q = [](const std::string &s) { return QString::fromStdString(s); };
    const auto keyText = [](const QString &verb, const EntryKey &key) {
        if (const auto *row = std::get_if<EntryKey::kRow>(&key.get_variant())) {
            QStringList ids;
            for (uint64_t id : row->v1) {
                ids << QString::number(id);
            }
            return QStringLiteral("%1 row %2").arg(verb, ids.join(QLatin1Char(',')));
        }
        return QStringLiteral("%1 member %2")
            .arg(verb)
            .arg(std::get<EntryKey::kMember>(key.get_variant()).v1);
    };
    return std::visit(
        Overloaded{
            [](const Action::kQuit &) { return QStringLiteral("Quit"); },
            [](const Action::kInterrupt &) { return QStringLiteral("Interrupt"); },
            [&](const Action::kSelect &a) { return keyText(QStringLiteral("Select"), a.key); },
            [](const Action::kMove &a) { return QStringLiteral("Move %1").arg(a.by); },
            [](const Action::kToggle &) { return QStringLiteral("Toggle"); },
            [&](const Action::kToggleEntry &a) {
                return keyText(QStringLiteral("ToggleEntry"), a.key);
            },
            [&](const Action::kFind &a) {
                return (a.back ? QStringLiteral("Find back ") : QStringLiteral("Find ")) +
                       q(a.query);
            },
            [](const Action::kSetFilter &a) {
                return QStringLiteral("SetFilter %1").arg(told(a.filter));
            },
            [](const Action::kNextFile &) { return QStringLiteral("NextFile"); },
            [](const Action::kPreviousFile &) { return QStringLiteral("PreviousFile"); },
            [](const Action::kAccept &) { return QStringLiteral("Accept"); },
            [](const Action::kReject &) { return QStringLiteral("Reject"); },
            [](const Action::kClear &) { return QStringLiteral("Clear"); },
            [](const Action::kUndo &) { return QStringLiteral("Undo"); },
            [](const Action::kEdit &) { return QStringLiteral("Edit"); },
            [&](const Action::kReword &a) { return QStringLiteral("Reword ") + q(a.wording); },
            [](const Action::kCancelEdit &) { return QStringLiteral("CancelEdit"); },
            [](const Action::kPreviewLineBreak &) { return QStringLiteral("PreviewLineBreak"); },
            [](const Action::kUseLineBreak &a) {
                return QStringLiteral("UseLineBreak %1").arg(a.preview);
            },
            [](const Action::kCancelLineBreak &a) {
                return QStringLiteral("CancelLineBreak %1").arg(a.preview);
            },
            [](const Action::kShowPane &a) {
                return a.pane == Pane::kFiles ? QStringLiteral("ShowPane Files")
                                              : QStringLiteral("ShowPane Findings");
            },
            [](const Action::kSwitchView &) { return QStringLiteral("SwitchView"); },
            [&](const Action::kOpenView &a) {
                QStringList words;
                for (const std::string &word : a.selector) {
                    words << q(word);
                }
                return QStringLiteral("OpenView ") + words.join(QLatin1Char(' '));
            },
            [&](const Action::kOpenFolder &a) {
                return QStringLiteral("OpenFolder ") + q(a.folder);
            },
            [](const Action::kApply &a) {
                return a.dry_run ? QStringLiteral("Apply dry") : QStringLiteral("Apply");
            },
            [&](const Action::kRunApply &a) {
                const QString target = std::visit(
                    Overloaded{
                        [](const ApplyTarget::kCurrent &) { return QStringLiteral("current"); },
                        [&](const ApplyTarget::kFolder &f) {
                            return QStringLiteral("folder=%1").arg(q(f.path));
                        },
                        [&](const ApplyTarget::kPaths &p) {
                            QStringList paths;
                            for (const std::string &path : p.paths) {
                                paths << q(path);
                            }
                            return QStringLiteral("paths=[%1]")
                                .arg(paths.join(QStringLiteral(", ")));
                        },
                    },
                    a.request.target.get_variant());
                const QString mode = std::visit(
                    Overloaded{
                        [](const ApplyMode::kApply &m) {
                            return QStringLiteral("apply backup=%1 full=%2")
                                .arg(m.backup ? QStringLiteral("true") : QStringLiteral("false"),
                                     m.full ? QStringLiteral("true") : QStringLiteral("false"));
                        },
                        [](const ApplyMode::kDryRun &) { return QStringLiteral("dryRun"); },
                        [&](const ApplyMode::kTracksOnly &t) {
                            return QStringLiteral("tracksOnly dir=%1").arg(q(t.dir));
                        },
                        [](const ApplyMode::kCheck &m) {
                            return QStringLiteral("check full=%1")
                                .arg(m.full ? QStringLiteral("true") : QStringLiteral("false"));
                        },
                    },
                    a.request.mode.get_variant());
                QString words = QStringLiteral("RunApply target=%1 mode=%2").arg(target, mode);
                if (a.request.karaoke) {
                    words += QStringLiteral(" karaoke");
                }
                return words;
            },
            [&](const Action::kStartScan &a) {
                QStringList paths;
                for (const std::string &path : a.request.paths) {
                    paths << q(path);
                }
                QStringList langs;
                for (const std::string &lang : a.request.langs) {
                    langs << q(lang);
                }
                QString words =
                    QStringLiteral("StartScan paths=[%1] llm=%2 langs=[%3]")
                        .arg(paths.join(QStringLiteral(", ")),
                             a.request.llm ? q(*a.request.llm) : QStringLiteral("<default>"),
                             langs.join(QStringLiteral(", ")));
                if (a.request.force) {
                    words += QStringLiteral(" force");
                }
                if (a.request.asr_enabled) {
                    words += QStringLiteral(" asr");
                }
                if (a.request.asr_only) {
                    words += QStringLiteral(" asr_only");
                }
                return words;
            },
            [](const Action::kCancelJob &) { return QStringLiteral("CancelJob"); },
            [](const Action::kPlay &) { return QStringLiteral("Play"); },
            [](const Action::kPlayRetimeCue &a) {
                return QStringLiteral("PlayRetimeCue %1").arg(a.cue_index);
            },
            [](const Action::kToggleRetimeSkip &a) {
                return QStringLiteral("ToggleRetimeSkip %1").arg(a.cue_index);
            },
            [](const Action::kSetFollowing &a) {
                return a.on ? QStringLiteral("SetFollowing on")
                            : QStringLiteral("SetFollowing off");
            },
            [](const Action::kToggleFollowing &) { return QStringLiteral("ToggleFollowing"); },
            [](const Action::kWake &) { return QStringLiteral("Wake"); },
            [](const Action::kClosePlayer &) { return QStringLiteral("ClosePlayer"); },
            [](const Action::kPlayPause &a) {
                QString words = QStringLiteral("PlayPause");
                if (a.shows_play) {
                    words += *a.shows_play ? QStringLiteral(" Play") : QStringLiteral(" Pause");
                }
                if (!a.may_open) {
                    words += QStringLiteral(", may not open");
                }
                return words;
            },
            [](const Action::kPlayback &a) {
                return std::visit(
                    Overloaded{
                        [](const Playback::kPause &) { return QStringLiteral("Playback Pause"); },
                        [](const Playback::kSeek &s) {
                            return QStringLiteral("Playback Seek %1").arg(s.v1);
                        },
                        [](const Playback::kNextFrame &) {
                            return QStringLiteral("Playback NextFrame");
                        },
                        [](const Playback::kPreviousFrame &) {
                            return QStringLiteral("Playback PreviousFrame");
                        },
                        [](const Playback::kSetAudio &audio) {
                            return QStringLiteral("Playback SetAudio %1").arg(audio.aid);
                        },
                    },
                    a.playback.get_variant());
            },
            [](const Action::kAnswer &a) {
                return a.yes ? QStringLiteral("Answer yes") : QStringLiteral("Answer no");
            },
            [&](const Action::kSelectFile &a) { return QStringLiteral("SelectFile ") + q(a.path); },
            [](const Action::kShowFileFindings &) { return QStringLiteral("ShowFileFindings"); },
            [](const Action::kRecheck &) { return QStringLiteral("Recheck"); },
            [&](const Action::kRecheckFile &a) {
                return QStringLiteral("RecheckFile ") + q(a.path);
            },
            [](const Action::kDismiss &) { return QStringLiteral("Dismiss"); },
        },
        action.get_variant());
}

// A bridge that keeps, in `sent`, each action it sends to review; and, in `revealed`, each file it
// is asked to show in the file manager, which no test asks a real one to show.
class Telling : public SessionBridge {
public:
    using SessionBridge::reviewBusy;
    using SessionBridge::SessionBridge;

    QStringList sent;
    QStringList revealed;

    void send(subcheck_ffi::Action action) override {
        sent << told(action);
        SessionBridge::send(std::move(action));
    }

protected:
    void reveal(const QString &file) override { revealed << file; }
};

// A bridge that, once `holding`, keeps each action from review as it tells it, counted as sent: a
// test then stands in for review's answers, each at the moment it chooses, with the count review
// would give it, or leaves the actions unanswered, as a review busy with a job would.
class Holding : public Telling {
public:
    using Telling::Telling;

    bool holding = false;

    void send(subcheck_ffi::Action action) override {
        if (holding) {
            sent << told(action);
            ++asked;
            return;
        }
        Telling::send(std::move(action));
    }
};
