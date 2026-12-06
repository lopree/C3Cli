use crate::theme::Theme;
use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};
use comrak::{Arena, Options, parse_document};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme as SyntectTheme, ThemeSet};
use syntect::parsing::SyntaxSet;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

static SYNTECT: OnceLock<(SyntaxSet, SyntectTheme, SyntectTheme)> = OnceLock::new();

fn syntect_resources() -> &'static (SyntaxSet, SyntectTheme, SyntectTheme) {
    SYNTECT.get_or_init(|| {
        let ss = SyntaxSet::load_defaults_newlines();
        let ts = ThemeSet::load_defaults();
        let dark_theme = ts
            .themes
            .get("base16-eighties.dark")
            .or_else(|| ts.themes.get("base16-ocean.dark"))
            .or_else(|| ts.themes.values().next())
            .cloned()
            .expect("syntect default dark theme");
        let light_theme = ts
            .themes
            .get("InspiredGitHub")
            .or_else(|| ts.themes.get("base16-ocean.light"))
            .or_else(|| ts.themes.values().next())
            .cloned()
            .expect("syntect default light theme");
        (ss, dark_theme, light_theme)
    })
}

/// Metadata for an interactive `[复制代码]` button rendered on a fenced code block header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlockMeta {
    pub line_offset: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub raw_code: String,
}

const CODE_COPY_BTN: &str = "[复制代码]";

fn code_copy_btn_style(theme: Theme) -> Style {
    Style::default()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD)
}

/// Render Markdown (CommonMark + GFM + CJK-friendly emphasis) into owned Ratatui `Line`s.
#[cfg(test)]
pub fn render_markdown(content: &str, width: u16, theme: Theme) -> Vec<Line<'static>> {
    render_markdown_with_meta(content, width, theme).0
}

fn markdown_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.cjk_friendly_emphasis = true;
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    options.extension.autolink = true;
    options
}

/// Convert Markdown into clean plain text without formatting syntax (`#`, `**`, `` ` ``, fences, pipes, etc.).
pub fn markdown_to_plain_text(content: &str) -> String {
    let arena = Arena::new();
    let options = markdown_options();
    let root = parse_document(&arena, content, &options);
    let mut lines: Vec<String> = Vec::new();
    render_plain_blocks(root, "", None, &mut lines);

    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let start = lines
        .iter()
        .position(|l| !l.is_empty())
        .unwrap_or(lines.len());
    lines[start..].join("\n")
}

/// Truncates text to `max_w` terminal display columns with `…` if needed (single-line safe).
pub fn truncate_display_width(s: &str, max_w: usize) -> String {
    let clean = s.replace(['\r', '\n'], " ");
    if clean.width() <= max_w {
        return clean;
    }
    let keep = max_w.saturating_sub(1);
    let mut out = String::new();
    let mut cur = 0usize;
    for ch in clean.chars() {
        let cw = ch.width().unwrap_or(0);
        if cur + cw > keep {
            break;
        }
        out.push(ch);
        cur += cw;
    }
    out.push('…');
    out
}

/// One major Markdown heading section parsed for two-pane Global Config doc modals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocOutlineSection {
    pub title: String,
    pub level: u8,
    pub markdown: String,
}

fn parse_atx_heading_line(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let clean = rest.trim().trim_end_matches('#').trim().to_string();
    if clean.is_empty() {
        return None;
    }
    Some((hashes as u8, clean))
}

/// Splits a Markdown document by major headings (`##`, falling back to `#` or `###`)
/// while ignoring `#` comments inside fenced code blocks.
pub fn parse_markdown_doc_sections(content: &str) -> Vec<DocOutlineSection> {
    if content.trim().is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut headings: Vec<(usize, u8, String)> = Vec::new();
    let mut in_fence: Option<char> = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            let prefix_len = trimmed
                .bytes()
                .take_while(|&b| b as char == fence_ch)
                .count();
            if prefix_len >= 3 {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            continue;
        }
        if let Some((lvl, title)) = parse_atx_heading_line(line) {
            headings.push((idx, lvl, title));
        }
    }

    let has_h2 = headings.iter().any(|(_, l, _)| *l == 2);
    let has_h1 = headings.iter().any(|(_, l, _)| *l == 1);
    let has_h3 = headings.iter().any(|(_, l, _)| *l == 3);

    let split_lvl = if has_h2 {
        Some(2u8)
    } else if has_h1 {
        Some(1u8)
    } else if has_h3 {
        Some(3u8)
    } else {
        None
    };

    let Some(target_lvl) = split_lvl else {
        return vec![DocOutlineSection {
            title: "全文".into(),
            level: 1,
            markdown: content.trim().to_string(),
        }];
    };

    let split_points: Vec<(usize, u8, String)> = headings
        .iter()
        .filter(|(_, l, _)| *l == target_lvl)
        .cloned()
        .collect();

    let mut sections: Vec<DocOutlineSection> = Vec::new();
    let first_idx = split_points[0].0;
    if target_lvl == 2 && first_idx > 0 {
        // Check if leading slice before first `## ` has meaningful body content beyond a single `# ` title.
        let h1_before = headings
            .iter()
            .find(|(idx, l, _)| *idx < first_idx && *l == 1);
        let has_intro_body = lines[..first_idx].iter().enumerate().any(|(i, l)| {
            let t = l.trim();
            !t.is_empty() && h1_before.is_none_or(|(hi, _, _)| *hi != i)
        });
        if has_intro_body {
            let intro_md = lines[..first_idx].join("\n").trim().to_string();
            let intro_title = h1_before
                .map(|(_, _, t)| t.clone())
                .unwrap_or_else(|| "简介".into());
            sections.push(DocOutlineSection {
                title: intro_title,
                level: 1,
                markdown: intro_md,
            });
        }
    }

    for i in 0..split_points.len() {
        let (start, lvl, ref title) = split_points[i];
        let end = split_points
            .get(i + 1)
            .map(|(next_i, _, _)| *next_i)
            .unwrap_or(lines.len());
        let md = lines[start..end].join("\n").trim().to_string();
        sections.push(DocOutlineSection {
            title: title.clone(),
            level: lvl,
            markdown: md,
        });
    }

    sections
}

fn strip_trailing_parens_if_long_prefix(s: &str) -> &str {
    for (open, close) in [('（', '）'), ('(', ')')] {
        if s.ends_with(close)
            && let Some(idx) = s.rfind(open)
        {
            let prefix = s[..idx].trim_end();
            if prefix.width() >= 6 {
                return prefix;
            }
        }
    }
    s
}

fn clean_outline_topic(raw: &str) -> String {
    const FILLER_PREFIXES: &[&str] = &[
        "我现在需不需要",
        "帮我评估一下",
        "我想问一下",
        "可以不可以",
        "就是这个亮度",
        "新第 5 主题：",
        "新第 4 主题：",
        "一句话原因：",
        "顺便帮你回忆：",
        "顺便帮你回忆",
        "好很多了",
        "也就是说",
        "但是也太",
        "麻烦帮我",
        "帮我看看",
        "评估一下",
        "请帮我",
        "新主题：",
        "核心结论：",
        "结论：",
        "为什么",
        "所以说",
        "能不能",
        "我现在",
        "如果把",
        "请问",
        "帮我",
        "麻烦",
        "我想",
        "所以",
        "怎么",
        "如何",
        "但是",
        "不过",
        "然后",
        "另外",
        "顺便",
        "如果",
        "关于",
        "你给我",
        "你帮我",
        "我可以",
    ];
    const TRAILING_PARTICLES: &[&str] = &["辛苦了", "谢谢", "吗", "呢", "吧", "啊", "呀"];

    let mut s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let before = s.clone();
        s = s.trim().to_string();
        s = strip_trailing_parens_if_long_prefix(&s).trim().to_string();
        s = s
            .trim_start_matches([
                '#', '*', '-', '•', '▸', '▍', '·', ':', '：', '，', ',', '。',
            ])
            .trim()
            .to_string();

        // Strip leading list numbering like "1. " or "2、" when followed by actual topic text.
        let bytes = s.as_bytes();
        let digit_len = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digit_len > 0 && digit_len <= 3 {
            let after_digits = &s[digit_len..];
            if let Some(rest) = after_digits
                .strip_prefix('.')
                .or_else(|| after_digits.strip_prefix('、'))
            {
                let rest_trim = rest.trim_start();
                if !rest_trim.is_empty() {
                    s = rest_trim.to_string();
                }
            }
        }

        for (l, r) in [
            ('「', '」'),
            ('『', '』'),
            ('【', '】'),
            ('"', '"'),
            ('“', '”'),
            ('`', '`'),
        ] {
            if let Some(inner) = s.strip_prefix(l).and_then(|t| t.strip_suffix(r)) {
                let inner_trim = inner.trim();
                if !inner_trim.is_empty() {
                    s = inner_trim.to_string();
                }
            }
        }

        for pfx in FILLER_PREFIXES {
            if let Some(rest) = s.strip_prefix(pfx) {
                let rest_trim = rest.trim_start_matches([' ', '，', ',', '：', ':']);
                if rest_trim.width() >= 4 {
                    s = rest_trim.to_string();
                }
            }
        }

        for pron in ["我", "你"] {
            if let Some(rest) = s.strip_prefix(pron) {
                let rest_trim = rest.trim_start();
                if rest_trim.width() >= 6 {
                    s = rest_trim.to_string();
                }
            }
        }

        s = s
            .trim_end_matches(['？', '?', '。', '！', '!', '，', ',', '；', ';', '：', ':'])
            .trim()
            .to_string();
        for p in TRAILING_PARTICLES {
            if let Some(rest) = s.strip_suffix(p)
                && rest.trim().width() >= 4
            {
                s = rest.trim().to_string();
            }
        }
        s = s
            .trim_end_matches(['？', '?', '。', '！', '!', '，', ',', '；', ';', '：', ':'])
            .trim()
            .to_string();

        if s == before {
            break;
        }
    }
    s
}

