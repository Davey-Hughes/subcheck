use std::ops::Range;

use super::patch::per_letter;
use crate::{subs::Kind, text};

// Hard spaces are visible even at a row boundary.
const ROW_PADDING: [char; 2] = [' ', '\t'];

pub(super) struct EventLayout {
    pub(super) source_rows: Vec<String>,
    pub(super) result_rows: Vec<String>,
    pub(super) patched: String,
}

pub(super) fn infer(raw: &str, original: &str, wording: &str) -> Result<EventLayout, String> {
    let literal = literal_spans(raw)?;
    if literal.iter().any(|span| raw[span.clone()].contains(r"\n"))
        || text::tags(raw, Kind::Ass).into_iter().any(unsupported_tag)
        || per_letter(raw, Kind::Ass)
    {
        return Err("ASS text uses soft breaks, drawing, karaoke or per-letter formatting".into());
    }

    let mapped = text::cleaned(raw, Kind::Ass);
    if mapped.text != original {
        return Err("ASS event does not match the original wording".into());
    }

    let no_splice = || "no safe ASS line-break splice matches the wording".to_string();
    let ambiguous = || "more than one ASS line-break splice matches the wording".to_string();
    // Omitting one ASCII space fixes the length of the retained cleaned prefix for every cut.
    let retained = mapped.text.get(..wording.len() + 1).ok_or_else(no_splice)?;
    if retained.ends_with(' ')
        || !matches!(
            mapped.text.as_bytes().get(retained.len()),
            None | Some(b' ')
        )
    {
        return Err(no_splice());
    }
    let kept_chars = retained.chars().count();
    let mut joins = retained
        .char_indices()
        .zip(&mapped.spans)
        .filter(|&((at, c), span)| {
            c == ' '
                && &raw[span.clone()] == r"\N"
                && raw[..span.start].ends_with(char::is_alphabetic)
                && raw[span.end..].starts_with(char::is_alphabetic)
                && wording.strip_prefix(&retained[..at]) == Some(&retained[at + 1..])
        })
        .map(|(_, span)| span.start);
    let join = joins.next().ok_or_else(no_splice)?;
    if joins.next().is_some() {
        return Err(ambiguous());
    }

    // Collapsed whitespace can hide several distinct raw row boundaries at the same clean cut.
    let last_glyph_end = mapped.spans[kept_chars - 1].end;
    let next_glyph_start = mapped
        .spans
        .get(kept_chars + 1)
        .map_or(raw.len(), |span| span.start);
    let cuts = literal
        .iter()
        .rev()
        .flat_map(|span| {
            raw[span.clone()]
                .rmatch_indices(r"\N")
                .map(|(at, _)| span.start + at)
        })
        .filter(|at| (last_glyph_end..next_glyph_start).contains(at))
        // An earlier cut would also consume anything unsafe in a later cut.
        .take_while(|&at| {
            raw[at..]
                .split(r"\N")
                .all(|row| !row.contains(['{', '}', '\\']))
        })
        .map(|at| raw[..at].trim_end_matches(ROW_PADDING).len());
    let mut cuts = (kept_chars == mapped.spans.len())
        .then_some(raw.len())
        .into_iter()
        .chain(cuts);
    let cut = cuts.next().ok_or_else(no_splice)?;
    if cuts.next().is_some() {
        return Err(ambiguous());
    }

    let patched = format!("{}-{}", &raw[..join], &raw[join..cut]);
    Ok(EventLayout {
        source_rows: visible_rows(raw, &literal),
        result_rows: visible_rows(&patched, &literal_spans(&patched)?),
        patched,
    })
}

fn unsupported_tag(tag: &str) -> bool {
    let tag = tag.trim_start();
    let name_end = tag.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (name, argument) = tag.split_at(name_end);
    let digits = argument.bytes().take_while(u8::is_ascii_digit).count();
    let numeric_tag = &tag[..name_end + digits];
    text::is_drawing(numeric_tag)
        || text::is_karaoke(numeric_tag)
        || matches!(name, "kt" | "Kt")
        || (digits == 0 && matches!(name, "k" | "K" | "kf" | "ko" | "Kf" | "Ko"))
        // Reject noncanonical drawing arguments too unless they only turn drawing mode off.
        || (name == "p" && (digits == 0 || !argument[digits..].trim().is_empty()))
}

fn literal_spans(raw: &str) -> Result<Vec<Range<usize>>, String> {
    let mut spans = Vec::new();
    let mut from = 0;
    let mut in_override = false;
    for (at, brace) in raw.match_indices(['{', '}']) {
        let opening = brace == "{";
        if opening == in_override {
            return Err("malformed ASS override braces".into());
        }
        if opening {
            spans.push(from..at);
        } else {
            from = at + 1;
        }
        in_override = opening;
    }
    if in_override {
        return Err("malformed ASS override braces".into());
    }
    spans.push(from..raw.len());
    Ok(spans)
}

