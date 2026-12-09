//! Text normalization and two-pass deterministic word alignment between subtitles and ASR.

use std::collections::{BTreeMap, HashMap};

use super::PlaceConfig;

/// Strip matching `(open, close)` spans; an unclosed `open` is kept as literal text.
fn strip_delimited(input: &str, open: char, close: char, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut from = 0;
    while let Some(rel) = input[from..].find(open) {
        let start = from + rel;
        out.push_str(&input[from..start]);
        let after_open = start + open.len_utf8();
        if let Some(end_rel) = input[after_open..].find(close) {
            out.push_str(replacement);
            from = after_open + end_rel + close.len_utf8();
        } else {
            out.push(open);
            from = after_open;
        }
    }
    out.push_str(&input[from..]);
    out
}

/// Strip an optional dialogue dash and leading uppercase speaker label (`[A-Z][A-Z0-9 .'-]{0,24}:\s*`) at line start.
fn strip_speaker_label(line: &str) -> &str {
    let trimmed = line.trim_start();
    let candidate = trimmed.trim_start_matches(['-', ' ', '\t']);
    let mut chars = candidate.char_indices();
    let Some((_, first)) = chars.next() else {
        return trimmed;
    };
    if !first.is_ascii_uppercase() {
        return trimmed;
    }
    for (count, (idx, c)) in chars.enumerate() {
        if c == ':' {
            return candidate[idx + 1..].trim_start();
        }
        if count >= 24
            || !(c.is_ascii_uppercase()
                || c.is_ascii_digit()
                || matches!(c, ' ' | '.' | '\'' | '-'))
        {
            return trimmed;
        }
    }
    trimmed
}

