#include "job_words.h"

#include "overloaded.h"
#include "words.h"

#include <QStringList>

#include <variant>

using namespace subcheck_ffi;

// Text that is not the window's (a label, a backend, an error) goes in with the last `arg`, or
// with the others in one, so that a `%1` in it is never taken for a place to fill.

namespace {

QString episodes(uint64_t n) {
    return counted(n, QStringLiteral("episode"), QStringLiteral("episodes"));
}

QString fixes(uint64_t n) { return counted(n, QStringLiteral("fix"), QStringLiteral("fixes")); }

QString findings(uint64_t n) {
    return counted(n, QStringLiteral("finding"), QStringLiteral("findings"));
}

QString applyStageWord(ApplyStage stage) {
    switch (stage) {
    case ApplyStage::kPlan:
        return QStringLiteral("plan");
    case ApplyStage::kRemux:
        return QStringLiteral("remux");
    case ApplyStage::kCheck:
        return QStringLiteral("check");
    case ApplyStage::kSwap:
        return QStringLiteral("swap");
    }
    return QStringLiteral("?");
}

QString checkingWord(const Checking &stage) {
    return std::visit(Overloaded{
                          [](const Checking::kQueued &) { return QStringLiteral("queued"); },
                          [](const Checking::kReading &) { return QStringLiteral("reading"); },
                          [](const Checking::kAsking &a) {
                              return QStringLiteral("asking %1/%2").arg(a.answered).arg(a.chunks);
                          },
                      },
                      stage.get_variant());
}

QString waitLine(const Wait &wait) {
    return std::visit(Overloaded{
                          [](const Wait::kKeyCommand &w) { return text(w.line); },
                          [](const Wait::kAsking &w) { return text(w.line); },
                          [](const Wait::kLoading &w) { return text(w.line); },
                      },
                      wait.get_variant());
}

QString markKindWord(MarkKind kind) {
    switch (kind) {
    case MarkKind::kByHand:
        return QStringLiteral("By hand");
    case MarkKind::kNotFound:
        return QStringLiteral("Not found");
    case MarkKind::kWouldApply:
        return QStringLiteral("Would apply");
    case MarkKind::kAlreadyApplied:
        return QStringLiteral("Already applied");
    case MarkKind::kWouldBeByHand:
        return QStringLiteral("Would be by hand");
    case MarkKind::kWouldNotBeFound:
        return QStringLiteral("Would not be found");
    case MarkKind::kFailed:
        return QStringLiteral("Failed");
    case MarkKind::kWouldFail:
        return QStringLiteral("Would fail");
    case MarkKind::kApplied:
        return QStringLiteral("Applied");
    }
    return QStringLiteral("?");
}

QString applyTitleNoun(ApplyKind kind) {
    switch (kind) {
    case ApplyKind::kApply:
        return QStringLiteral("Apply");
    case ApplyKind::kDryRun:
        return QStringLiteral("Preview");
    case ApplyKind::kTracksOnly:
        return QStringLiteral("Export");
    case ApplyKind::kCheck:
        return QStringLiteral("Check");
    }
    return QStringLiteral("Apply");
}

QString applyLowerNoun(ApplyKind kind) {
    switch (kind) {
    case ApplyKind::kApply:
        return QStringLiteral("apply");
    case ApplyKind::kDryRun:
        return QStringLiteral("preview");
    case ApplyKind::kTracksOnly:
        return QStringLiteral("export");
    case ApplyKind::kCheck:
        return QStringLiteral("check");
    }
    return QStringLiteral("apply");
}

QString applyVerb(ApplyKind kind) {
    switch (kind) {
    case ApplyKind::kApply:
        return QStringLiteral("Applying");
    case ApplyKind::kDryRun:
        return QStringLiteral("Previewing");
    case ApplyKind::kTracksOnly:
        return QStringLiteral("Exporting");
    case ApplyKind::kCheck:
        return QStringLiteral("Checking");
    }
    return QStringLiteral("Applying");
}

QString applySoFarWord(ApplyKind kind, uint64_t fixed) {
    switch (kind) {
    case ApplyKind::kApply:
        return QStringLiteral("%1 applied").arg(fixed);
    case ApplyKind::kDryRun:
        return QStringLiteral("%1 would apply").arg(fixed);
    case ApplyKind::kTracksOnly:
        return QStringLiteral("%1 exported").arg(fixed);
    case ApplyKind::kCheck:
        return QStringLiteral("%1 verified").arg(fixed);
    }
    return QStringLiteral("%1 applied").arg(fixed);
}

QString applyQuitBody(ApplyKind kind) {
    switch (kind) {
    case ApplyKind::kApply:
        return QStringLiteral(
            "The episode under way is left as it was; finished episodes stay applied.");
    case ApplyKind::kDryRun:
    case ApplyKind::kCheck:
        return QStringLiteral("Nothing has been written to any file.");
    case ApplyKind::kTracksOnly:
        return QStringLiteral(
            "Already exported tracks stay on disk; original files are untouched.");
    }
    return QStringLiteral(
        "The episode under way is left as it was; finished episodes stay applied.");
}

QString applyDoneHead(ApplyKind kind, const ApplySummary &summary) {
    switch (kind) {
    case ApplyKind::kApply:
        if (summary.fixed == 0 && summary.remuxed == 0) {
            return QStringLiteral("No fixes written");
        }
        return QStringLiteral("Applied %1 in %2")
            .arg(fixes(summary.fixed), episodes(summary.remuxed));
    case ApplyKind::kDryRun:
        return QStringLiteral("Preview: %1 would apply").arg(summary.fixed);
    case ApplyKind::kTracksOnly:
        return summary.fixed == 0 ? QStringLiteral("No tracks exported")
                                  : QStringLiteral("Exported %1").arg(fixes(summary.fixed));
    case ApplyKind::kCheck:
        return summary.fixed == 0 ? QStringLiteral("No fixes verified")
                                  : QStringLiteral("Verified %1").arg(fixes(summary.fixed));
    }
    return QStringLiteral("No fixes written");
}

void appendApplyCancelledProgress(QStringList &parts, ApplyKind kind, const ApplySummary &summary) {
    switch (kind) {
    case ApplyKind::kApply:
        if (summary.fixed > 0 || summary.remuxed > 0) {
            parts << QStringLiteral("Applied %1 in %2")
                         .arg(fixes(summary.fixed), episodes(summary.remuxed));
        }
        break;
    case ApplyKind::kDryRun:
        if (summary.fixed > 0) {
            parts << QStringLiteral("%1 would apply").arg(summary.fixed);
        }
        break;
    case ApplyKind::kTracksOnly:
        if (summary.fixed > 0) {
            parts << QStringLiteral("Exported %1").arg(fixes(summary.fixed));
        }
        break;
    case ApplyKind::kCheck:
        if (summary.fixed > 0) {
            parts << QStringLiteral("Verified %1").arg(fixes(summary.fixed));
        }
        break;
    }
}

void appendApplyOutcomes(QStringList &parts, const ApplySummary &summary) {
    if (summary.already > 0) {
        parts << QStringLiteral("%1 already applied").arg(summary.already);
    }
    if (summary.by_hand > 0) {
        parts << QStringLiteral("%1 by hand").arg(summary.by_hand);
    }
    if (summary.not_found > 0) {
        parts << QStringLiteral("%1 not found").arg(summary.not_found);
    }
    if (summary.failed > 0) {
        parts << QStringLiteral("%1 failed").arg(summary.failed);
    }
}

QString quitHeading(const Stopping &stopping) {
    return std::visit(
        Overloaded{
            [](const Stopping::kScan &s) {
                if (s.queued == 0) {
                    return QStringLiteral("A check is starting. Stop it and quit?");
                }
                QString line =
                    QStringLiteral("A check is on %1 of %2").arg(s.done).arg(episodes(s.queued));
                if (s.again > 0) {
                    line += QStringLiteral("; %1 more queued to check again").arg(s.again);
                }
                return QStringLiteral("%1. Stop it and quit?").arg(line);
            },
            [](const Stopping::kApply &a) {
                const QString noun = applyTitleNoun(a.kind);
                const QString count =
                    QStringLiteral("%1 of %2").arg(a.done).arg(episodes(a.queued));
                return std::visit(
                    Overloaded{
                        [&](const ApplyAt::kOn &on) {
                            return QStringLiteral("%1 is on %2 (%3), %4. Stop it and quit?")
                                .arg(noun, text(on.file), applyStageWord(on.stage), count);
                        },
                        [&](const ApplyAt::kBefore &before) {
                            return QStringLiteral("%1 is before %2, %3. Stop it and quit?")
                                .arg(noun, text(before.file), count);
                        },
                        [&](const ApplyAt::kFinishing &) {
                            return QStringLiteral("%1 is finishing, %2. Stop it and quit?")
                                .arg(noun, count);
                        },
                        [&](const ApplyAt::kStarting &) {
                            return QStringLiteral("%1 is starting. Stop it and quit?").arg(noun);
                        },
                    },
                    a.at.get_variant());
            },
        },
        stopping.get_variant());
}

QString quitBody(const Stopping &stopping) {
    return std::visit(
        Overloaded{
            [](const Stopping::kScan &) {
                return QStringLiteral(
                    "Any work already saved is kept; unfinished episodes are left as they were.");
            },
            [](const Stopping::kApply &a) { return applyQuitBody(a.kind); },
        },
        stopping.get_variant());
}

QString tokensWord(uint64_t n) {
    if (n < 1'000) {
        return QString::number(n);
    }
    uint64_t scale = 1'000'000'000;
    QLatin1Char unit('G');
    if (n < 999'500) {
        scale = 1'000;
        unit = QLatin1Char('k');
    } else if (n < 999'500'000) {
        scale = 1'000'000;
        unit = QLatin1Char('M');
    }
    // Split n into quotient + remainder so n * 100 never overflows uint64_t.
    const auto rounded = [n, scale](uint64_t ten) {
        return (n / scale) * ten + ((n % scale) * ten + scale / 2) / scale;
    };
    const uint64_t hundredths = rounded(100);
    if (hundredths < 1'000) {
        return QStringLiteral("%1.%2%3")
            .arg(hundredths / 100)
            .arg(hundredths % 100, 2, 10, QLatin1Char('0'))
            .arg(unit);
    }
    const uint64_t tenths = rounded(10);
    if (tenths < 1'000) {
        return QStringLiteral("%1.%2%3").arg(tenths / 10).arg(tenths % 10).arg(unit);
    }
    return QStringLiteral("%1%2").arg(rounded(1)).arg(unit);
}

qsizetype figureCount(const QString &s) {
    qsizetype i = 0;
    while (i < s.size() && (s[i] == QLatin1Char('0') || s[i] == QLatin1Char('.'))) {
        ++i;
    }
    return s.size() - i;
}

QString dollarsWord(double x) {
    if (x <= 0.0) {
        return QStringLiteral("$0.00");
    }
    QString shown;
    for (int decimals = 2; decimals <= 6; ++decimals) {
        shown = QString::number(x, 'f', decimals);
        if (figureCount(shown) >= 2) {
            break;
        }
    }
    if (figureCount(shown) == 0) {
        return QStringLiteral("<$0.000001");
    }
    return QStringLiteral("$%1").arg(shown);
}

} // namespace

