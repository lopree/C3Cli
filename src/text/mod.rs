use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[inline]
fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

#[inline]
fn is_combining_or_extend(c: char) -> bool {
    if c == '\u{200D}'
        || matches!(c, '\u{FE0E}' | '\u{FE0F}')
        || ('\u{E0100}'..='\u{E01EF}').contains(&c)
        || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
    {
        return true;
    }
    !(c.is_ascii() || matches!(c, '\n' | '\r' | '\t')) && c.width() == Some(0)
}

pub fn grapheme_spans(s: &str) -> Vec<(usize, usize, usize, usize)> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let (n, mut spans, mut i) = (chars.len(), Vec::new(), 0usize);
    while i < n {
        let (start_char, start_byte, first) = (i, chars[i].0, chars[i].1);
        i += 1;
        if first == '\r' && i < n && chars[i].1 == '\n' {
            i += 1;
        } else if is_regional_indicator(first) && i < n && is_regional_indicator(chars[i].1) {
            i += 1;
            while i < n && is_combining_or_extend(chars[i].1) {
                i += 1;
            }
        } else {
            while i < n {
                if chars[i].1 == '\u{200D}' {
                    i += 1;
                    if i < n && !matches!(chars[i].1, '\n' | '\r') {
                        i += 1;
                    }
                } else if is_combining_or_extend(chars[i].1) {
                    i += 1;
                } else {
                    break;
                }
            }
        }
        spans.push((
            start_byte,
            if i < n { chars[i].0 } else { s.len() },
            start_char,
            i,
        ));
    }
    spans
}

pub fn prev_grapheme_char_idx(s: &str, cur_char_idx: usize) -> usize {
    if cur_char_idx == 0 {
        return 0;
    }
    grapheme_spans(s)
        .into_iter()
        .rev()
        .find_map(|(_, _, cs, ce)| {
            ((cs < cur_char_idx && cur_char_idx <= ce) || ce <= cur_char_idx).then_some(cs)
        })
        .unwrap_or(0)
}

pub fn next_grapheme_char_idx(s: &str, cur_char_idx: usize) -> usize {
    let spans = grapheme_spans(s);
    spans
        .iter()
        .find_map(|&(_, _, cs, ce)| {
            ((cs <= cur_char_idx && cur_char_idx < ce) || cs > cur_char_idx).then_some(ce)
        })
        .unwrap_or_else(|| spans.last().map_or(0, |s| s.3))
}

#[inline]
pub fn grapheme_display_width(cluster: &str) -> usize {
    if cluster.contains('\u{200D}')
        || cluster.contains('\u{FE0F}')
        || cluster.chars().any(is_regional_indicator)
    {
        2
    } else {
        cluster.width()
    }
}

#[allow(dead_code)]
pub fn display_width(s: &str) -> usize {
    grapheme_spans(s)
        .into_iter()
        .map(|(bs, be, _, _)| grapheme_display_width(&s[bs..be]))
        .sum()
}

fn fit_graphemes(s: &str, max_w: usize, pad: bool) -> String {
    if max_w == 0 {
        return String::new();
    }
    let spans = grapheme_spans(s);
    let total_w: usize = spans
        .iter()
        .map(|&(bs, be, _, _)| grapheme_display_width(&s[bs..be]))
        .sum();
    if total_w <= max_w {
        return if pad {
            format!("{s}{}", " ".repeat(max_w - total_w))
        } else {
            s.to_string()
        };
    }
    let limit = max_w - 1;
    let (mut out, mut used) = (String::new(), 0usize);
    for (bs, be, _, _) in spans {
        let cluster = &s[bs..be];
        let cw = grapheme_display_width(cluster);
        if used + cw > limit {
            break;
        }
        out.push_str(cluster);
        used += cw;
    }
    out.push('…');
    if pad && used + 1 < max_w {
        out.push_str(&" ".repeat(max_w - used - 1));
    }
    out
}

pub fn truncate_to_display_width(s: &str, max_w: usize) -> String {
    if s.contains(['\r', '\n']) {
        fit_graphemes(&s.replace(['\r', '\n'], " "), max_w, false)
    } else {
        fit_graphemes(s, max_w, false)
    }
}

pub fn pad_or_truncate_width(s: &str, target_w: usize) -> String {
    fit_graphemes(s, target_w, true)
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