fn is_generic_outline_topic(candidate: &str) -> bool {
    let lower = candidate.trim().to_ascii_lowercase();
    if matches!(
        candidate.trim(),
        "结论"
            | "核心结论"
            | "一句话原因"
            | "直接原因"
            | "原因分析"
            | "修改内容"
            | "本次改动说明"
            | "修复内容"
            | "调整说明"
            | "配套调整"
            | "具体核查结果"
            | "核查结果"
            | "验证结果"
            | "总结"
            | "总结建议"
            | "我的客观建议"
            | "顺便帮你回忆"
            | "可以，而且"
            | "重开 AntiGravity 窗口即可生效"
            | "重开窗口即可生效"
            | "发布并冒烟通过"
            | "0 警告通过"
            | "SELF_TEST_OK"
    ) {
        return true;
    }
    lower.contains("passed")
        || lower.contains("failed")
        || lower.starts_with("针对你的第")
        || lower.starts_with("目前是否需要")
        || lower.starts_with("新第 ")
        || lower.ends_with("即可生效")
        || lower == "claude / gpt"
        || lower == "gemini"
}

fn extract_bold_phrases(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find("**") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("**") else {
            break;
        };
        let seg = after[..end].trim();
        if !seg.is_empty() {
            out.push(seg.to_string());
        }
        rest = &after[end + 2..];
    }
    out
}

fn is_noise_prompt_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if t.starts_with("--")
        || t.starts_with('{')
        || t.starts_with('}')
        || t.starts_with('|')
        || t.starts_with("http://")
        || t.starts_with("https://")
        || t.starts_with("file://")
        || t.starts_with("/*")
        || t.starts_with('*')
        || t.starts_with(":root")
        || t.starts_with(".dark")
    {
        return true;
    }
    if t.matches('｜').count() >= 2 || t.matches('|').count() >= 2 {
        return true;
    }
    let total_chars = t.chars().count();
    if total_chars >= 6 {
        let code_chars = t
            .chars()
            .filter(|c| {
                c.is_ascii_digit()
                    || matches!(
                        c,
                        '#' | ':'
                            | ';'
                            | '('
                            | ')'
                            | '{'
                            | '}'
                            | '['
                            | ']'
                            | '='
                            | '/'
                            | '\\'
                            | '<'
                            | '>'
                    )
            })
            .count();
        if code_chars * 100 / total_chars >= 45 {
            return true;
        }
    }
    false
}

/// Generates a concise, topic-focused summary for one conversation turn inside `对话大纲`,
/// pairing the user prompt with its assistant reply at zero LLM token cost.
pub fn summarize_turn_for_outline(
    user_prompt: &str,
    assistant_reply: Option<&str>,
    max_cols: usize,
) -> String {
    let cap = max_cols.max(8);

    // Stage 1: Prefer specific topic headings or bold outcome phrases from the assistant reply.
    if let Some(reply) = assistant_reply
        && !reply.trim().is_empty()
    {
        let mut in_fence = false;
        let mut non_code_lines: Vec<&str> = Vec::new();
        for raw_line in reply.lines() {
            let trimmed = raw_line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            non_code_lines.push(raw_line);
            if trimmed.starts_with('#') {
                let heading_raw = trimmed.trim_start_matches('#').trim();
                let plain = markdown_to_plain_text(heading_raw);
                let cand = clean_outline_topic(&plain);
                if cand.width() >= 4 && !is_generic_outline_topic(&cand) {
                    return truncate_display_width(&cand, cap);
                }
            }
        }

        for raw_line in non_code_lines.into_iter().take(15) {
            for bold in extract_bold_phrases(raw_line) {
                let plain = markdown_to_plain_text(&bold);
                let cand = clean_outline_topic(&plain);
                if cand.width() >= 6 && !is_generic_outline_topic(&cand) {
                    return truncate_display_width(&cand, cap);
                }
            }
        }
    }

    // Stage 2: Extract highest-signal intent clause from user prompt (filtering pasted code/tables/filler).
    let mut in_fence = false;
    let mut in_block_comment = false;
    let mut prose_lines = Vec::new();
    for raw_line in user_prompt.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if trimmed.contains("/*") && !trimmed.contains("*/") {
            in_block_comment = true;
            continue;
        }
        if in_block_comment {
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if in_fence || is_noise_prompt_line(trimmed) {
            continue;
        }
        prose_lines.push(trimmed);
    }

    const ACTION_KEYWORDS: &[&str] = &[
        "修改",
        "改成",
        "改为",
        "替代",
        "替换",
        "重设",
        "新增",
        "增加",
        "添加",
        "集成",
        "变成",
        "修复",
        "解决",
        "排查",
        "分析",
        "评估",
        "压缩",
        "切换",
        "配色",
        "主题",
        "大纲",
        "标签页",
        "删除",
        "复制",
        "光标",
        "邮箱",
        "产物",
        "todo",
        "token",
    ];
    const META_FEEDBACK: &[&str] = &[
        "好很多",
        "这个亮度",
        "太刺眼",
        "太粉色",
        "太偏白",
        "我是男的",
        "不要动手",
        "先分析",
        "不要修改",
        "保留这个",
        "参考这个",
        "辛苦",
    ];

    let joined_prose = prose_lines.join("\n");
    let mut best_score = i32::MIN;
    let mut best_clause: Option<String> = None;

    for (idx, raw_clause) in joined_prose
        .split(['\n', '。', '；', '！', '!', '？', '?', '，', ','])
        .enumerate()
    {
        let cleaned = clean_outline_topic(raw_clause);
        let w = cleaned.width();
        if w < 3 {
            continue;
        }
        let lower = cleaned.to_ascii_lowercase();
        let mut score: i32 = (idx.min(10)) as i32;
        if ACTION_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            score += 30;
        }
        if (6..=28).contains(&w) {
            score += 10;
        }
        if META_FEEDBACK.iter().any(|fb| cleaned.contains(fb)) {
            score -= 25;
        }
        if score > best_score {
            best_score = score;
            best_clause = Some(cleaned);
        }
    }

    let topic = best_clause.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        let fallback = clean_outline_topic(user_prompt);
        if fallback.is_empty() {
            "对话轮次".to_string()
        } else {
            fallback
        }
    });
    truncate_display_width(&topic, cap)
}

fn push_plain_blank_if_needed(lines: &mut Vec<String>) {
    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
        lines.push(String::new());
    }
}

fn strip_simple_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in raw.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else if ch == '>' && in_tag {
            in_tag = false;
            let tag = tag_buf.trim().trim_start_matches('/').to_ascii_lowercase();
            if tag == "br" || tag.starts_with("br ") || tag == "br/" {
                out.push('\n');
            }
        } else if in_tag {
            tag_buf.push(ch);
        } else {
            out.push(ch);
        }
    }
    if in_tag {
        out.push('<');
        out.push_str(&tag_buf);
    }
    out
}

fn collect_plain_inlines<'a>(node: &'a AstNode<'a>, out: &mut String) {
    for child in node.children() {
        match &child.data.borrow().value {
            NodeValue::Text(text) => out.push_str(text),
            NodeValue::Code(code) => out.push_str(&code.literal),
            NodeValue::Strong | NodeValue::Emph | NodeValue::Strikethrough => {
                collect_plain_inlines(child, out);
            }
            NodeValue::Link(link) => {
                let mut label = String::new();
                collect_plain_inlines(child, &mut label);
                let trimmed = label.trim();
                if trimmed.is_empty() {
                    if link.url.starts_with("http://") || link.url.starts_with("https://") {
                        out.push_str(&link.url);
                    }
                } else {
                    out.push_str(&label);
                    if (link.url.starts_with("http://") || link.url.starts_with("https://"))
                        && trimmed != link.url
                    {
                        out.push_str(&format!(" ({})", link.url));
                    }
                }
            }
            NodeValue::Image(img) => {
                let mut alt = String::new();
                collect_plain_inlines(child, &mut alt);
                let label = if alt.trim().is_empty() {
                    img.title.trim()
                } else {
                    alt.trim()
                };
                if !label.is_empty() {
                    out.push_str(label);
                }
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push('\n'),
            NodeValue::HtmlInline(raw) => out.push_str(&strip_simple_html_tags(raw)),
            _ => collect_plain_inlines(child, out),
        }
    }
}