QuestionWords questionWords(const Question &q) {
    return std::visit(
        Overloaded{
            [](const Question::kApply &a) {
                QStringList lines{
                    QStringLiteral("Originals are kept beside the modified files (.orig).")};
                if (a.applied == 1) {
                    lines << QStringLiteral("1 of these is already in its file.");
                } else if (a.applied > 1) {
                    lines
                        << QStringLiteral("%1 of these are already in their files.").arg(a.applied);
                }
                lines << QStringLiteral("You can keep reviewing while this runs.");
                return QuestionWords{
                    .kind = QStringLiteral("apply"),
                    .title = QStringLiteral("Apply Fixes"),
                    .heading =
                        QStringLiteral("Apply %1 to %2?").arg(fixes(a.fixes), episodes(a.files)),
                    .body = lines.join(QLatin1Char('\n')),
                    .acceptLabel = QStringLiteral("Apply Fixes"),
                    .cancelLabel = QStringLiteral("Cancel"),
                    .canPreview = true,
                };
            },
            [](const Question::kRecheck &r) {
                const QString body =
                    r.backend == "asr"
                        ? QStringLiteral("This runs ASR retiming again. "
                                         "You can keep reviewing while it runs.")
                        : QStringLiteral("This calls the language model, which can cost money. "
                                         "You can keep reviewing while it runs.");
                return QuestionWords{
                    .kind = QStringLiteral("recheck"),
                    .title = QStringLiteral("Check Episode Again"),
                    .heading = QStringLiteral("Check %1 again with %2?")
                                   .arg(text(r.label), text(r.backend)),
                    .body = body,
                    .acceptLabel = QStringLiteral("Check Again"),
                    .cancelLabel = QStringLiteral("Cancel"),
                    .canPreview = false,
                };
            },
            [](const Question::kQuit &quit) {
                return QuestionWords{
                    .kind = QStringLiteral("quit"),
                    .title = QStringLiteral("Stop and Quit"),
                    .heading = quitHeading(quit.stopping),
                    .body = quitBody(quit.stopping),
                    .acceptLabel = QStringLiteral("Stop and Quit"),
                    .cancelLabel = QStringLiteral("Keep Working"),
                    .canPreview = false,
                };
            },
        },
        q.get_variant());
}

