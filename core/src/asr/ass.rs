//! Multi-stage ASS/SSA dialogue isolation filtering out typesetting, karaoke, and non-dialogue styles.

use std::collections::{BTreeSet, HashMap};

use crate::blocks::Block;
use crate::subs::{self, Kind};
use crate::text;

use super::{AsrOutput, CueInput, PlaceConfig, place};

/// Minimum parsed non-empty events in a style before checking for single-token karaoke debris.
const FRAGMENT_STYLE_MIN_LINES: usize = 10;

/// Minimum cues in a secondary style before Stage 3 can drop it for low ASR match.
const STAGE3_MIN_SECONDARY_CUES: usize = 5;

/// Secondary styles with strictly less than this percentage of matched ASR words are dropped.
const STAGE3_MAX_SECONDARY_MATCH_PCT: usize = 25;

const EXCLUDED_STYLE_TOKENS: &[&str] = &[
    "sign", "signs", "title", "titles", "caption", "captions", "op", "ed", "song", "songs",
    "lyric", "lyrics", "romaji", "kanji", "karaoke", "credit", "credits", "eyecatch", "banner",
    "screen", "note", "notes", "next",
];

/// One ASS/SSA dialogue block kept by Stages 1–2 for ASR alignment and placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssCandidate {
    pub block: usize,
    pub style: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Output of Stages 1–2 ASS/SSA filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredAss {
    pub candidates: Vec<AssCandidate>,
    pub untouched_blocks: usize,
}

fn push_style_token(raw: &str, out: &mut Vec<String>) {
    let lower = raw.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches(|c: char| c.is_ascii_digit());
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
}

fn style_tokens(style: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for run in style.split(|c: char| !c.is_ascii_alphanumeric()) {
        if run.is_empty() {
            continue;
        }
        let bytes = run.as_bytes();
        let mut start = 0;
        for i in 1..bytes.len() {
            let prev = bytes[i - 1];
            let curr = bytes[i];
            let next = bytes.get(i + 1).copied();
            let split = (!prev.is_ascii_uppercase() && curr.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && curr.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if split {
                push_style_token(&run[start..i], &mut tokens);
                start = i;
            }
        }
        push_style_token(&run[start..], &mut tokens);
    }
    tokens
}

fn is_excluded_style(style: &str) -> bool {
    style_tokens(style)
        .iter()
        .any(|tok| EXCLUDED_STYLE_TOKENS.contains(&tok.as_str()))
}

fn has_excluded_tag(raw_text: &str, kind: Kind) -> bool {
    text::tags(raw_text, kind)
        .into_iter()
        .any(|tag| tag.starts_with("pos(") || tag.starts_with("move(") || tag.starts_with("org("))
}

/// Filter an ASS/SSA track's blocks through Stage 1 (structural/tag/fragment-karaoke) and
/// Stage 2 (style-name tokens), returning kept dialogue candidates sorted by `(start_ms, block)`.
pub fn filter_stage12(
    track_id: usize,
    kind: Kind,
    blocks: &[Block],
    scale: u64,
    default_duration: Option<u64>,
) -> FilteredAss {
    struct ParsedBlock<'a> {
        block: usize,
        raw_text: &'a str,
        event: text::Event,
    }

    let mut parsed = Vec::with_capacity(blocks.len());
    let mut style_counts: HashMap<String, (usize, usize)> = HashMap::new();

    for (block_idx, block) in blocks.iter().enumerate() {
        let Ok(payload) = std::str::from_utf8(subs::c_bytes(&block.payload)) else {
            continue;
        };
        let Some(at) = text::text_field(kind, payload) else {
            continue;
        };
        let Some(ev) = text::event(track_id, kind, block, scale, default_duration) else {
            continue;
        };
        let raw_text = &payload[at..];
        // Tally fragment styles only on blocks surviving Stage 1 tag/karaoke/pos and Stage 2
        // style-token checks so positioned/karaoke signs in `Default` never wipe dialogue.
        if ev.pos.is_some()
            || ev.karaoke
            || has_excluded_tag(raw_text, kind)
            || is_excluded_style(&ev.style)
        {
            continue;
        }
        if !ev.text.is_empty() {
            let (total, single) = style_counts.entry(ev.style.clone()).or_default();
            *total += 1;
            *single += usize::from(!ev.text.contains(' '));
        }
        parsed.push(ParsedBlock {
            block: block_idx,
            raw_text,
            event: ev,
        });
    }

    let fragment_styles: BTreeSet<String> = style_counts
        .into_iter()
        .filter(|(_, (total, single))| {
            *total >= FRAGMENT_STYLE_MIN_LINES && *single * 10 >= *total * 9
        })
        .map(|(style, _)| style)
        .collect();

    let mut candidates: Vec<AssCandidate> = parsed
        .into_iter()
        .filter(|p| !fragment_styles.contains(&p.event.style))
        .map(|p| AssCandidate {
            block: p.block,
            style: p.event.style,
            start_ms: p.event.start_ms,
            end_ms: p.event.end_ms,
            text: p.raw_text.to_string(),
        })
        .collect();

    candidates.sort_by_key(|c| (c.start_ms, c.block));
    let untouched_blocks = blocks.len() - candidates.len();
    FilteredAss {
        candidates,
        untouched_blocks,
    }
}