fn visible_rows(raw: &str, literal: &[Range<usize>]) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    for span in literal {
        let visible = raw[span.clone()].replace(r"\h", "\u{a0}");
        for (index, piece) in visible.split(r"\N").enumerate() {
            if index != 0 {
                rows.push(std::mem::take(&mut row));
            }
            row.push_str(piece);
        }
    }
    rows.push(row);
    let last = rows.len() - 1;
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let left = if index == 0 {
                &row
            } else {
                row.trim_start_matches(ROW_PADDING)
            };
            let padded = if index == last {
                left
            } else {
                left.trim_end_matches(ROW_PADDING)
            };
            padded.to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::infer;

    const E07: &str = r"{\move(121,70,131,70,0,40)}Grape\Nfruit \Nwater";

    #[test]
    fn ass_line_break_infers_e07() {
        let layout = infer(E07, "Grape fruit water", "Grapefruit").unwrap();
        assert_eq!(layout.source_rows, ["Grape", "fruit", "water"]);
        assert_eq!(layout.result_rows, ["Grape-", "fruit"]);
        assert_eq!(layout.patched, r"{\move(121,70,131,70,0,40)}Grape-\Nfruit");
    }

    #[test]
    fn ass_line_break_keeps_other_rows() {
        let layout = infer(
            r"{\pos(2,3)}Label\NGräpe\Nfruit\NStill here",
            "Label Gräpe fruit Still here",
            "Label Gräpefruit Still here",
        )
        .unwrap();
        assert_eq!(
            layout.patched,
            r"{\pos(2,3)}Label\NGräpe-\Nfruit\NStill here"
        );
    }

    #[test]
    fn ass_line_break_displays_blank_rows_and_interior_spaces() {
        let layout = infer(
            r"{label \N}{\i1}Look  here{\i0} \N\N Grape\Nfruit  \N water\N melon",
            "Look here Grape fruit water melon",
            "Look here Grapefruit",
        )
        .unwrap();
        assert_eq!(
            layout.source_rows,
            ["Look  here", "", "Grape", "fruit", "water", "melon"]
        );
        assert_eq!(layout.result_rows, ["Look  here", "", "Grape-", "fruit"]);
        assert_eq!(
            layout.patched,
            r"{label \N}{\i1}Look  here{\i0} \N\N Grape-\Nfruit"
        );
    }

    #[test]
    fn ass_line_break_keeps_hard_spaces_in_retained_rows() {
        let layout = infer(
            r"Look\hhere\N\hGrape\Nfruit",
            "Look here Grape fruit",
            "Look here Grapefruit",
        )
        .unwrap();
        assert_eq!(
            layout.source_rows,
            ["Look\u{a0}here", "\u{a0}Grape", "fruit"]
        );
        assert_eq!(
            layout.result_rows,
            ["Look\u{a0}here", "\u{a0}Grape-", "fruit"]
        );
        assert_eq!(layout.patched, r"Look\hhere\N\hGrape-\Nfruit");
    }

    #[test]
    fn ass_line_break_keeps_literal_nonbreaking_space_at_suffix_cut() {
        let layout = infer(
            "Grape\\Nfruit\u{a0}\\Nwater",
            "Grape fruit water",
            "Grapefruit",
        )
        .unwrap();
        assert_eq!(layout.patched, "Grape-\\Nfruit\u{a0}");
        assert_eq!(layout.source_rows, ["Grape", "fruit\u{a0}", "water"]);
        assert_eq!(layout.result_rows, ["Grape-", "fruit\u{a0}"]);
    }

    #[test]
    fn ass_line_break_refuses_unsafe_splices() {
        for (raw, original, wording) in [
            (
                r"{\move(121,70,131,70,0,40)}Grape \Nfruit \Nwater",
                "Grape fruit water",
                "Grapefruit",
            ),
            (
                r"{\move(121,70,131,70,0,40)}Grape\N fruit \Nwater",
                "Grape fruit water",
                "Grapefruit",
            ),
            (
                r"Grape{\i1}\Nfruit \Nwater",
                "Grape fruit water",
                "Grapefruit",
            ),
            (
                r"Grape\N{\i1}fruit \Nwater",
                "Grape fruit water",
                "Grapefruit",
            ),
            (
                r"Grape\Nfruit \N{\i1}water",
                "Grape fruit water",
                "Grapefruit",
            ),
            (
                r"Grape\Nfruit \Nwa\hter",
                "Grape fruit wa ter",
                "Grapefruit",
            ),
            (
                r"Grape\Nfruit \Nwa\qter",
                r"Grape fruit wa\qter",
                "Grapefruit",
            ),
            (r"Grape\Nfruit \N\Nwater", "Grape fruit water", "Grapefruit"),
            (r"Grape\Nfruit\N", "Grape fruit", "Grapefruit"),
            (
                r"Look\nhere\NGrape\Nfruit",
                "Look here Grape fruit",
                "Look here Grapefruit",
            ),
            (
                r"Grape\Nfruit \Nwa\nter",
                "Grape fruit wa ter",
                "Grapefruit",
            ),
            (r"{\p1}Grape\Nfruit", "Grape fruit", "Grapefruit"),
            (r"{\kt20}Grape\Nfruit", "Grape fruit", "Grapefruit"),
            (r"{\kf20}Grape\Nfruit", "Grape fruit", "Grapefruit"),
            (
                r"{\fax0.1}G{\fax0.2}r{\fax0.3}a{\fax0.4}p{\fax0.5}e\Nfruit",
                "Grape fruit",
                "Grapefruit",
            ),
            (r"Grape\Nfruit{", "Grape fruit{", "Grapefruit{"),
            (r"Grape\Nfruit}", "Grape fruit}", "Grapefruit}"),
            (r"{{\i1}}Grape\Nfruit", "}Grape fruit", "}Grapefruit"),
            (E07, "Grape fruit water", "Grapefruits"),
            (E07, "Different text", "Grapefruit"),
        ] {
            assert!(infer(raw, original, wording).is_err(), "{raw:?}");
        }
    }
}