fn render_plain_blocks<'a>(
    parent: &'a AstNode<'a>,
    indent: &str,
    mut first_prefix: Option<String>,
    lines: &mut Vec<String>,
) {
    for child in parent.children() {
        match &child.data.borrow().value {
            NodeValue::Paragraph => {
                let mut text = String::new();
                collect_plain_inlines(child, &mut text);
                for (i, seg) in text.split('\n').enumerate() {
                    let pfx = if i == 0 {
                        first_prefix.take().unwrap_or_else(|| indent.to_string())
                    } else {
                        indent.to_string()
                    };
                    lines.push(format!("{pfx}{seg}"));
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::Heading(_) => {
                push_plain_blank_if_needed(lines);
                let mut text = String::new();
                collect_plain_inlines(child, &mut text);
                for (i, seg) in text.split('\n').enumerate() {
                    let pfx = if i == 0 {
                        first_prefix.take().unwrap_or_else(|| indent.to_string())
                    } else {
                        indent.to_string()
                    };
                    lines.push(format!("{pfx}{seg}"));
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::List(list) => {
                if matches!(
                    parent.data.borrow().value,
                    NodeValue::Item(_) | NodeValue::TaskItem(_)
                ) && lines.last().is_some_and(|l| l.is_empty())
                {
                    lines.pop();
                }
                let mut index = list.start;
                for item in child.children() {
                    let (bullet, sub_indent) = match &item.data.borrow().value {
                        NodeValue::TaskItem(task) => {
                            if task.symbol.is_some() {
                                ("[✓] ".to_string(), format!("{indent}    "))
                            } else {
                                ("[ ] ".to_string(), format!("{indent}    "))
                            }
                        }
                        _ => match list.list_type {
                            ListType::Bullet => ("• ".to_string(), format!("{indent}  ")),
                            ListType::Ordered => {
                                let b = format!("{index}. ");
                                let pad = format!("{indent}{}", " ".repeat(b.len()));
                                index += 1;
                                (b, pad)
                            }
                        },
                    };
                    let before_len = lines.len();
                    render_plain_blocks(
                        item,
                        &sub_indent,
                        Some(format!("{indent}{bullet}")),
                        lines,
                    );
                    if lines.len() > before_len + 1 && lines.last().is_some_and(|l| l.is_empty()) {
                        lines.pop();
                    }
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::BlockQuote => {
                render_plain_blocks(child, indent, None, lines);
                push_plain_blank_if_needed(lines);
            }
            NodeValue::CodeBlock(cb) => {
                push_plain_blank_if_needed(lines);
                let trimmed = cb.literal.trim_end_matches('\n');
                for (i, code_line) in trimmed.split('\n').enumerate() {
                    let pfx = if i == 0 {
                        first_prefix.take().unwrap_or_else(|| indent.to_string())
                    } else {
                        indent.to_string()
                    };
                    lines.push(format!("{pfx}{code_line}"));
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::Table(_) => {
                push_plain_blank_if_needed(lines);
                for row_node in child.children() {
                    if matches!(row_node.data.borrow().value, NodeValue::TableRow(_)) {
                        let mut cells = Vec::new();
                        for cell_node in row_node.children() {
                            let mut cell = String::new();
                            collect_plain_inlines(cell_node, &mut cell);
                            cells.push(cell.replace('\n', " ").trim().to_string());
                        }
                        lines.push(format!("{indent}{}", cells.join("\t")));
                    }
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::ThematicBreak => {
                push_plain_blank_if_needed(lines);
            }
            NodeValue::HtmlBlock(html) => {
                for raw_line in html.literal.lines() {
                    let cleaned = strip_simple_html_tags(raw_line);
                    if !cleaned.trim().is_empty() {
                        lines.push(format!("{indent}{cleaned}"));
                    }
                }
                push_plain_blank_if_needed(lines);
            }
            _ => {
                let pfx = first_prefix.take();
                render_plain_blocks(child, indent, pfx, lines);
            }
        }
    }
}

/// Render Markdown and also return `[复制代码]` hit coordinates + raw fenced code strings.
pub fn render_markdown_with_meta(
    content: &str,
    width: u16,
    theme: Theme,
) -> (Vec<Line<'static>>, Vec<CodeBlockMeta>) {
    let arena = Arena::new();
    let options = markdown_options();

    let max_width = width.max(24) as usize;
    let root = parse_document(&arena, content, &options);
    let mut ctx = MdRenderer {
        theme,
        width: max_width,
        lines: Vec::new(),
        raw_code_blocks: Vec::new(),
    };

    ctx.render_blocks(root, "  ", None);

    // Trim trailing blank lines so the caller controls inter-message spacing cleanly.
    while ctx
        .lines
        .last()
        .is_some_and(|l| l.spans.iter().all(|s| s.content.trim().is_empty()))
    {
        ctx.lines.pop();
    }

    let wrapped = wrap_styled_lines(ctx.lines, max_width);
    let header_style = Style::default().fg(theme.border_dim);
    let btn_style = code_copy_btn_style(theme);
    let mut raw_iter = ctx.raw_code_blocks.into_iter();
    let mut code_blocks = Vec::new();

    for (line_offset, line) in wrapped.iter().enumerate() {
        let is_code_header = line
            .spans
            .iter()
            .any(|s| s.style == header_style && s.content.starts_with("╭─"));
        if is_code_header
            && let Some(btn_idx) = line
                .spans
                .iter()
                .position(|s| s.content.as_ref() == CODE_COPY_BTN && s.style == btn_style)
            && let Some(raw_code) = raw_iter.next()
        {
            let col_start: usize = line.spans[..btn_idx]
                .iter()
                .map(|s| s.content.width())
                .sum();
            let col_end = col_start + CODE_COPY_BTN.width();
            code_blocks.push(CodeBlockMeta {
                line_offset,
                col_start: col_start.min(u16::MAX as usize) as u16,
                col_end: col_end.min(u16::MAX as usize) as u16,
                raw_code,
            });
        }
    }

    (wrapped, code_blocks)
}

struct MdRenderer {
    theme: Theme,
    width: usize,
    lines: Vec<Line<'static>>,
    raw_code_blocks: Vec<String>,
}

impl MdRenderer {
    fn push_blank_if_needed(&mut self) {
        let is_empty_last = self
            .lines
            .last()
            .is_none_or(|l| l.spans.iter().all(|s| s.content.trim().is_empty()));
        if !is_empty_last {
            self.lines.push(Line::default());
        }
    }

    fn render_blocks<'a>(
        &mut self,
        parent: &'a AstNode<'a>,
        indent: &str,
        mut first_prefix: Option<(String, Style)>,
    ) {
        for child in parent.children() {
            let val = &child.data.borrow().value;
            match val {
                NodeValue::Paragraph => {
                    let base_style = Style::default().fg(self.theme.fg_primary);
                    let pfx = first_prefix.take();
                    self.render_inline_container(child, indent, pfx, base_style);
                    self.push_blank_if_needed();
                }
                NodeValue::Heading(h) => {
                    self.push_blank_if_needed();
                    let (marker, style) = match h.level {
                        1 => (
                            "▍ ",
                            Style::default()
                                .fg(self.theme.accent_brand)
                                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                        ),
                        2 => (
                            "▸ ",
                            Style::default()
                                .fg(self.theme.accent_soft)
                                .add_modifier(Modifier::BOLD),
                        ),
                        3 => (
                            "• ",
                            Style::default()
                                .fg(self.theme.accent_amber)
                                .add_modifier(Modifier::BOLD),
                        ),
                        _ => (
                            "  ",
                            Style::default()
                                .fg(self.theme.fg_primary)
                                .add_modifier(Modifier::BOLD),
                        ),
                    };
                    let pfx = Some((format!("{indent}{marker}"), style));
                    self.render_inline_container(child, indent, pfx, style);
                    self.push_blank_if_needed();
                }
                NodeValue::List(list) => {
                    let mut index = list.start;
                    for item in child.children() {
                        let (bullet, bullet_style, sub_indent) = match &item.data.borrow().value {
                            NodeValue::TaskItem(task) => {
                                if task.symbol.is_some() {
                                    (
                                        format!("{indent}[✓] "),
                                        Style::default()
                                            .fg(self.theme.accent_green)
                                            .add_modifier(Modifier::BOLD),
                                        format!("{indent}    "),
                                    )
                                } else {
                                    (
                                        format!("{indent}[ ] "),
                                        Style::default().fg(self.theme.fg_muted),
                                        format!("{indent}    "),
                                    )
                                }
                            }
                            _ => match list.list_type {
                                ListType::Bullet => (
                                    format!("{indent}• "),
                                    Style::default().fg(self.theme.accent_brand),
                                    format!("{indent}  "),
                                ),
                                ListType::Ordered => {
                                    let b = format!("{indent}{index}. ");
                                    let pad = " ".repeat(b.width());
                                    index += 1;
                                    (
                                        b,
                                        Style::default()
                                            .fg(self.theme.accent_amber)
                                            .add_modifier(Modifier::BOLD),
                                        pad,
                                    )
                                }
                            },
                        };

                        let before_len = self.lines.len();
                        self.render_blocks(item, &sub_indent, Some((bullet, bullet_style)));
                        // Compact tight lists: remove trailing blank line added by single-paragraph item
                        if self.lines.len() > before_len + 1
                            && self.lines.last().is_some_and(|l| {
                                l.spans.iter().all(|s| s.content.trim().is_empty())
                            })
                        {
                            self.lines.pop();
                        }
                    }
                    self.push_blank_if_needed();
                }
                NodeValue::BlockQuote => {
                    let quote_indent = format!("{indent}▎ ");
                    let start_idx = self.lines.len();
                    self.render_blocks(child, &quote_indent, None);
                    for line in &mut self.lines[start_idx..] {
                        for span in &mut line.spans {
                            if span.content.contains('▎') {
                                span.style = Style::default().fg(self.theme.accent_soft);
                            } else if span.style.fg == Some(self.theme.fg_primary) {
                                span.style = span
                                    .style
                                    .fg(self.theme.fg_secondary)
                                    .add_modifier(Modifier::ITALIC);
                            }
                        }
                    }
                    self.push_blank_if_needed();
                }
                NodeValue::CodeBlock(cb) => {
                    let lang = cb.info.split_whitespace().next().unwrap_or("");
                    self.render_code_block(indent, lang, &cb.literal);
                    self.push_blank_if_needed();
                }
                NodeValue::Table(table) => {
                    self.render_table(indent, child, &table.alignments);
                    self.push_blank_if_needed();
                }
                NodeValue::ThematicBreak => {
                    let rule_w = self.width.saturating_sub(indent.width()).max(8);
                    self.lines.push(Line::from(vec![
                        Span::raw(indent.to_string()),
                        Span::styled(
                            "─".repeat(rule_w),
                            Style::default().fg(self.theme.border_dim),
                        ),
                    ]));
                    self.push_blank_if_needed();
                }
                NodeValue::HtmlBlock(html) => {
                    for raw_line in html.literal.lines() {
                        self.lines.push(Line::from(vec![
                            Span::raw(indent.to_string()),
                            Span::styled(
                                raw_line.to_string(),
                                Style::default().fg(self.theme.fg_muted),
                            ),
                        ]));
                    }
                }
                _ => {
                    let pfx = first_prefix.take();
                    self.render_blocks(child, indent, pfx);
                }
            }
        }
    }

    fn render_inline_container<'a>(
        &mut self,
        container: &'a AstNode<'a>,
        indent: &str,
        first_prefix: Option<(String, Style)>,
        base_style: Style,
    ) {
        let mut current_spans: Vec<Span<'static>> = Vec::new();
        if let Some((pfx, pfx_style)) = first_prefix {
            current_spans.push(Span::styled(pfx, pfx_style));
        } else {
            current_spans.push(Span::raw(indent.to_string()));
        }

        self.collect_inlines(container, base_style, indent, &mut current_spans);
        if !current_spans.is_empty() {
            self.lines.push(Line::from(current_spans));
        }
    }

    fn collect_inlines<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        style: Style,
        indent: &str,
        current_spans: &mut Vec<Span<'static>>,
    ) {
        for child in node.children() {
            match &child.data.borrow().value {
                NodeValue::Text(text) => {
                    current_spans.push(Span::styled(text.to_string(), style));
                }
                NodeValue::Code(code) => {
                    let code_style = style
                        .fg(self.theme.accent_amber)
                        .add_modifier(Modifier::BOLD);
                    current_spans.push(Span::styled(code.literal.clone(), code_style));
                }
                NodeValue::Strong => {
                    let strong_style = style.fg(self.theme.fg_bold).add_modifier(Modifier::BOLD);
                    self.collect_inlines(child, strong_style, indent, current_spans);
                }
                NodeValue::Emph => {
                    let emph_style = style.add_modifier(Modifier::ITALIC);
                    self.collect_inlines(child, emph_style, indent, current_spans);
                }
                NodeValue::Strikethrough => {
                    let strike_style = style
                        .fg(self.theme.fg_muted)
                        .add_modifier(Modifier::CROSSED_OUT);
                    self.collect_inlines(child, strike_style, indent, current_spans);
                }
                NodeValue::Link(link) => {
                    let link_style = Style::default()
                        .fg(self.theme.accent_brand)
                        .add_modifier(Modifier::UNDERLINED);
                    let mut label_spans = Vec::new();
                    self.collect_inlines(child, link_style, indent, &mut label_spans);
                    let label_plain: String = label_spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                        .trim()
                        .to_string();
                    current_spans.extend(label_spans);

                    // Hide verbose local file:// URIs; only show external http(s) URL if distinct from label
                    if (link.url.starts_with("http://") || link.url.starts_with("https://"))
                        && label_plain != link.url
                    {
                        current_spans.push(Span::styled(
                            format!(" ({})", link.url),
                            Style::default().fg(self.theme.fg_muted),
                        ));
                    }
                }
                NodeValue::Image(img) => {
                    let mut alt_spans = Vec::new();
                    self.collect_inlines(
                        child,
                        Style::default().fg(self.theme.accent_soft),
                        indent,
                        &mut alt_spans,
                    );
                    current_spans.push(Span::styled(
                        "[图片: ",
                        Style::default().fg(self.theme.accent_soft),
                    ));
                    if alt_spans.is_empty() {
                        current_spans.push(Span::styled(
                            img.title.clone(),
                            Style::default().fg(self.theme.accent_soft),
                        ));
                    } else {
                        current_spans.extend(alt_spans);
                    }
                    current_spans.push(Span::styled(
                        "]",
                        Style::default().fg(self.theme.accent_soft),
                    ));
                }
                NodeValue::SoftBreak | NodeValue::LineBreak => {
                    let finished = std::mem::take(current_spans);
                    self.lines.push(Line::from(finished));
                    current_spans.push(Span::raw(indent.to_string()));
                }
                NodeValue::HtmlInline(raw) => {
                    current_spans.push(Span::styled(
                        raw.clone(),
                        Style::default().fg(self.theme.fg_muted),
                    ));
                }
                _ => {
                    self.collect_inlines(child, style, indent, current_spans);
                }
            }
        }
    }

    fn render_code_block(&mut self, indent: &str, lang: &str, code: &str) {
        let box_w = self.width.saturating_sub(indent.width()).max(16);
        let border_style = Style::default().fg(self.theme.border_dim);
        let btn_w = CODE_COPY_BTN.width();
        let right_cap = " ─╮";
        let right_cap_w = right_cap.width();
        let raw_lang = if lang.is_empty() { "code" } else { lang };
        let max_lang_w = box_w.saturating_sub(btn_w + right_cap_w + 5);
        let mut short_lang = String::new();
        let mut lang_w = 0usize;
        for ch in raw_lang.chars() {
            let cw = ch.width().unwrap_or(0);
            if lang_w + cw > max_lang_w {
                break;
            }
            short_lang.push(ch);
            lang_w += cw;
        }

        let prefix = if short_lang.is_empty() {
            "╭─ ".to_string()
        } else {
            format!("╭─ {short_lang} ")
        };
        let rem = box_w.saturating_sub(prefix.width() + btn_w + right_cap_w);
        let left_header = if rem >= 2 {
            format!("{prefix}{} ", "─".repeat(rem - 1))
        } else {
            format!("{prefix}{}", "─".repeat(rem))
        };

        self.raw_code_blocks
            .push(code.trim_end_matches('\n').to_string());
        self.lines.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(left_header, border_style),
            Span::styled(CODE_COPY_BTN, code_copy_btn_style(self.theme)),
            Span::styled(right_cap, border_style),
        ]));

        let (ss, dark_theme, light_theme) = syntect_resources();
        let syn_theme = if self.theme.is_light {
            light_theme
        } else {
            dark_theme
        };
        let syntax = if lang.is_empty() {
            ss.find_syntax_plain_text()
        } else {
            ss.find_syntax_by_token(lang)
                .unwrap_or_else(|| ss.find_syntax_plain_text())
        };
        let mut highlighter = HighlightLines::new(syntax, syn_theme);

        let inner_w = box_w.saturating_sub(4).max(1);
        let indent_chars: Vec<(char, Style)> =
            indent.chars().map(|c| (c, Style::default())).collect();
        let left_edge: [(char, Style); 2] = [('│', border_style), (' ', border_style)];
        let right_edge: [(char, Style); 2] = [(' ', border_style), ('│', border_style)];

        let flush_boxed_row = |code_chars: &[(char, Style)],
                               used_w: usize,
                               out: &mut Vec<Line<'static>>| {
            let pad = inner_w.saturating_sub(used_w);
            let mut row = Vec::with_capacity(
                indent_chars.len() + left_edge.len() + code_chars.len() + pad + right_edge.len(),
            );
            row.extend_from_slice(&indent_chars);
            row.extend_from_slice(&left_edge);
            row.extend_from_slice(code_chars);
            row.extend(std::iter::repeat_n((' ', Style::default()), pad));
            row.extend_from_slice(&right_edge);
            out.push(chars_to_line(&row));
        };

        let trimmed_code = code.trim_end_matches('\n');
        let raw_lines: Vec<&str> = if trimmed_code.is_empty() {
            vec![""]
        } else {
            trimmed_code.split('\n').collect()
        };

        for raw_line in raw_lines {
            let expanded = raw_line.replace('\t', "    ");
            let mut line_chars: Vec<(char, Style)> = Vec::with_capacity(expanded.len());
            if let Ok(ranges) = highlighter.highlight_line(&expanded, ss) {
                for (syn_style, piece) in ranges {
                    let fg = Color::Rgb(
                        syn_style.foreground.r,
                        syn_style.foreground.g,
                        syn_style.foreground.b,
                    );
                    let st = Style::default().fg(fg);
                    for ch in piece.chars() {
                        if ch != '\r' {
                            line_chars.push((ch, st));
                        }
                    }
                }
            } else {
                let st = Style::default().fg(self.theme.fg_primary);
                for ch in expanded.chars() {
                    if ch != '\r' {
                        line_chars.push((ch, st));
                    }
                }
            }

            if line_chars.is_empty() {
                flush_boxed_row(&[], 0, &mut self.lines);
                continue;
            }

            let mut chunk: Vec<(char, Style)> = Vec::new();
            let mut cur_w = 0usize;
            for (ch, st) in line_chars {
                let cw = ch.width().unwrap_or(0);
                if cur_w + cw > inner_w && cur_w > 0 {
                    flush_boxed_row(&chunk, cur_w, &mut self.lines);
                    chunk.clear();
                    cur_w = 0;
                }
                chunk.push((ch, st));
                cur_w += cw;
            }
            if !chunk.is_empty() {
                flush_boxed_row(&chunk, cur_w, &mut self.lines);
            }
        }

        let bottom = format!("╰{}╯", "─".repeat(box_w.saturating_sub(2)));
        self.lines.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(bottom, border_style),
        ]));
    }

    fn collect_table_cell_inlines<'a>(
        &self,
        node: &'a AstNode<'a>,
        style: Style,
        lines: &mut Vec<Vec<Span<'static>>>,
        current: &mut Vec<Span<'static>>,
    ) {
        for child in node.children() {
            match &child.data.borrow().value {
                NodeValue::Text(text) => {
                    current.push(Span::styled(text.replace('\t', " "), style));
                }
                NodeValue::Code(code) => {
                    let code_style = style
                        .fg(self.theme.accent_amber)
                        .add_modifier(Modifier::BOLD);
                    current.push(Span::styled(code.literal.replace('\t', " "), code_style));
                }
                NodeValue::Strong => {
                    let strong_style = style.fg(self.theme.fg_bold).add_modifier(Modifier::BOLD);
                    self.collect_table_cell_inlines(child, strong_style, lines, current);
                }
                NodeValue::Emph => {
                    let emph_style = style.add_modifier(Modifier::ITALIC);
                    self.collect_table_cell_inlines(child, emph_style, lines, current);
                }
                NodeValue::Strikethrough => {
                    let strike_style = style
                        .fg(self.theme.fg_muted)
                        .add_modifier(Modifier::CROSSED_OUT);
                    self.collect_table_cell_inlines(child, strike_style, lines, current);
                }
                NodeValue::Link(link) => {
                    let link_style = style
                        .fg(self.theme.accent_brand)
                        .add_modifier(Modifier::UNDERLINED);
                    let mut label_lines = Vec::new();
                    let mut label_cur = Vec::new();
                    self.collect_table_cell_inlines(
                        child,
                        link_style,
                        &mut label_lines,
                        &mut label_cur,
                    );
                    let had_text = label_lines
                        .iter()
                        .chain(std::iter::once(&label_cur))
                        .flatten()
                        .any(|s| !s.content.trim().is_empty());
                    if had_text {
                        for l in label_lines {
                            current.extend(l);
                            lines.push(std::mem::take(current));
                        }
                        current.extend(label_cur);
                    } else if !link.url.trim().is_empty() {
                        current.push(Span::styled(link.url.clone(), link_style));
                    }
                }
                NodeValue::SoftBreak => {
                    current.push(Span::styled(" ".to_string(), style));
                }
                NodeValue::LineBreak => {
                    lines.push(std::mem::take(current));
                }
                NodeValue::HtmlInline(raw) => {
                    let norm = raw.trim().to_ascii_lowercase();
                    if matches!(norm.as_str(), "<br>" | "<br/>" | "<br />") {
                        lines.push(std::mem::take(current));
                    } else {
                        current.push(Span::styled(
                            raw.replace('\t', " "),
                            Style::default().fg(self.theme.fg_muted),
                        ));
                    }
                }
                _ => {
                    self.collect_table_cell_inlines(child, style, lines, current);
                }
            }
        }
    }

    fn render_table<'a>(
        &mut self,
        indent: &str,
        table_node: &'a AstNode<'a>,
        alignments: &[TableAlignment],
    ) {
        let mut rows: Vec<(bool, Vec<Vec<Line<'static>>>)> = Vec::new();
        let mut col_count = 0usize;

        for row_node in table_node.children() {
            let is_header = matches!(row_node.data.borrow().value, NodeValue::TableRow(true));
            let base_style = if is_header {
                Style::default()
                    .fg(self.theme.accent_brand)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(self.theme.fg_primary)
            };
            let mut cells = Vec::new();
            for cell_node in row_node.children() {
                let mut logical_lines: Vec<Vec<Span<'static>>> = Vec::new();
                let mut current: Vec<Span<'static>> = Vec::new();
                self.collect_table_cell_inlines(
                    cell_node,
                    base_style,
                    &mut logical_lines,
                    &mut current,
                );
                logical_lines.push(current);
                let trimmed_lines: Vec<Line<'static>> = logical_lines
                    .into_iter()
                    .map(trim_logical_cell_line)
                    .collect();
                cells.push(trimmed_lines);
            }
            col_count = col_count.max(cells.len());
            rows.push((is_header, cells));
        }

        if col_count == 0 || rows.is_empty() {
            return;
        }

        let mut eff_indent = indent;
        let mut pad_each = 1usize;
        if self.width < eff_indent.width() + 1 + 5 * col_count {
            pad_each = 0;
        }
        if self.width < eff_indent.width() + 1 + (2 * pad_each + 1) * col_count + 2 * col_count {
            eff_indent = "";
        }
        let overhead = eff_indent.width() + 1 + (2 * pad_each + 1) * col_count;

        // Pathological narrow fallback: stack each row cleanly within terminal width
        if self.width < overhead + 2 * col_count {
            let max_w = self.width.saturating_sub(eff_indent.width()).max(4);
            let headers = rows
                .first()
                .filter(|(is_h, _)| *is_h)
                .map(|(_, c)| c.clone());
            for (r_idx, (is_header, cells)) in rows.iter().enumerate() {
                if *is_header && r_idx == 0 {
                    continue;
                }
                for (c_idx, cell_lines) in cells.iter().enumerate() {
                    let label = headers
                        .as_ref()
                        .and_then(|h| h.get(c_idx))
                        .and_then(|ls| ls.first())
                        .cloned();
                    for (l_idx, cell_line) in cell_lines.iter().enumerate() {
                        let mut spans = vec![Span::raw(eff_indent.to_string())];
                        if l_idx == 0
                            && let Some(ref hline) = label
                        {
                            spans.extend(hline.spans.clone());
                            spans
                                .push(Span::styled(": ", Style::default().fg(self.theme.fg_muted)));
                        }
                        spans.extend(cell_line.spans.clone());
                        wrap_table_cell_line(Line::from(spans), max_w, &mut self.lines);
                    }
                }
                if r_idx + 1 < rows.len() {
                    let rule_w = self.width.saturating_sub(eff_indent.width()).max(4);
                    self.lines.push(Line::from(vec![
                        Span::raw(eff_indent.to_string()),
                        Span::styled(
                            "─".repeat(rule_w),
                            Style::default().fg(self.theme.border_dim),
                        ),
                    ]));
                }
            }
            return;
        }

        let available = self.width - overhead;
        let mut natural = vec![2usize; col_count];
        for (_, cells) in &rows {
            for (c_idx, cell_lines) in cells.iter().enumerate() {
                for l in cell_lines {
                    natural[c_idx] = natural[c_idx].max(line_display_width(l));
                }
            }
        }
        let col_widths = compute_table_col_widths(&natural, available);

        let wrapped_rows: Vec<(bool, Vec<Vec<Line<'static>>>)> = rows
            .into_iter()
            .map(|(is_header, cells)| {
                let mut wrapped_cells = Vec::with_capacity(col_count);
                for (c_idx, col_w) in col_widths.iter().enumerate() {
                    let mut wrapped = Vec::new();
                    if let Some(cell_lines) = cells.get(c_idx) {
                        for logical_line in cell_lines {
                            if logical_line.spans.is_empty()
                                || line_display_width(logical_line) == 0
                            {
                                wrapped.push(Line::default());
                            } else {
                                wrap_table_cell_line(logical_line.clone(), *col_w, &mut wrapped);
                            }
                        }
                    }
                    if wrapped.is_empty() {
                        wrapped.push(Line::default());
                    }
                    wrapped_cells.push(wrapped);
                }
                (is_header, wrapped_cells)
            })
            .collect();

        let frame_style = Style::default().fg(self.theme.fg_muted);
        let row_sep_style = Style::default().fg(self.theme.border_dim);
        let draw_sep = |left: &str, mid: &str, right: &str, st: Style| -> Line<'static> {
            let parts: Vec<String> = col_widths
                .iter()
                .map(|w| "─".repeat(*w + 2 * pad_each))
                .collect();
            Line::from(vec![
                Span::raw(eff_indent.to_string()),
                Span::styled(format!("{left}{}{right}", parts.join(mid)), st),
            ])
        };

        self.lines.push(draw_sep("┌", "┬", "┐", frame_style));

        let row_count = wrapped_rows.len();
        for (r_idx, (is_header, row_cells)) in wrapped_rows.iter().enumerate() {
            let row_height = row_cells.iter().map(|c| c.len()).max().unwrap_or(1).max(1);
            for v_idx in 0..row_height {
                let mut spans = vec![
                    Span::raw(eff_indent.to_string()),
                    Span::styled("│", frame_style),
                ];
                for (c_idx, col_w) in col_widths.iter().enumerate() {
                    let align = alignments
                        .get(c_idx)
                        .copied()
                        .unwrap_or(TableAlignment::None);
                    let sub_line = row_cells.get(c_idx).and_then(|lines| lines.get(v_idx));
                    let used_w = sub_line.map_or(0, line_display_width);
                    let rem = col_w.saturating_sub(used_w);
                    let (left_fill, right_fill) = match align {
                        TableAlignment::Center => (rem / 2, rem - rem / 2),
                        TableAlignment::Right => (rem, 0),
                        TableAlignment::None | TableAlignment::Left => (0, rem),
                    };
                    let lpad = pad_each + left_fill;
                    let rpad = right_fill + pad_each;
                    if lpad > 0 {
                        spans.push(Span::raw(" ".repeat(lpad)));
                    }
                    if let Some(l) = sub_line {
                        spans.extend(l.spans.iter().cloned());
                    }
                    if rpad > 0 {
                        spans.push(Span::raw(" ".repeat(rpad)));
                    }
                    spans.push(Span::styled("│", frame_style));
                }
                self.lines.push(Line::from(spans));
            }

            if r_idx + 1 < row_count {
                let sep_st = if *is_header {
                    frame_style
                } else {
                    row_sep_style
                };
                self.lines.push(draw_sep("├", "┼", "┤", sep_st));
            }
        }

        self.lines.push(draw_sep("└", "┴", "┘", frame_style));
    }
}

