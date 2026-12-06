use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[inline]
fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

#[inline]
fn is_skin_tone_modifier(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

#[inline]
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}') || ('\u{E0100}'..='\u{E01EF}').contains(&c)
}

#[inline]
fn is_combining_or_extend(c: char) -> bool {
    if c == '\u{200D}' || is_variation_selector(c) || is_skin_tone_modifier(c) {
        return true;
    }
    if c.is_ascii() || c == '\n' || c == '\r' || c == '\t' {
        return false;
    }
    // Unicode combining/enclosing marks & zero-width formatters extend the preceding base character.
    c.width() == Some(0)
}

/// Returns `(byte_start, byte_end, char_start, char_end)` spans for each extended grapheme cluster
/// in `s`, preserving CRLF pairs, ZWJ emoji sequences, variation selectors, Fitzpatrick skin-tone
/// modifiers, regional-indicator flag pairs, and zero-width combining marks as atomic units.
pub fn grapheme_spans(s: &str) -> Vec<(usize, usize, usize, usize)> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let n = chars.len();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < n {
        let start_char = i;
        let start_byte = chars[i].0;
        let first = chars[i].1;
        i += 1;

        if first == '\r' && i < n && chars[i].1 == '\n' {
            i += 1;
        } else if is_regional_indicator(first) && i < n && is_regional_indicator(chars[i].1) {
            i += 1;
            while i < n && is_combining_or_extend(chars[i].1) {
                i += 1;
            }
        } else {
            loop {
                if i >= n {
                    break;
                }
                let next = chars[i].1;
                if next == '\u{200D}' {
                    // ZWJ joins the following base character (if any) into the same cluster.
                    i += 1;
                    if i < n && chars[i].1 != '\n' && chars[i].1 != '\r' {
                        i += 1;
                    }
                    continue;
                }
                if is_combining_or_extend(next) {
                    i += 1;
                    continue;
                }
                break;
            }
        }

        let end_byte = if i < n { chars[i].0 } else { s.len() };
        spans.push((start_byte, end_byte, start_char, i));
    }

    spans
}

/// Returns the character index of the previous grapheme cluster boundary strictly before `cur_char_idx`.
pub fn prev_grapheme_char_idx(s: &str, cur_char_idx: usize) -> usize {
    if cur_char_idx == 0 {
        return 0;
    }
    let spans = grapheme_spans(s);
    for &(_, _, cs, ce) in spans.iter().rev() {
        if cs < cur_char_idx && cur_char_idx <= ce {
            return cs;
        }
        if ce <= cur_char_idx {
            return cs;
        }
    }
    0
}

/// Returns the character index of the next grapheme cluster boundary strictly after `cur_char_idx`.
pub fn next_grapheme_char_idx(s: &str, cur_char_idx: usize) -> usize {
    let spans = grapheme_spans(s);
    for &(_, _, cs, ce) in &spans {
        if cs <= cur_char_idx && cur_char_idx < ce {
            return ce;
        }
        if cs > cur_char_idx {
            return ce;
        }
    }
    spans.last().map_or(0, |s| s.3)
}

/// Computes terminal display column width for a single grapheme cluster.
#[inline]
pub fn grapheme_display_width(cluster: &str) -> usize {
    if cluster.contains('\u{200D}')
        || cluster.contains('\u{FE0F}')
        || cluster.chars().any(is_regional_indicator)
    {
        // Emoji ZWJ sequences, VS16 emoji presentation, and flag pairs render as 2 cells in VTE.
        return 2;
    }
    cluster.width()
}

/// Computes terminal display width of `s` across grapheme clusters.
#[allow(dead_code)]
pub fn display_width(s: &str) -> usize {
    grapheme_spans(s)
        .into_iter()
        .map(|(bs, be, _, _)| grapheme_display_width(&s[bs..be]))
        .sum()
}

/// Truncates text to `max_w` terminal display columns on grapheme cluster boundaries,
/// replacing CR/LF with spaces and appending `'…'` when truncated.
pub fn truncate_to_display_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let clean = if s.contains(['\r', '\n']) {
        std::borrow::Cow::Owned(s.replace(['\r', '\n'], " "))
    } else {
        std::borrow::Cow::Borrowed(s)
    };
    let spans = grapheme_spans(&clean);
    let total_w: usize = spans
        .iter()
        .map(|&(bs, be, _, _)| grapheme_display_width(&clean[bs..be]))
        .sum();
    if total_w <= max_w {
        return clean.into_owned();
    }
    if max_w == 1 {
        return "…".to_string();
    }

    let limit = max_w - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for (bs, be, _, _) in spans {
        let cluster = &clean[bs..be];
        let cw = grapheme_display_width(cluster);
        if used + cw > limit {
            break;
        }
        out.push_str(cluster);
        used += cw;
    }
    out.push('…');
    out
}

/// Truncates (with `'…'`) or right-pads `s` with ASCII spaces to reach exact display width `target_w`.
pub fn pad_or_truncate_width(s: &str, target_w: usize) -> String {
    if target_w == 0 {
        return String::new();
    }
    let spans = grapheme_spans(s);
    let total_w: usize = spans
        .iter()
        .map(|&(bs, be, _, _)| grapheme_display_width(&s[bs..be]))
        .sum();
    if total_w <= target_w {
        return format!("{s}{}", " ".repeat(target_w - total_w));
    }
    let keep = target_w.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for (bs, be, _, _) in spans {
        let cluster = &s[bs..be];
        let cw = grapheme_display_width(cluster);
        if used + cw > keep {
            break;
        }
        out.push_str(cluster);
        used += cw;
    }
    out.push('…');
    if used + 1 < target_w {
        out.push_str(&" ".repeat(target_w - used - 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_clusters_preserve_zwj_emoji_flags_and_combining_marks() {
        let family = "👨‍👩‍👧‍👦";
        let flag = "🇨🇳";
        let accented = "e\u{0301}";
        let sample = format!("A{family}{accented}{flag}中");

        let spans = grapheme_spans(&sample);
        let clusters: Vec<&str> = spans
            .iter()
            .map(|&(bs, be, _, _)| &sample[bs..be])
            .collect();
        assert_eq!(clusters, vec!["A", family, accented, flag, "中"]);
        assert_eq!(grapheme_display_width(family), 2);
        assert_eq!(grapheme_display_width(flag), 2);
        assert_eq!(grapheme_display_width(accented), 1);
        assert_eq!(display_width(&sample), 1 + 2 + 1 + 2 + 2);

        // Truncating to width 4 must never split the family ZWJ sequence or accented char
        let trunc = truncate_to_display_width(&sample, 4);
        assert_eq!(trunc, format!("A{family}…"));

        // Stepping backward/forward across family ZWJ emoji jumps the whole cluster atomically
        let total_chars = sample.chars().count();
        let before_zh = prev_grapheme_char_idx(&sample, total_chars);
        assert_eq!(before_zh, total_chars - 1);
        let before_flag = prev_grapheme_char_idx(&sample, before_zh);
        assert_eq!(before_flag, before_zh - 2);
        let after_a = next_grapheme_char_idx(&sample, 0);
        assert_eq!(after_a, 1);
        let after_family = next_grapheme_char_idx(&sample, 1);
        assert_eq!(after_family, 1 + family.chars().count());
    }
}