QString jobSummary(const Job &job, const std::optional<Wait> &waiting) {
    return std::visit(
        Overloaded{
            [](const Job::kPreparingScan &p) {
                if (p.cancelling) {
                    return QStringLiteral("Canceling check…");
                }
                return std::visit(
                    Overloaded{
                        [](const PrepareStage::kStarting &) {
                            return QStringLiteral("Starting check…");
                        },
                        [](const PrepareStage::kScanningFolders &) {
                            return QStringLiteral("Scanning folders…");
                        },
                        [](const PrepareStage::kWaiting &w) { return waitLine(w.wait); },
                    },
                    p.stage.get_variant());
            },
            [](const Job::kPreparingApply &p) {
                return p.cancelling ? QStringLiteral("Canceling…")
                                    : QStringLiteral("Loading folder…");
            },
            [&waiting](const Job::kScanning &s) {
                if (s.cancelling) {
                    return s.queued > 1 ? QStringLiteral("Canceling check… · %1/%2")
                                              .arg(s.done)
                                              .arg(s.queued)
                                        : QStringLiteral("Canceling check…");
                }
                QStringList active;
                for (const UnderWay &u : s.under_way) {
                    active << QStringLiteral("%1 (%2)").arg(text(u.file), checkingWord(u.stage));
                }
                if (!waiting && s.queued == 0 && active.isEmpty() && s.findings == 0 &&
                    s.failed == 0) {
                    return QStringLiteral("Checking…");
                }
                QStringList parts;
                if (s.queued == 1 && !active.isEmpty()) {
                    parts << QStringLiteral("Checking %1").arg(active.join(QStringLiteral(", ")));
                } else {
                    parts << (s.queued == 0
                                  ? QStringLiteral("Checking…")
                                  : QStringLiteral("Checking %1/%2").arg(s.done).arg(s.queued));
                    if (!waiting && !active.isEmpty()) {
                        parts << active.join(QStringLiteral(", "));
                    }
                }
                if (waiting) {
                    parts << waitLine(*waiting);
                }
                parts << findings(s.findings);
                if (s.failed > 0) {
                    parts << QStringLiteral("%1 failed").arg(s.failed);
                }
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kScanDone &d) {
                if (d.summary.checked == 0) {
                    if (d.summary.failed == 0) {
                        return QStringLiteral("Check finished · 0 episodes");
                    }
                    return QStringLiteral("Check finished · %1 failed").arg(d.summary.failed);
                }
                QStringList parts{
                    QStringLiteral("Checked %1").arg(episodes(d.summary.checked)),
                    findings(d.summary.findings),
                };
                if (d.summary.failed > 0) {
                    parts << QStringLiteral("%1 failed").arg(d.summary.failed);
                }
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kScanCancelled &c) {
                QStringList parts{QStringLiteral("Check canceled")};
                if (c.summary.checked > 0) {
                    parts << QStringLiteral("Checked %1").arg(episodes(c.summary.checked));
                    parts << findings(c.summary.findings);
                }
                if (c.summary.failed > 0) {
                    parts << QStringLiteral("%1 failed").arg(c.summary.failed);
                }
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kScanFailed &f) {
                return QStringLiteral("Check failed: %1").arg(text(f.error));
            },
            [](const Job::kApplying &a) {
                if (a.cancelling) {
                    const QString noun = applyLowerNoun(a.kind);
                    return a.queued > 0 ? QStringLiteral("Canceling %1… · %2/%3")
                                              .arg(noun)
                                              .arg(a.done)
                                              .arg(a.queued)
                                        : QStringLiteral("Canceling %1…").arg(noun);
                }
                const QString verb = applyVerb(a.kind);
                QStringList parts;
                if (std::holds_alternative<ApplyAt::kStarting>(a.at.get_variant()) &&
                    a.queued == 0) {
                    parts << QStringLiteral("%1…").arg(verb);
                } else {
                    parts << QStringLiteral("%1 %2/%3").arg(verb).arg(a.done).arg(a.queued);
                    std::visit(Overloaded{
                                   [&](const ApplyAt::kOn &on) {
                                       parts << QStringLiteral("%1 (%2)").arg(
                                           text(on.file), applyStageWord(on.stage));
                                   },
                                   [&](const ApplyAt::kBefore &before) {
                                       parts << QStringLiteral("before %1").arg(text(before.file));
                                   },
                                   [&](const ApplyAt::kFinishing &) {
                                       parts << QStringLiteral("finishing");
                                   },
                                   [&](const ApplyAt::kStarting &) {
                                       parts << QStringLiteral("starting");
                                   },
                               },
                               a.at.get_variant());
                }
                if (a.so_far.fixed > 0) {
                    parts << applySoFarWord(a.kind, a.so_far.fixed);
                }
                appendApplyOutcomes(parts, a.so_far);
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kApplyDone &d) {
                QStringList parts{applyDoneHead(d.kind, d.summary)};
                appendApplyOutcomes(parts, d.summary);
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kApplyCancelled &c) {
                QStringList parts{QStringLiteral("%1 canceled").arg(applyTitleNoun(c.kind))};
                appendApplyCancelledProgress(parts, c.kind, c.summary);
                appendApplyOutcomes(parts, c.summary);
                return parts.join(QStringLiteral(" · "));
            },
            [](const Job::kApplyFailed &f) {
                return QStringLiteral("%1 failed: %2").arg(applyTitleNoun(f.kind), text(f.error));
            },
        },
        job.get_variant());
}