fn trim_logical_cell_line(mut spans: Vec<Span<'static>>) -> Line<'static> {
    while let Some(first) = spans.first_mut() {
        let trimmed = first.content.trim_start_matches(char::is_whitespace);
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            if trimmed.len() != first.content.len() {
                first.content = std::borrow::Cow::Owned(trimmed.to_string());
            }
            break;
        }
    }
    while let Some(last) = spans.last_mut() {
        let trimmed = last.content.trim_end_matches(char::is_whitespace);
        if trimmed.is_empty() {
            spans.pop();
        } else {
            if trimmed.len() != last.content.len() {
                last.content = std::borrow::Cow::Owned(trimmed.to_string());
            }
            break;
        }
    }
    Line::from(spans)
}

/// Allocates terminal widths across table columns via iterative water-filling:
/// compact columns receive their full natural width while excess width is split
/// smoothly among wider columns proportional to `sqrt(natural_width)`.
fn compute_table_col_widths(natural: &[usize], available: usize) -> Vec<usize> {
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    if natural.iter().sum::<usize>() <= available {
        return natural.to_vec();
    }

    let floor_w = (available / n).clamp(2, 6);
    let mut widths = vec![0usize; n];
    let mut locked = vec![false; n];
    let mut remaining = available;
    let mut unlocked_count = n;

    while unlocked_count > 0 {
        let share = remaining / unlocked_count;
        let mut newly_locked = false;
        for i in 0..n {
            if !locked[i] && natural[i] <= share {
                let w = natural[i].max(floor_w).min(remaining);
                widths[i] = w;
                locked[i] = true;
                remaining = remaining.saturating_sub(w);
                unlocked_count -= 1;
                newly_locked = true;
            }
        }
        if !newly_locked {
            break;
        }
    }

    if unlocked_count == 0 {
        // Give any rounding surplus to the widest column so total matches `available` when possible.
        if remaining > 0
            && let Some((max_i, _)) = natural.iter().enumerate().max_by_key(|&(_, &v)| v)
        {
            widths[max_i] += remaining;
        }
        return widths;
    }

    let base_sum = unlocked_count * floor_w;
    let extra = remaining.saturating_sub(base_sum);
    let mut weights: Vec<(usize, f64)> = (0..n)
        .filter(|&i| !locked[i])
        .map(|i| (i, (natural[i].max(1) as f64).sqrt()))
        .collect();
    let total_weight: f64 = weights.iter().map(|(_, wt)| *wt).sum::<f64>().max(1e-9);

    let mut fracs: Vec<(usize, f64)> = Vec::with_capacity(weights.len());
    let mut assigned_extra = 0usize;
    for (i, wt) in weights.drain(..) {
        let exact = (extra as f64) * (wt / total_weight);
        let add = (exact.floor() as usize).min(extra - assigned_extra);
        widths[i] = floor_w + add;
        assigned_extra += add;
        fracs.push((i, exact - exact.floor()));
    }

    let mut leftover = extra.saturating_sub(assigned_extra);
    fracs.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    for (i, _) in fracs {
        if leftover == 0 {
            break;
        }
        widths[i] += 1;
        leftover -= 1;
    }

    widths
}