/// Stage 3 per-style ASR word-match gate: return secondary styles to exclude when a primary
/// dialogue style qualifies (`>= cfg.min_match_percent` and combined `>= cfg.min_matched_words`)
/// and a secondary style has `cue_count >= 5` with `< 25%` word match.
pub fn filter_stage3_styles(
    candidates: &[AssCandidate],
    asr: &AsrOutput,
    cfg: &PlaceConfig,
) -> BTreeSet<String> {
    let distinct_styles: BTreeSet<&str> = candidates.iter().map(|c| c.style.as_str()).collect();
    if distinct_styles.len() < 2 {
        return BTreeSet::new();
    }

    let cues: Vec<CueInput> = candidates
        .iter()
        .enumerate()
        .map(|(index, c)| CueInput {
            index,
            start_ms: c.start_ms,
            end_ms: c.end_ms,
            text: c.text.clone(),
        })
        .collect();
    let counts = place::align_cue_word_counts(&cues, asr, cfg);

    let mut per_style: HashMap<&str, (usize, usize, usize)> = HashMap::new();
    for (c, (total, matched)) in candidates.iter().zip(counts) {
        let entry = per_style.entry(c.style.as_str()).or_default();
        entry.0 += 1;
        entry.1 += total;
        entry.2 += matched;
    }

    let min_match_pct = usize::from(cfg.min_match_percent);
    let primary_matched_words: usize = per_style
        .values()
        .filter(|&&(_, total, matched)| total > 0 && matched * 100 >= total * min_match_pct)
        .map(|&(_, _, matched)| matched)
        .sum();
    if primary_matched_words < cfg.min_matched_words {
        return BTreeSet::new();
    }

    per_style
        .into_iter()
        .filter(|&(_, (cue_count, total, matched))| {
            cue_count >= STAGE3_MIN_SECONDARY_CUES
                && total > 0
                && matched * 100 < total * STAGE3_MAX_SECONDARY_MATCH_PCT
        })
        .map(|(style, _)| style.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::AsrWord;

    const SCALE_NS: u64 = 1_000_000;

    fn ass_block(read_order: u32, start_ms: i64, dur_ms: u64, style: &str, text: &str) -> Block {
        Block {
            track: 1,
            position: 0,
            timestamp: start_ms,
            duration: Some(dur_ms),
            payload: format!("{read_order},0,{style},,0,0,0,,{text}").into_bytes(),
        }
    }

    fn raw_block(start_ms: i64, dur_ms: u64, payload: Vec<u8>) -> Block {
        Block {
            track: 1,
            position: 0,
            timestamp: start_ms,
            duration: Some(dur_ms),
            payload,
        }
    }

    fn candidate(
        block: usize,
        style: &str,
        start_ms: i64,
        end_ms: i64,
        text: &str,
    ) -> AssCandidate {
        AssCandidate {
            block,
            style: style.to_string(),
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    fn asr_words(start_ms: i64, step_ms: i64, words: &[&str]) -> Vec<AsrWord> {
        words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let s = start_ms + i64::try_from(i).unwrap() * step_ms;
                AsrWord {
                    start_ms: s,
                    end_ms: s + step_ms / 2,
                    text: (*w).to_string(),
                    prob: 0.95,
                }
            })
            .collect()
    }

    #[test]
    fn stage1_excludes_drawings_positioned_motion_karaoke_malformed_and_non_utf8_but_keeps_dialogue_tags()
     {
        let blocks = vec![
            ass_block(0, 500, 1_000, "Default", r"{\p1}m 0 0 l 100 0 100 100{\p0}"),
            ass_block(1, 600, 1_000, "Default", r"{\pos(10,20)}Positioned sign"),
            ass_block(2, 700, 1_000, "Default", r"{\pos(bad,2)}Malformed pos"),
            ass_block(3, 800, 1_000, "Default", r"{\move(0,0,10,10)}Motion sign"),
            ass_block(4, 900, 1_000, "Default", r"{\org(10,20)}Origin sign"),
            ass_block(5, 950, 1_000, "Default", r"{\k20}Ka"),
            ass_block(6, 960, 1_000, "Default", r"{\K10}Ra"),
            ass_block(7, 970, 1_000, "Default", r"{\kf15}O"),
            ass_block(8, 980, 1_000, "Default", r"{\ko5}Ke"),
            raw_block(990, 1_000, b"9,0,Default,,0,0,0,MissingNinthField".to_vec()),
            raw_block(
                995,
                1_000,
                b"10,0,Default,,0,0,0,,Invalid \xFF utf8".to_vec(),
            ),
            // Kept dialogue blocks intentionally out of timestamp order to verify sorting by (start_ms, block).
            ass_block(11, 3_000, 1_500, "Default", r"{\an8}Top dialogue"),
            ass_block(12, 1_000, 1_500, "Default", r"{\i1\b1}Italics bold"),
            ass_block(13, 1_000, 1_500, "Default", r"{\fad(100,100)}Fade dialogue"),
            ass_block(14, 2_000, 1_500, "Default", r"{\fnArial}Font dialogue"),
        ];

        let filtered = filter_stage12(1, Kind::Ass, &blocks, SCALE_NS, None);
        assert_eq!(filtered.untouched_blocks, 11);
        assert_eq!(
            filtered.candidates,
            vec![
                candidate(12, "Default", 1_000, 2_500, r"{\i1\b1}Italics bold"),
                candidate(13, "Default", 1_000, 2_500, r"{\fad(100,100)}Fade dialogue"),
                candidate(14, "Default", 2_000, 3_500, r"{\fnArial}Font dialogue"),
                candidate(11, "Default", 3_000, 4_500, r"{\an8}Top dialogue"),
            ]
        );
    }

    #[test]
    fn stage1_excludes_fragment_karaoke_styles() {
        let mut blocks = Vec::new();
        for i in 0..12 {
            blocks.push(ass_block(
                i,
                i64::from(i) * 500,
                400,
                "CustomRo",
                &format!("tok{i}"),
            ));
        }
        for i in 0..3 {
            blocks.push(ass_block(
                100 + i,
                10_000 + i64::from(i) * 1_000,
                800,
                "Shout",
                &format!("Hey{i}!"),
            ));
        }
        blocks.push(ass_block(200, 20_000, 1_500, "Default", "Two words"));

        let filtered = filter_stage12(1, Kind::Ass, &blocks, SCALE_NS, None);
        assert_eq!(filtered.untouched_blocks, 12);
        let kept_styles: Vec<&str> = filtered
            .candidates
            .iter()
            .map(|c| c.style.as_str())
            .collect();
        assert_eq!(kept_styles, vec!["Shout", "Shout", "Shout", "Default"]);
    }

    #[test]
    fn stage2_style_token_exclusions_handle_camelcase_digits_and_separators() {
        assert_eq!(style_tokens("ABc"), vec!["a", "bc"]);
        assert_eq!(style_tokens("OP1Sign"), vec!["op", "sign"]);
        assert_eq!(style_tokens("123"), Vec::<String>::new());

        let excluded = [
            "OP1",
            "ED2",
            "SignTop",
            "sign_main",
            "Title-Card",
            "LyricRomaji",
            "NextPreview",
            "Caption",
            "Credits",
            "Eyecatch",
            "Banner",
            "ScreenText",
            "Notes",
        ];
        let kept = [
            "Default",
            "Edited",
            "Main",
            "Overlap",
            "Italics",
            "Flashback",
            "Narration",
            "Thought",
            "Dialogue",
            "Secondary",
        ];

        let mut blocks = Vec::new();
        for (idx, style) in excluded.iter().chain(kept.iter()).enumerate() {
            blocks.push(ass_block(
                u32::try_from(idx).unwrap(),
                i64::try_from(idx).unwrap() * 1_000,
                800,
                style,
                &format!("Line for {style}"),
            ));
        }

        let filtered = filter_stage12(1, Kind::Ass, &blocks, SCALE_NS, None);
        assert_eq!(filtered.untouched_blocks, excluded.len());
        let kept_styles: Vec<&str> = filtered
            .candidates
            .iter()
            .map(|c| c.style.as_str())
            .collect();
        assert_eq!(kept_styles, kept);
    }

    #[test]
    fn stage3_drops_low_match_secondary_style_while_keeping_small_and_matching_styles() {
        let primary_lines = [
            "alpha bravo charlie delta",
            "echo foxtrot golf hotel",
            "india juliet kilo lima",
            "mike november oscar papa",
            "quebec romeo sierra tango",
        ];
        let mut candidates = Vec::new();
        let mut words = Vec::new();
        let mut t = 1_000_i64;
        for (i, line) in primary_lines.iter().enumerate() {
            candidates.push(candidate(i, "Default", t, t + 1_500, line));
            let line_words: Vec<&str> = line.split_whitespace().collect();
            words.extend(asr_words(t, 250, &line_words));
            t += 2_000;
        }
        // Chalkboard: 6 cues, 0% match -> dropped.
        for i in 0..6 {
            candidates.push(candidate(
                10 + i,
                "Chalkboard",
                t,
                t + 1_000,
                "chalkboard diagram label",
            ));
            t += 1_500;
        }
        // Flashback: 3 cues (< 5), 0% match -> kept.
        for i in 0..3 {
            candidates.push(candidate(
                20 + i,
                "Flashback",
                t,
                t + 1_000,
                "memory echo voice",
            ));
            t += 1_500;
        }
        // Italics: 5 cues, 4/5 words match (80% >= 25%) -> kept.
        for i in 0..5 {
            let word = format!("italic{i}");
            candidates.push(candidate(30 + i, "Italics", t, t + 1_000, &word));
            if i < 4 {
                words.extend(asr_words(t, 250, &[word.as_str()]));
            }
            t += 1_500;
        }

        let asr = AsrOutput {
            words,
            speech: Vec::new(),
        };
        let cfg = PlaceConfig::default();
        let dropped = filter_stage3_styles(&candidates, &asr, &cfg);
        assert_eq!(dropped, BTreeSet::from(["Chalkboard".to_string()]));

        // When no primary style qualifies (< 20 matched words or < 80%), Stage 3 returns empty.
        let weak_asr = AsrOutput {
            words: asr_words(1_000, 250, &["alpha", "bravo"]),
            speech: Vec::new(),
        };
        assert!(filter_stage3_styles(&candidates, &weak_asr, &cfg).is_empty());

        // Single-style tracks bypass Stage 3 even if all words miss ASR.
        let single_style: Vec<AssCandidate> = candidates
            .iter()
            .filter(|c| c.style == "Chalkboard")
            .cloned()
            .collect();
        assert!(filter_stage3_styles(&single_style, &asr, &cfg).is_empty());
    }

    #[test]
    fn signs_only_track_yields_empty_candidates_and_full_untouched_count() {
        let blocks = vec![
            ass_block(0, 1_000, 1_000, "Default", r"{\p1}m 0 0 l 50 50{\p0}"),
            ass_block(1, 2_000, 1_000, "Default", r"{\pos(320,240)}Chapter 1"),
            ass_block(2, 3_000, 1_000, "Default", r"{\k15}La {\k15}la"),
            ass_block(3, 4_000, 1_000, "OP1", "Opening lyric line"),
            ass_block(4, 5_000, 1_000, "SignTop", "Station exit"),
        ];

        let filtered = filter_stage12(1, Kind::Ass, &blocks, SCALE_NS, None);
        assert_eq!(filtered.candidates, []);
        assert_eq!(filtered.untouched_blocks, blocks.len());
    }

    #[test]
    fn stage1_counts_fragment_styles_after_pos_and_karaoke_exclusions() {
        let mut blocks = vec![
            ass_block(0, 1_000, 1_500, "Default", "Hello there friend"),
            ass_block(1, 3_000, 1_500, "Default", "How are you today"),
        ];
        for i in 0..10 {
            blocks.push(ass_block(
                10 + i,
                5_000 + i64::from(i) * 500,
                400,
                "Default",
                &format!(r"{{\pos(10,20)}}Sign{i}"),
            ));
        }
        for i in 0..10 {
            let tag = if i % 2 == 0 { r"\k20" } else { r"\kf15" };
            blocks.push(ass_block(
                20 + i,
                11_000 + i64::from(i) * 500,
                400,
                "Default",
                &format!("{{{tag}}}Tok{i}"),
            ));
        }

        let filtered = filter_stage12(1, Kind::Ass, &blocks, SCALE_NS, None);
        assert_eq!(filtered.untouched_blocks, 20);
        assert_eq!(
            filtered.candidates,
            vec![
                candidate(0, "Default", 1_000, 2_500, "Hello there friend"),
                candidate(1, "Default", 3_000, 4_500, "How are you today"),
            ]
        );
    }
}