/// Normalize subtitle or transcript text into lowercase word tokens.
pub fn normalize_words(text: &str) -> Vec<String> {
    let folded = text.replace(['\u{2018}', '\u{2019}'], "'");
    let no_ass = strip_delimited(&folded, '{', '}', "");
    let no_html = strip_delimited(&no_ass, '<', '>', "");
    let no_brackets = strip_delimited(&no_html, '[', ']', " ");
    let no_parens = strip_delimited(&no_brackets, '(', ')', " ");
    let with_newlines = no_parens
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("\\N", "\n")
        .replace("\\n", "\n");

    let mut joined = String::with_capacity(with_newlines.len());
    for (i, line) in with_newlines.split('\n').enumerate() {
        if i > 0 {
            joined.push(' ');
        }
        joined.push_str(strip_speaker_label(line));
    }

    let lowered = joined.to_lowercase();
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut chars = lowered.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric()
            || (c == '\''
                && !cur.is_empty()
                && chars.peek().is_some_and(|next| next.is_alphanumeric()))
        {
            cur.push(c);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Count visible characters in subtitle text, excluding markup tags, line breaks, and outer whitespace.
pub fn visible_chars(text: &str) -> usize {
    let no_ass = strip_delimited(text, '{', '}', "");
    let no_html = strip_delimited(&no_ass, '<', '>', "");
    let no_breaks = no_html
        .replace("\\N", "")
        .replace("\\n", "")
        .replace(['\r', '\n'], "");
    no_breaks.trim().chars().count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Match {
    a: usize,
    b: usize,
    size: usize,
}

fn find_longest_match(
    a: &[String],
    b2j: &HashMap<&str, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> Match {
    let mut best_i = alo;
    let mut best_j = blo;
    let mut best_size = 0usize;

    let mut j2len: HashMap<usize, usize> = HashMap::new();
    let mut new_j2len: HashMap<usize, usize> = HashMap::new();

    for (i, word) in a.iter().enumerate().take(ahi).skip(alo) {
        new_j2len.clear();
        if let Some(indices) = b2j.get(word.as_str()) {
            let start = indices.partition_point(|&j| j < blo);
            for &j in &indices[start..] {
                if j >= bhi {
                    break;
                }
                let prev = if j > blo {
                    j2len.get(&(j - 1)).copied().unwrap_or(0)
                } else {
                    0
                };
                let k = prev + 1;
                new_j2len.insert(j, k);
                if k > best_size {
                    best_i = i + 1 - k;
                    best_j = j + 1 - k;
                    best_size = k;
                }
            }
        }
        std::mem::swap(&mut j2len, &mut new_j2len);
    }

    Match {
        a: best_i,
        b: best_j,
        size: best_size,
    }
}

fn matching_blocks_in(
    a: &[String],
    b2j: &HashMap<&str, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> Vec<Match> {
    let mut queue = vec![(alo, ahi, blo, bhi)];
    let mut raw = Vec::new();

    while let Some((la_lo, la_hi, lb_lo, lb_hi)) = queue.pop() {
        let m = find_longest_match(a, b2j, la_lo, la_hi, lb_lo, lb_hi);
        if m.size == 0 {
            continue;
        }
        raw.push(m);
        if la_lo < m.a && lb_lo < m.b {
            queue.push((la_lo, m.a, lb_lo, m.b));
        }
        if m.a + m.size < la_hi && m.b + m.size < lb_hi {
            queue.push((m.a + m.size, la_hi, m.b + m.size, lb_hi));
        }
    }

    raw.sort_by_key(|m| (m.a, m.b));

    let mut merged: Vec<Match> = Vec::with_capacity(raw.len());
    for m in raw {
        if let Some(last) = merged.last_mut()
            && last.a + last.size == m.a
            && last.b + last.size == m.b
        {
            last.size += m.size;
        } else {
            merged.push(m);
        }
    }
    merged
}

/// Align subtitle words to ASR words in two passes, returning `sub_word_idx -> asr_word_idx`.
pub fn align_words(
    sub_words: &[String],
    asr_words: &[String],
    owner: &[usize],
    cue_starts: &[i64],
    asr_times: &[(i64, i64, f32)],
    cfg: &PlaceConfig,
) -> BTreeMap<usize, usize> {
    if sub_words.is_empty() || asr_words.is_empty() {
        return BTreeMap::new();
    }

    let mut b2j: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, word) in asr_words.iter().enumerate() {
        b2j.entry(word.as_str()).or_default().push(idx);
    }

    let min_block = cfg.min_block.max(1);
    let pass1: Vec<Match> =
        matching_blocks_in(sub_words, &b2j, 0, sub_words.len(), 0, asr_words.len())
            .into_iter()
            .filter(|m| m.size >= min_block)
            .collect();

    let mut aligned = BTreeMap::new();
    for &m in &pass1 {
        for offset in 0..m.size {
            aligned.insert(m.a + offset, m.b + offset);
        }
    }

    if !cfg.local_pass {
        return aligned;
    }

    let mut anchors = Vec::with_capacity(pass1.len() + 2);
    anchors.push(Match {
        a: 0,
        b: 0,
        size: 0,
    });
    anchors.extend_from_slice(&pass1);
    anchors.push(Match {
        a: sub_words.len(),
        b: asr_words.len(),
        size: 0,
    });

    for pair in anchors.windows(2) {
        let a_lo = pair[0].a + pair[0].size;
        let a_hi = pair[1].a;
        let b_lo = pair[0].b + pair[0].size;
        let b_hi = pair[1].b;
        let la = a_hi.saturating_sub(a_lo);
        let lb = b_hi.saturating_sub(b_lo);
        if la == 0 || lb == 0 || la > cfg.local_max_gap || lb > cfg.local_max_gap {
            continue;
        }
        let need = if la <= 4 && lb <= 4 { 1 } else { 2 };
        for m in matching_blocks_in(sub_words, &b2j, a_lo, a_hi, b_lo, b_hi) {
            if m.size < need {
                continue;
            }
            let within_dt = (0..m.size).all(|offset| {
                let Some(&cue_idx) = owner.get(m.a + offset) else {
                    return false;
                };
                let Some(&cue_start) = cue_starts.get(cue_idx) else {
                    return false;
                };
                let Some(&(asr_start, _, _)) = asr_times.get(m.b + offset) else {
                    return false;
                };
                (i128::from(asr_start) - i128::from(cue_start)).abs()
                    <= i128::from(cfg.local_max_dt_ms)
            });
            if within_dt {
                for offset in 0..m.size {
                    aligned.insert(m.a + offset, m.b + offset);
                }
            }
        }
    }

    aligned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn normalize_strips_markup_labels_sounds_and_folds_apostrophes() {
        assert_eq!(
            normalize_words("<i>ALICE: [sighs]</i>"),
            Vec::<String>::new()
        );
        assert_eq!(
            normalize_words("<i>ALICE: I won\u{2019}t go (really)!</i>"),
            words(&["i", "won't", "go"])
        );
        assert_eq!(
            normalize_words("{\\an8}BOB: It's\nfine — right?"),
            words(&["it's", "fine", "right"])
        );
        assert_eq!(normalize_words("M.D. 2nd"), words(&["m", "d", "2nd"]));
    }

    #[test]
    fn normalize_handles_speaker_labels_and_edge_cases() {
        assert_eq!(
            normalize_words("DR. SMITH: Wait: what?\\NMAN 1: Go!"),
            words(&["wait", "what", "go"])
        );
        assert_eq!(
            normalize_words("'cause dogs' rock'n'roll"),
            words(&["cause", "dogs", "rock'n'roll"])
        );
        assert_eq!(normalize_words("O\u{2019}NEILL: 3 < 5"), words(&["3", "5"]));
    }

    #[test]
    fn normalize_handles_dash_prefixed_speaker_labels_without_breaking_dialogue_dashes() {
        assert_eq!(
            normalize_words("- ALICE: Wait!\n- BOB: Hello!"),
            words(&["wait", "hello"])
        );
        assert_eq!(normalize_words("- ALICE: [sighs]"), Vec::<String>::new());
        assert_eq!(strip_speaker_label("- Wait, what?"), "- Wait, what?");
        assert_eq!(normalize_words("- Wait, what?"), words(&["wait", "what"]));
    }

    #[test]
    fn visible_chars_ignores_tags_and_whitespace() {
        assert_eq!(visible_chars("<i>Hi\nthere!</i>"), 8);
        assert_eq!(visible_chars("{\\an8}  Hi there!\\N  "), 9);
    }

    #[test]
    fn align_words_pass1_keeps_blocks_of_3_or_more() {
        let mut sub = vec!["one", "two", "three", "four", "five"];
        let mut asr = vec!["one", "two", "three", "four", "five"];
        for i in 0..45 {
            sub.push(if i % 2 == 0 { "s_pad_a" } else { "s_pad_b" });
            asr.push(if i % 2 == 0 { "a_pad_a" } else { "a_pad_b" });
        }
        sub.extend(["late", "pair"]);
        asr.extend(["late", "pair"]);

        let sub_w = words(&sub);
        let asr_w = words(&asr);
        let owner = vec![0; sub_w.len()];
        let cue_starts = vec![0];
        let asr_times = vec![(0, 200, 0.9); asr_w.len()];

        let aligned = align_words(
            &sub_w,
            &asr_w,
            &owner,
            &cue_starts,
            &asr_times,
            &PlaceConfig::default(),
        );
        let expected: BTreeMap<usize, usize> = (0..5).map(|i| (i, i)).collect();
        assert_eq!(aligned, expected);
    }

    #[test]
    fn align_words_pass2_fills_short_gaps_within_3s_only() {
        let sub_w = words(&["a0", "a1", "a2", "sx", "g1", "sy", "b0", "b1", "b2"]);
        let asr_w = words(&["a0", "a1", "a2", "ax", "g1", "ay", "b0", "b1", "b2"]);
        let owner = vec![0, 0, 0, 1, 1, 1, 2, 2, 2];
        let cue_starts = vec![1_000, 5_000, 9_000];

        let mut asr_times = vec![(1_000, 1_200, 0.9); asr_w.len()];
        asr_times[4] = (7_900, 8_100, 0.9);
        asr_times[6] = (9_000, 9_200, 0.9);
        asr_times[7] = (9_200, 9_400, 0.9);
        asr_times[8] = (9_400, 9_600, 0.9);

        let aligned = align_words(
            &sub_w,
            &asr_w,
            &owner,
            &cue_starts,
            &asr_times,
            &PlaceConfig::default(),
        );
        assert_eq!(aligned.get(&3), None);
        assert_eq!(aligned.get(&4), Some(&4));
        assert_eq!(aligned.get(&5), None);

        asr_times[4] = (8_500, 8_700, 0.9);
        let aligned_far = align_words(
            &sub_w,
            &asr_w,
            &owner,
            &cue_starts,
            &asr_times,
            &PlaceConfig::default(),
        );
        assert_eq!(aligned_far.get(&4), None);
    }

    #[test]
    fn align_words_pass2_requires_2_words_when_gap_is_5_to_40() {
        let sub_w = words(&[
            "a0", "a1", "a2", "s0", "solo", "s1", "p1", "p2", "s2", "b0", "b1", "b2",
        ]);
        let asr_w = words(&[
            "a0", "a1", "a2", "ax0", "solo", "ax1", "p1", "p2", "ax2", "b0", "b1", "b2",
        ]);
        let owner = vec![0; sub_w.len()];
        let cue_starts = vec![0];
        let asr_times = vec![(0, 200, 0.9); asr_w.len()];

        let aligned = align_words(
            &sub_w,
            &asr_w,
            &owner,
            &cue_starts,
            &asr_times,
            &PlaceConfig::default(),
        );
        assert_eq!(aligned.get(&4), None);
        assert_eq!(aligned.get(&6), Some(&6));
        assert_eq!(aligned.get(&7), Some(&7));
    }

    #[test]
    fn align_words_pass2_skips_gaps_over_40_words() {
        let mut sub = vec!["a0", "a1", "a2"];
        for i in 0..38 {
            sub.push(if i % 2 == 0 { "sa" } else { "sb" });
        }
        sub.extend(["mid1", "mid2", "sz"]);
        sub.extend(["b0", "b1", "b2"]);

        let asr = vec![
            "a0", "a1", "a2", "ax", "mid1", "mid2", "az", "b0", "b1", "b2",
        ];

        let sub_w = words(&sub);
        let asr_w = words(&asr);
        let owner = vec![0; sub_w.len()];
        let cue_starts = vec![0];
        let asr_times = vec![(0, 200, 0.9); asr_w.len()];

        let aligned = align_words(
            &sub_w,
            &asr_w,
            &owner,
            &cue_starts,
            &asr_times,
            &PlaceConfig::default(),
        );
        assert_eq!(aligned.len(), 6);
        assert_eq!(aligned.get(&0), Some(&0));
        assert_eq!(aligned.get(&(sub_w.len() - 1)), Some(&(asr_w.len() - 1)));
    }
}