/// Wraps styled `Line`s to `max_width` terminal columns with CJK-aware + kinsoku + English word-wrap,
/// preserving hanging indents for bullets, ordered lists, blockquotes, thinking blocks, and code blocks.
///
/// Why custom wrapping instead of Ratatui's `Paragraph::wrap`?
/// Ratatui's built-in `WordWrapper` splits words strictly on ASCII whitespace. In mixed Chinese + English
/// text (e.g. `"  • 在 Ratatui 中，边框不是强制的基础结构……"`), any unbroken 30–50 character Chinese
/// clause after a space is treated by `WordWrapper` as one giant indivisible word, forcing the current
/// line to break prematurely while dozens of columns remain empty on the right!
pub fn wrap_styled_lines(lines: Vec<Line<'static>>, max_width: usize) -> Vec<Line<'static>> {
    if max_width < 8 {
        return lines;
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        wrap_single_line(line, max_width, &mut out);
    }
    out
}

fn line_display_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|s| s.content.width()).sum()
}

#[derive(Clone)]
struct WrapToken {
    chars: Vec<(char, Style)>,
    width: usize,
    is_space: bool,
}

fn wrap_single_line(line: Line<'static>, max_width: usize, out: &mut Vec<Line<'static>>) {
    if line.spans.is_empty() {
        out.push(Line::default());
        return;
    }
    let total_w = line_display_width(&line);
    if total_w <= max_width {
        out.push(line);
        return;
    }

    let (cont_prefix, cont_w, is_code_line) = detect_continuation_prefix(&line, max_width);
    wrap_line_with_prefix(line, max_width, cont_prefix, cont_w, is_code_line, out);
}

