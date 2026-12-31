// The window's own words for confirmation questions, job progress/outcomes, and row marks.
#pragma once

#include "subcheck_ffi.hpp"

#include <QString>
#include <QStringList>

#include <cstdint>
#include <optional>
#include <vector>

// Words and button labels for a confirmation dialog (`Question`).
struct QuestionWords {
    QString kind;
    QString title;
    QString heading;
    QString body;
    QString acceptLabel;
    QString cancelLabel;
    bool canPreview = false;
};

// `q` in the window's words: kind key, title, bold heading, body lines, button labels, and whether
// a preview action is offered.
QuestionWords questionWords(const subcheck_ffi::Question &q);

// `job` in the window's words, for the toolbar subtitle while a job runs or after it finishes.
// `waiting`, what a running scan waits on, comes after how far it is, which stays: one call can
// wait for minutes while the others go on. It takes the place of a count's files, to keep the line
// short.
QString jobSummary(const subcheck_ffi::Job &job,
                   const std::optional<subcheck_ffi::Wait> &waiting = std::nullopt);

// `spent` formatted as lines (calls, token counts, API price estimate); empty when `calls == 0`.
QStringList spentLines(const subcheck_ffi::Spent &spent);

// An entry's marks as a findings row shows them, over the `shown` findings it stands for: the
// mark alone when all of them share it, else each with its count; empty when none has a mark.
QString entryMarksText(const std::vector<subcheck_ffi::MarkCount> &marks, uint64_t shown);