QString entryMarksText(const std::vector<MarkCount> &marks, uint64_t shown) {
    if (marks.empty()) {
        return {};
    }
    if (marks.size() == 1 && marks[0].findings == shown) {
        return markKindWord(marks[0].kind);
    }
    QStringList parts;
    for (const MarkCount &m : marks) {
        parts << QStringLiteral("%1 %2").arg(markKindWord(m.kind)).arg(m.findings);
    }
    return parts.join(QStringLiteral(" · "));
}

QStringList spentLines(const Spent &spent) {
    if (spent.calls == 0) {
        return {};
    }
    QStringList lines;
    const QString calls = counted(spent.calls, QStringLiteral("call"), QStringLiteral("calls"));
    if (spent.unreported == 0) {
        lines << calls;
    } else if (spent.unreported == spent.calls) {
        lines << QStringLiteral("%1 (none reported usage)").arg(calls);
    } else {
        lines << QStringLiteral("%1 (%2 reported no usage)").arg(calls).arg(spent.unreported);
    }
    if (spent.calls > spent.unreported) {
        lines << QStringLiteral("%1 in / %2 out tokens")
                     .arg(tokensWord(spent.input_tokens), tokensWord(spent.output_tokens));
    }
    if (spent.priced > 0) {
        const QString floor = spent.priced < spent.calls ? QStringLiteral("at least ") : QString();
        lines << QStringLiteral("%1%2 at API prices").arg(floor, dollarsWord(spent.cost_usd));
    }
    return lines;
}