fn wrap_table_cell_line(line: Line<'static>, col_w: usize, out: &mut Vec<Line<'static>>) {
    let max_width = col_w.max(2);
    if line.spans.is_empty() {
        out.push(Line::default());
        return;
    }
    if line_display_width(&line) <= max_width {
        out.push(line);
        return;
    }
    wrap_line_with_prefix(line, max_width, Vec::new(), 0, false, out);
}

fn wrap_line_with_prefix(
    line: Line<'static>,
    max_width: usize,
    cont_prefix: Vec<(char, Style)>,
    cont_w: usize,
    is_code_line: bool,
    out: &mut Vec<Line<'static>>,
) {
    let total_w = line_display_width(&line);
    let mut flat: Vec<(char, Style)> = Vec::with_capacity(total_w);
    for span in &line.spans {
        for ch in span.content.chars() {
            flat.push((ch, span.style));
        }
    }
    if flat.is_empty() {
        out.push(Line::default());
        return;
    }

    let tokens = tokenize_for_cjk_wrap(&flat, cont_w, is_code_line);
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut cur_w = 0usize;
    let mut on_first_line = true;

    for tok in tokens {
        if tok.is_space && !is_code_line {
            // Skip spaces that would land right at the start of a wrapped continuation line
            if !on_first_line && cur_w <= cont_w {
                continue;
            }
            if cur_w + tok.width <= max_width {
                current.extend(tok.chars);
                cur_w += tok.width;
            } else {
                trim_trailing_ascii_spaces(&mut current, cont_w, is_code_line);
                out.push(chars_to_line(&current));
                current = cont_prefix.clone();
                cur_w = cont_w;
                on_first_line = false;
            }
            continue;
        }

        if cur_w + tok.width <= max_width {
            current.extend(tok.chars);
            cur_w += tok.width;
            continue;
        }

        // If moving this token to a new continuation line lets it fit cleanly (and current line already has content beyond indent), wrap before token!
        if cur_w > cont_w && cont_w + tok.width <= max_width {
            trim_trailing_ascii_spaces(&mut current, cont_w, is_code_line);
            out.push(chars_to_line(&current));
            current = cont_prefix.clone();
            cur_w = cont_w;
            on_first_line = false;
            current.extend(tok.chars);
            cur_w += tok.width;
            continue;
        }

        // Overlong single token (e.g. long URL/identifier or code line): split character-by-character right at max_width
        for (ch, st) in tok.chars {
            let cw = ch.width().unwrap_or(0);
            if cur_w + cw > max_width && cur_w > 0 {
                trim_trailing_ascii_spaces(&mut current, cont_w, is_code_line);
                out.push(chars_to_line(&current));
                current = cont_prefix.clone();
                cur_w = cont_w;
                on_first_line = false;
                if ch == ' ' && !is_code_line && cur_w == cont_w {
                    continue;
                }
            }
            current.push((ch, st));
            cur_w += cw;
        }
    }

    if !current.is_empty() {
        trim_trailing_ascii_spaces(&mut current, cont_w, is_code_line);
        out.push(chars_to_line(&current));
    }
}

fn trim_trailing_ascii_spaces(
    chars: &mut Vec<(char, Style)>,
    keep_min_width: usize,
    is_code_line: bool,
) {
    if is_code_line {
        return;
    }
    let mut total_w: usize = chars.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
    while total_w > keep_min_width && chars.last().is_some_and(|(c, _)| *c == ' ') {
        chars.pop();
        total_w = total_w.saturating_sub(1);
    }
}

fn chars_to_line(chars: &[(char, Style)]) -> Line<'static> {
    if chars.is_empty() {
        return Line::default();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut cur_style = chars[0].1;

    for &(ch, st) in chars {
        if st == cur_style {
            buf.push(ch);
        } else {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), cur_style));
            }
            cur_style = st;
            buf.push(ch);
        }
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur_style));
    }
    Line::from(spans)
}

/// Computes `(continuation_prefix_chars, continuation_width, is_code_line)` for wrapped lines.
fn detect_continuation_prefix(
    line: &Line<'static>,
    max_width: usize,
) -> (Vec<(char, Style)>, usize, bool) {
    let max_indent = (max_width / 3).max(2);

    // 1. Code block interior line: `indent` + `"│ "`
    if line.spans.len() >= 2
        && line.spans[0].content.chars().all(|c| c == ' ')
        && line.spans[1].content.as_ref() == "│ "
    {
        let mut pfx = Vec::new();
        for span in &line.spans[..2] {
            for ch in span.content.chars() {
                pfx.push((ch, span.style));
            }
        }
        let w: usize = pfx.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
        if w <= max_indent {
            return (pfx, w, true);
        }
    }

    // 2. Thinking block line: `"    │ ..."`
    if let Some(first) = line.spans.first()
        && let Some(idx) = first.content.find("│ ")
        && first.content[..idx].chars().all(|c| c == ' ')
    {
        let end = idx + "│ ".len();
        let prefix_str = &first.content[..end];
        let w = prefix_str.width();
        if w <= max_indent {
            let pfx = prefix_str.chars().map(|c| (c, first.style)).collect();
            return (pfx, w, false);
        }
    }

    // 3. Blockquote line (`"  ▎ "` or `"  ▎ • "`): keep `"▎ "` bar and pad any inner list marker with spaces
    if let Some(first) = line.spans.first()
        && first.content.contains('▎')
    {
        let w = first.content.width();
        if w <= max_indent {
            let mut pfx = Vec::new();
            let mut seen_bar = false;
            for ch in first.content.chars() {
                if ch == '▎' {
                    seen_bar = true;
                    pfx.push(('▎', first.style));
                } else if !seen_bar || ch == ' ' {
                    pfx.push((' ', first.style));
                } else {
                    let cw = ch.width().unwrap_or(1);
                    for _ in 0..cw {
                        pfx.push((' ', Style::default()));
                    }
                }
            }
            return (pfx, w, false);
        }
    }

    // 4. Bullet / ordered / task / heading / paragraph first span prefix
    if let Some(first) = line.spans.first() {
        let s = first.content.as_ref();
        if is_structural_marker_prefix(s) {
            let w = s.width().min(max_indent);
            let pfx = (0..w).map(|_| (' ', Style::default())).collect();
            return (pfx, w, false);
        }
        let leading_spaces = s.chars().take_while(|c| *c == ' ').count().min(max_indent);
        if leading_spaces > 0 {
            let pfx = (0..leading_spaces)
                .map(|_| (' ', Style::default()))
                .collect();
            return (pfx, leading_spaces, false);
        }
    }

    (Vec::new(), 0, false)
}

fn is_structural_marker_prefix(s: &str) -> bool {
    let trimmed = s.trim_start_matches(' ');
    if trimmed.is_empty() {
        return !s.is_empty();
    }
    if matches!(trimmed, "• " | "▍ " | "▸ " | "[✓] " | "[ ] " | "│ ") {
        return true;
    }
    if let Some(num_part) = trimmed.strip_suffix(". ")
        && !num_part.is_empty()
        && num_part.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

fn tokenize_for_cjk_wrap(
    flat: &[(char, Style)],
    prefix_cols: usize,
    is_code_line: bool,
) -> Vec<WrapToken> {
    let mut tokens: Vec<WrapToken> = Vec::new();
    let n = flat.len();
    let mut i = 0usize;

    // Keep the structural leading prefix on line 1 intact as the first token
    if prefix_cols > 0 {
        let mut pfx_chars = Vec::new();
        let mut pw = 0usize;
        while i < n && pw < prefix_cols {
            let cw = flat[i].0.width().unwrap_or(0);
            if pw + cw > prefix_cols {
                break;
            }
            pfx_chars.push(flat[i]);
            pw += cw;
            i += 1;
        }
        if !pfx_chars.is_empty() {
            tokens.push(WrapToken {
                chars: pfx_chars,
                width: pw,
                is_space: false,
            });
        }
    }

    if is_code_line {
        // Inside code blocks, break at spaces or CJK chars while preserving exact spacing
        while i < n {
            let (ch, st) = flat[i];
            let cw = ch.width().unwrap_or(0);
            if ch == ' ' || ch == '\t' {
                tokens.push(WrapToken {
                    chars: vec![(ch, st)],
                    width: cw,
                    is_space: true,
                });
                i += 1;
            } else if is_cjk_breakable(ch) {
                tokens.push(WrapToken {
                    chars: vec![(ch, st)],
                    width: cw,
                    is_space: false,
                });
                i += 1;
            } else {
                let mut word = vec![(ch, st)];
                let mut ww = cw;
                i += 1;
                while i < n && flat[i].0 != ' ' && flat[i].0 != '\t' && !is_cjk_breakable(flat[i].0)
                {
                    let w2 = flat[i].0.width().unwrap_or(0);
                    word.push(flat[i]);
                    ww += w2;
                    i += 1;
                    if matches!(word.last().map(|x| x.0), Some('/' | '-' | '_')) && ww >= 8 {
                        break;
                    }
                }
                tokens.push(WrapToken {
                    chars: word,
                    width: ww,
                    is_space: false,
                });
            }
        }
        return tokens;
    }

    while i < n {
        let (ch, st) = flat[i];
        let cw = ch.width().unwrap_or(0);

        // 1. Whitespace run
        if ch == ' ' || ch == '\t' {
            let mut sp = vec![(ch, st)];
            let mut sw = cw;
            i += 1;
            while i < n && (flat[i].0 == ' ' || flat[i].0 == '\t') {
                sw += flat[i].0.width().unwrap_or(0);
                sp.push(flat[i]);
                i += 1;
            }
            tokens.push(WrapToken {
                chars: sp,
                width: sw,
                is_space: true,
            });
            continue;
        }

        // 2. CJK / Fullwidth character (with opening + closing kinsoku punctuation attachment)
        if is_cjk_breakable(ch) {
            let mut unit = vec![(ch, st)];
            let mut uw = cw;
            i += 1;

            // Opening CJK bracket/quote stays attached to the following char so it isn't orphaned at line end
            if is_opening_cjk_punct(ch) && i < n && flat[i].0 != ' ' {
                let nc = flat[i];
                uw += nc.0.width().unwrap_or(0);
                unit.push(nc);
                i += 1;
            }

            // Closing punctuation attaches to this character so it never starts a new line
            while i < n && is_closing_kinsoku_punct(flat[i].0) && uw <= 6 {
                let nc = flat[i];
                uw += nc.0.width().unwrap_or(0);
                unit.push(nc);
                i += 1;
            }

            tokens.push(WrapToken {
                chars: unit,
                width: uw,
                is_space: false,
            });
            continue;
        }

        // 3. Narrow / ASCII word (break before CJK or whitespace, soft-break long paths after '/' or '-')
        let mut word = vec![(ch, st)];
        let mut ww = cw;
        i += 1;
        while i < n && flat[i].0 != ' ' && flat[i].0 != '\t' && !is_cjk_breakable(flat[i].0) {
            let nc = flat[i];
            ww += nc.0.width().unwrap_or(0);
            word.push(nc);
            i += 1;
            if matches!(nc.0, '/' | '-') && ww >= 10 {
                break;
            }
        }
        // Attach trailing CJK closing punctuation (e.g. `Ratatui，` or `ui.rs。`) so punctuation isn't orphaned
        while i < n && is_closing_kinsoku_punct(flat[i].0) && ww <= 28 {
            let nc = flat[i];
            ww += nc.0.width().unwrap_or(0);
            word.push(nc);
            i += 1;
        }
        tokens.push(WrapToken {
            chars: word,
            width: ww,
            is_space: false,
        });
    }

    tokens
}

fn is_cjk_breakable(ch: char) -> bool {
    if ch.is_ascii() {
        return false;
    }
    if ch.width().unwrap_or(0) >= 2 {
        return true;
    }
    matches!(ch, '·' | '—' | '…' | '“' | '”' | '‘' | '’')
}

fn is_opening_cjk_punct(ch: char) -> bool {
    matches!(
        ch,
        '（' | '《' | '「' | '『' | '【' | '〔' | '〖' | '〘' | '〚' | '“' | '‘'
    )
}

fn is_closing_kinsoku_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '！'
            | '？'
            | '；'
            | '：'
            | '、'
            | '）'
            | '》'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〗'
            | '〙'
            | '〛'
            | '”'
            | '’'
            | '％'
            | '…'
            | '—'
            | '·'
            | ','
            | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_to_string(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_cjk_bold_and_hides_file_urls() {
        let md = "在 Ratatui 中，**边框不是强制的基础结构（Decorator）**。\n\
                  重命名为：**`ratatui的antigravity项目`**。\n\
                  请查看 [src/ui.rs](file:///workspace/ratatui-anticli/src/ui.rs#L60-L108)。";
        let lines = render_markdown(md, 100, Theme::default());
        let rendered = lines_to_string(&lines);

        assert!(
            !rendered.contains("**"),
            "CJK bold markers must be parsed: {rendered}"
        );
        assert!(rendered.contains("src/ui.rs"));
        assert!(
            !rendered.contains("file:///"),
            "file:// URI should be hidden: {rendered}"
        );
    }

    #[test]
    fn renders_headings_lists_tables_and_code_blocks() {
        let md = "## 标题\n\n- **加粗** 与 `inline`\n\n| 列1 | 列2 |\n| --- | --- |\n| 中文 | 值 |\n\n```rust\nlet x = 42;\n```\n";
        let lines = render_markdown(md, 80, Theme::default());
        let joined = lines_to_string(&lines);
        assert!(joined.contains("标题"));
        assert!(joined.contains("加粗"));
        assert!(joined.contains("let x = 42;"));
        assert!(joined.contains("┌"));
    }

    #[test]
    fn cjk_mixed_english_fills_line_width_without_premature_breaks() {
        let md = "- 之所以开启普通系统边框会出现那条带图标和应用名的白色横条，是因为 KDE Breeze 浅色窗口装饰把标题栏和拉伸边框绑在了一起。我已经给程序绑定了独立窗口类名 `--class RatatuiAntiCli`（详见说明）。";
        let max_w = 60u16;
        let lines = render_markdown(md, max_w, Theme::default());

        assert!(
            lines.len() >= 3,
            "expected wrapped lines, got {}",
            lines.len()
        );
        for (idx, line) in lines.iter().enumerate() {
            let w = line_display_width(line);
            assert!(
                w <= max_w as usize,
                "line {idx} exceeded max_w ({w} > {max_w}): {:?}",
                lines_to_string(std::slice::from_ref(line))
            );
        }
        // Crucial regression check: Line 0 must fill near max_w (at least 50 of 60 cols),
        // NEVER breaking prematurely at col ~15 or ~38 like Ratatui's whitespace-only WordWrapper did!
        let first_w = line_display_width(&lines[0]);
        assert!(
            first_w >= 52,
            "first line broke prematurely at width {first_w}/{max_w}: {}",
            lines_to_string(&lines)
        );
        // Continuation lines of a `"  • "` bullet must have 4-space hanging indent
        let second_txt = lines_to_string(&lines[1..2]);
        assert!(
            second_txt.starts_with("    "),
            "expected 4-space bullet hanging indent on line 1, got: {second_txt:?}"
        );
    }

    #[test]
    fn inline_code_renders_amber_without_gray_bg_surface() {
        let theme = Theme::default();
        let md = "按下 `Ctrl+O` 切换模型";
        let lines = render_markdown(md, 80, theme);
        let code_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.as_ref().contains("Ctrl+O"))
            .expect("inline code span");
        assert_eq!(code_span.content.as_ref(), "Ctrl+O");
        assert_eq!(code_span.style.fg, Some(theme.accent_amber));
        assert_eq!(code_span.style.bg, None);
        assert_ne!(code_span.style.bg, Some(theme.bg_surface));
    }

    #[test]
    fn code_block_has_no_gray_bg_and_wraps_full_width_with_dividers() {
        let theme = Theme::default();
        let md = "---\n\n```rust\nlet x = 42;\n```\n";
        let (lines, metas) = render_markdown_with_meta(md, 90, theme);
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].raw_code, "let x = 42;");

        for line in &lines {
            for span in &line.spans {
                assert_ne!(
                    span.style.bg,
                    Some(theme.bg_surface),
                    "unexpected gray bg_surface in span: {:?}",
                    span.content
                );
            }
        }

        let rule_line = lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.contains("────")))
            .expect("thematic break divider line");
        assert_eq!(line_display_width(rule_line), 90);

        let code_top = &lines[metas[0].line_offset];
        let code_mid = &lines[metas[0].line_offset + 1];
        let code_bot = &lines[metas[0].line_offset + 2];
        assert_eq!(line_display_width(code_top), 90);
        assert_eq!(line_display_width(code_mid), 90);
        assert_eq!(line_display_width(code_bot), 90);
        assert!(lines_to_string(std::slice::from_ref(code_top)).ends_with(" ─╮"));
        assert!(lines_to_string(std::slice::from_ref(code_mid)).ends_with(" │"));
        assert!(lines_to_string(std::slice::from_ref(code_bot)).ends_with("─╯"));
    }

    #[test]
    fn wide_cjk_markdown_table_wraps_multi_line_cells_without_truncation_or_overflow() {
        let theme = Theme::default();
        let md = "\
| 方案 | 核心体验 | 代码改动规模 | 预计工作量 | 跨国高延迟表现（如 RN 美西 180ms） |
| :--- | :--- | :---: | :---: | :--- |
| **方案 A：整窗投射** | 整个窗口一键切到远端机器运行<br>第二行换行说明 | `~350–500 行` | **小**（约 0.5 天） | 敲字和滚屏有轻微网络延迟感 |
| **方案 B：混合代理** | 本地丝滑 UI，混合管理本地与远端工作区 | `~1,300–1,800 行` | **中等**（约 2–3 天） | **本地打字 0 延迟**，非常跟手 |
| **方案 C：全功能** | 内嵌交互式 SSH 终端与远端监控 | `~2,500–3,500 行` | **较大**（约 4–6 天） | 本地 0 延迟，且无需切外部终端 |
";

        for &max_w in &[88u16, 64u16] {
            let lines = render_markdown(md, max_w, theme);
            let joined = lines_to_string(&lines);

            assert!(
                !joined.contains('…'),
                "table at width {max_w} must wrap multi-line instead of truncating with ellipsis:\n{joined}"
            );

            // Reconstruct each column's text (stripping vertical box borders) to prove zero content loss across wrapped cell rows.
            let mut col_texts = vec![String::new(); 5];
            for line in &lines {
                let txt = lines_to_string(std::slice::from_ref(line));
                if txt.starts_with("  │") {
                    for (c_idx, part) in txt
                        .trim_start_matches("  │")
                        .trim_end_matches('│')
                        .split('│')
                        .enumerate()
                    {
                        if c_idx < col_texts.len() {
                            let piece = part.trim();
                            if !piece.is_empty() {
                                col_texts[c_idx].push_str(piece);
                            }
                        }
                    }
                }
            }
            for (c_idx, expected) in [
                (0, "方案A：整窗投射"),
                (1, "第二行换行说明"),
                (1, "本地丝滑UI，混合管理本地与远端工作区"),
                (2, "~1,300–1,800行"),
                (3, "中等（约2–3天）"),
                (4, "跨国高延迟表现（如RN美西180ms）"),
                (4, "本地打字0延迟，非常跟手"),
                (1, "内嵌交互式SSH终端与远端监控"),
                (4, "本地0延迟，且无需切外部终端"),
            ] {
                let compact_col: String = col_texts[c_idx]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                assert!(
                    compact_col.contains(expected),
                    "col {c_idx} at width {max_w} missing {expected:?}; col={:?}\n{joined}",
                    col_texts[c_idx]
                );
            }

            let bold_hit = lines.iter().flat_map(|l| l.spans.iter()).any(|s| {
                s.content.contains("本地打字") && s.style.add_modifier.contains(Modifier::BOLD)
            });
            assert!(
                bold_hit,
                "expected bold spans inside table cells at width {max_w}"
            );

            let code_hit = lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .any(|s| s.content.contains("1,300") && s.style.fg == Some(theme.accent_amber));
            assert!(
                code_hit,
                "expected inline code accent_amber span inside table cell at width {max_w}"
            );

            let box_w = line_display_width(&lines[0]);
            for (idx, line) in lines.iter().enumerate() {
                let w = line_display_width(line);
                let txt = lines_to_string(std::slice::from_ref(line));
                assert!(
                    w <= max_w as usize,
                    "row {idx} at width {max_w} exceeded terminal width ({w} > {max_w}): {txt}"
                );
                assert_eq!(
                    w, box_w,
                    "row {idx} width {w} diverged from table box width {box_w}: {txt}"
                );
                let valid_prefix = txt.starts_with("  ┌")
                    || txt.starts_with("  ├")
                    || txt.starts_with("  └")
                    || txt.starts_with("  │");
                let valid_suffix = txt.ends_with('┐')
                    || txt.ends_with('┤')
                    || txt.ends_with('┘')
                    || txt.ends_with('│');
                assert!(
                    valid_prefix && valid_suffix,
                    "broken box border on row {idx}: {txt}"
                );
            }
        }
    }

    #[test]
    fn markdown_to_plain_text_strips_syntax_cleanly() {
        let md = "\
## 核心结论

这是**加粗**、*斜体*、~~删除线~~和 `inline_code`，参考 [本地文件](file:///tmp/demo.rs#L10) 与 [官网](https://example.com)。

- 第一项
- 第二项
  - 子项

1. 第一步
2. 第二步

> 引用说明文字

| 名称 | 状态 |
| --- | --- |
| 任务A | **已完成** |

```rust
fn main() {
    println!(\"hello\");
}
```";
        let plain = markdown_to_plain_text(md);
        assert!(!plain.contains("##"), "plain={plain}");
        assert!(!plain.contains("**"), "plain={plain}");
        assert!(!plain.contains("~~"), "plain={plain}");
        assert!(!plain.contains('`'), "plain={plain}");
        assert!(!plain.contains("```"), "plain={plain}");
        assert!(!plain.contains("file://"), "plain={plain}");
        assert!(!plain.contains(" | "), "plain={plain}");
        assert!(!plain.contains("---"), "plain={plain}");
        assert!(plain.contains("核心结论"), "plain={plain}");
        assert!(
            plain.contains("这是加粗、斜体、删除线和 inline_code，参考 本地文件 与 官网 (https://example.com)。"),
            "plain={plain}"
        );
        assert!(
            plain.contains("• 第一项\n• 第二项\n  • 子项"),
            "plain={plain}"
        );
        assert!(plain.contains("1. 第一步\n2. 第二步"), "plain={plain}");
        assert!(plain.contains("引用说明文字"), "plain={plain}");
        assert!(plain.contains("名称\t状态\n任务A\t已完成"), "plain={plain}");
        assert!(
            plain.contains("fn main() {\n    println!(\"hello\");\n}"),
            "plain={plain}"
        );
    }

    #[test]
    fn summarize_turn_for_outline_extracts_topic_instead_of_verbatim_noise() {
        // 1. Assistant reply with specific heading -> picks heading topic cleanly
        let turn1 = summarize_turn_for_outline(
            "好很多了，就是这个亮度，但是也太粉色了，有没有同等亮度的，但是是青色，或者淡蓝色的，我是男的呀，帮我配色一下。但是保留这个，新的主题直接替代第五个主题",
            Some("已保留第 4 主题。\n\n### 新主题：**「传统色 · 汝窑天青」**\n\n已发布。"),
            20,
        );
        assert!(turn1.contains("汝窑天青"), "turn1={turn1}");
        assert!(!turn1.contains("好很多了"), "turn1={turn1}");

        // 2. Short non-descriptive user prompt ("修复吧") + assistant reply with action items -> extracts action topic
        let turn2 = summarize_turn_for_outline(
            "修复吧",
            Some(
                "已修复并发布：\n\n### 修复内容\n1. **增加会话日志产物提取（sessions.rs）**\n   说明……",
            ),
            20,
        );
        assert!(turn2.contains("增加会话日志产物提取"), "turn2={turn2}");
        assert_ne!(turn2, "修复吧");

        // 3. Pending turn (no assistant reply) with pasted CSS & color table -> filters code/table noise & filler
        let noisy_user = "\
第四个主题，暖沙护眼这个主题也修改
:root {
  --background: oklch(0.959 0.030 90.3);
}
01｜暮山紫｜#74647D｜灰紫远山
参考这个，辛苦了";
        let turn3 = summarize_turn_for_outline(noisy_user, None, 20);
        assert!(
            !turn3.contains(":root") && !turn3.contains("oklch") && !turn3.contains("01｜"),
            "turn3={turn3}"
        );
        assert!(
            turn3.contains("暖沙护眼") || turn3.contains("主题"),
            "turn3={turn3}"
        );

        // 4. Short plain Q&A keeps concise core topic
        let turn4 = summarize_turn_for_outline("简短提问一", Some("助手回复第1轮"), 20);
        assert_eq!(turn4, "简短提问一");
    }

    #[test]
    fn parse_markdown_doc_sections_splits_headings_and_ignores_code_fence_comments() {
        let rules_md = "\
# Global Agent Rules

## 规范一：音频转写
- 使用本地 SenseVoice：
```bash
# 这不是标题，只是 bash 注释
## 这也不是标题
transcribe demo.wav
```

## 规范二：工程归档
- 放在 /mnt/mydata/KdenliveFile/
";
        let rules_secs = parse_markdown_doc_sections(rules_md);
        assert_eq!(rules_secs.len(), 2);
        assert_eq!(rules_secs[0].title, "规范一：音频转写");
        assert!(rules_secs[0].markdown.contains("transcribe demo.wav"));
        assert_eq!(rules_secs[1].title, "规范二：工程归档");

        let human_md = "\
# About Me

> 个人简介引用说明。

## 基本信息
- 语言：简体中文
";
        let human_secs = parse_markdown_doc_sections(human_md);
        assert_eq!(human_secs.len(), 2);
        assert_eq!(human_secs[0].title, "About Me");
        assert!(human_secs[0].markdown.contains("个人简介引用说明"));
        assert_eq!(human_secs[1].title, "基本信息");
    }
}
