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
        let pick = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| ts.themes.get(*n))
                .or_else(|| ts.themes.values().next())
                .cloned()
                .expect("syntect default theme")
        };
        (
            ss,
            pick(&["base16-eighties.dark", "base16-ocean.dark"]),
            pick(&["InspiredGitHub", "base16-ocean.light"]),
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlockMeta {
    pub line_offset: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub raw_code: String,
}

const CODE_COPY_BTN: &str = "[复制代码]";

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

fn fgb(c: Color) -> Style {
    Style::default().fg(c).add_modifier(Modifier::BOLD)
}

#[cfg(test)]
pub fn render_markdown(content: &str, width: u16, theme: Theme) -> Vec<Line<'static>> {
    render_markdown_with_meta(content, width, theme).0
}

fn markdown_options() -> Options<'static> {
    let mut o = Options::default();
    o.extension.cjk_friendly_emphasis = true;
    o.extension.table = true;
    o.extension.strikethrough = true;
    o.extension.tasklist = true;
    o.extension.autolink = true;
    o
}

pub fn markdown_to_plain_text(content: &str) -> String {
    let arena = Arena::new();
    let root = parse_document(&arena, content, &markdown_options());
    let mut lines = Vec::new();
    render_plain_blocks(root, "", None, &mut lines);
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let start = lines
        .iter()
        .position(|l| !l.is_empty())
        .unwrap_or(lines.len());
    lines[start..].join("\n")
}

pub fn truncate_display_width(s: &str, max_w: usize) -> String {
    crate::text::truncate_to_display_width(s, max_w)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocOutlineSection {
    pub title: String,
    pub level: u8,
    pub markdown: String,
}

fn parse_atx_heading_line(line: &str) -> Option<(u8, String)> {
    let t = line.trim_start();
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let clean = rest.trim().trim_end_matches('#').trim();
    (!clean.is_empty()).then(|| (hashes as u8, clean.to_string()))
}

pub fn parse_markdown_doc_sections(content: &str) -> Vec<DocOutlineSection> {
    if content.trim().is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut headings = Vec::new();
    let mut in_fence: Option<char> = None;
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if let Some(fc) = in_fence {
            if t.bytes().take_while(|&b| b as char == fc).count() >= 3 {
                in_fence = None;
            }
            continue;
        }
        if t.starts_with("```") {
            in_fence = Some('`');
        } else if t.starts_with("~~~") {
            in_fence = Some('~');
        } else if let Some((lvl, title)) = parse_atx_heading_line(line) {
            headings.push((idx, lvl, title));
        }
    }

    let Some(target_lvl) = [2u8, 1, 3]
        .into_iter()
        .find(|l| headings.iter().any(|(_, hl, _)| hl == l))
    else {
        return vec![DocOutlineSection {
            title: "全文".into(),
            level: 1,
            markdown: content.trim().to_string(),
        }];
    };
    let splits: Vec<_> = headings
        .iter()
        .filter(|(_, l, _)| *l == target_lvl)
        .cloned()
        .collect();
    let mut sections = Vec::new();
    let first_idx = splits[0].0;
    if target_lvl == 2 && first_idx > 0 {
        let h1 = headings.iter().find(|(i, l, _)| *i < first_idx && *l == 1);
        let has_body = lines[..first_idx]
            .iter()
            .enumerate()
            .any(|(i, l)| !l.trim().is_empty() && h1.is_none_or(|(hi, _, _)| *hi != i));
        if has_body {
            sections.push(DocOutlineSection {
                title: h1
                    .map(|(_, _, t)| t.clone())
                    .unwrap_or_else(|| "简介".into()),
                level: 1,
                markdown: lines[..first_idx].join("\n").trim().to_string(),
            });
        }
    }
    for (i, (start, lvl, title)) in splits.iter().enumerate() {
        let end = splits.get(i + 1).map_or(lines.len(), |(ni, _, _)| *ni);
        sections.push(DocOutlineSection {
            title: title.clone(),
            level: *lvl,
            markdown: lines[*start..end].join("\n").trim().to_string(),
        });
    }
    sections
}

fn strip_trailing_parens_if_long_prefix(s: &str) -> &str {
    for (open, close) in [('（', '）'), ('(', ')')] {
        if s.ends_with(close)
            && let Some(idx) = s.rfind(open)
            && s[..idx].trim_end().width() >= 6
        {
            return s[..idx].trim_end();
        }
    }
    s
}

#[rustfmt::skip]
const FILLER_PREFIXES: &[&str] = &[
    "我现在需不需要", "帮我评估一下", "我想问一下", "可以不可以", "就是这个亮度",
    "新第 5 主题：", "新第 4 主题：", "一句话原因：", "顺便帮你回忆：", "顺便帮你回忆",
    "好很多了", "也就是说", "但是也太", "麻烦帮我", "帮我看看", "评估一下", "请帮我",
    "新主题：", "核心结论：", "结论：", "为什么", "所以说", "能不能", "我现在", "如果把",
    "请问", "帮我", "麻烦", "我想", "所以", "怎么", "如何", "但是", "不过", "然后",
    "另外", "顺便", "如果", "关于", "你给我", "你帮我", "我可以",
];

#[rustfmt::skip]
const GENERIC_OUTLINE_TOPICS: &[&str] = &[
    "结论", "核心结论", "一句话原因", "直接原因", "原因分析", "修改内容", "本次改动说明",
    "修复内容", "调整说明", "配套调整", "具体核查结果", "核查结果", "验证结果", "总结",
    "总结建议", "我的客观建议", "顺便帮你回忆", "可以，而且", "重开 AntiGravity 窗口即可生效",
    "重开窗口即可生效", "发布并冒烟通过", "0 警告通过", "SELF_TEST_OK",
];

#[rustfmt::skip]
const ACTION_KEYWORDS: &[&str] = &[
    "修改", "改成", "改为", "替代", "替换", "重设", "新增", "增加", "添加", "集成",
    "变成", "修复", "解决", "排查", "分析", "评估", "压缩", "切换", "配色", "主题",
    "大纲", "标签页", "删除", "复制", "光标", "邮箱", "产物", "todo", "token",
];

#[rustfmt::skip]
const META_FEEDBACK: &[&str] = &[
    "好很多", "这个亮度", "太刺眼", "太粉色", "太偏白", "我是男的",
    "不要动手", "先分析", "不要修改", "保留这个", "参考这个", "辛苦",
];

fn clean_outline_topic(raw: &str) -> String {
    const END_PUNCT: &[char] = &['？', '?', '。', '！', '!', '，', ',', '；', ';', '：', ':'];
    let mut s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let before = s.clone();
        s = strip_trailing_parens_if_long_prefix(s.trim())
            .trim()
            .trim_start_matches([
                '#', '*', '-', '•', '▸', '▍', '·', ':', '：', '，', ',', '。',
            ])
            .trim()
            .to_string();

        let dlen = s
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if (1..=3).contains(&dlen)
            && let Some(rest) = s[dlen..]
                .strip_prefix('.')
                .or_else(|| s[dlen..].strip_prefix('、'))
            && !rest.trim_start().is_empty()
        {
            s = rest.trim_start().to_string();
        }
        for (l, r) in [
            ('「', '」'),
            ('『', '』'),
            ('【', '】'),
            ('"', '"'),
            ('“', '”'),
            ('`', '`'),
        ] {
            if let Some(inner) = s.strip_prefix(l).and_then(|t| t.strip_suffix(r))
                && !inner.trim().is_empty()
            {
                s = inner.trim().to_string();
            }
        }
        for pfx in FILLER_PREFIXES {
            if let Some(rest) = s.strip_prefix(pfx) {
                let rt = rest.trim_start_matches([' ', '，', ',', '：', ':']);
                if rt.width() >= 4 {
                    s = rt.to_string();
                }
            }
        }
        for pron in ["我", "你"] {
            if let Some(rest) = s.strip_prefix(pron)
                && rest.trim_start().width() >= 6
            {
                s = rest.trim_start().to_string();
            }
        }
        s = s.trim_end_matches(END_PUNCT).trim().to_string();
        for p in ["辛苦了", "谢谢", "吗", "呢", "吧", "啊", "呀"] {
            if let Some(rest) = s.strip_suffix(p)
                && rest.trim().width() >= 4
            {
                s = rest.trim().to_string();
            }
        }
        s = s.trim_end_matches(END_PUNCT).trim().to_string();
        if s == before {
            break;
        }
    }
    s
}

fn is_generic_outline_topic(cand: &str) -> bool {
    let t = cand.trim();
    let lc = t.to_ascii_lowercase();
    GENERIC_OUTLINE_TOPICS.contains(&t)
        || lc.contains("passed")
        || lc.contains("failed")
        || lc.starts_with("针对你的第")
        || lc.starts_with("目前是否需要")
        || lc.starts_with("新第 ")
        || lc.ends_with("即可生效")
        || matches!(lc.as_str(), "claude / gpt" | "gemini")
}

fn extract_bold_phrases(line: &str) -> Vec<String> {
    let (mut out, mut rest) = (Vec::new(), line);
    while let Some(s) = rest.find("**") {
        let after = &rest[s + 2..];
        let Some(e) = after.find("**") else {
            break;
        };
        if !after[..e].trim().is_empty() {
            out.push(after[..e].trim().to_string());
        }
        rest = &after[e + 2..];
    }
    out
}

fn is_noise_prompt_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty()
        || [
            "--", "{", "}", "|", "http://", "https://", "file://", "/*", "*", ":root", ".dark",
        ]
        .iter()
        .any(|p| t.starts_with(p))
        || t.matches('｜').count() >= 2
        || t.matches('|').count() >= 2
    {
        return true;
    }
    let total = t.chars().count();
    total >= 6
        && t.chars()
            .filter(|c| c.is_ascii_digit() || "#:;(){}[]=/\\<>".contains(*c))
            .count()
            * 100
            / total
            >= 45
}

pub fn summarize_turn_for_outline(
    user_prompt: &str,
    assistant_reply: Option<&str>,
    max_cols: usize,
) -> String {
    let cap = max_cols.max(8);
    if let Some(reply) = assistant_reply.filter(|r| !r.trim().is_empty()) {
        let (mut in_fence, mut non_code) = (false, Vec::new());
        for raw in reply.lines() {
            let t = raw.trim_start();
            if t.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            non_code.push(raw);
            if t.starts_with('#') {
                let cand =
                    clean_outline_topic(&markdown_to_plain_text(t.trim_start_matches('#').trim()));
                if cand.width() >= 4 && !is_generic_outline_topic(&cand) {
                    return truncate_display_width(&cand, cap);
                }
            }
        }
        for raw in non_code.into_iter().take(15) {
            for bold in extract_bold_phrases(raw) {
                let cand = clean_outline_topic(&markdown_to_plain_text(&bold));
                if cand.width() >= 6 && !is_generic_outline_topic(&cand) {
                    return truncate_display_width(&cand, cap);
                }
            }
        }
    }

    let (mut in_fence, mut in_cmt, mut prose) = (false, false, Vec::new());
    for raw in user_prompt.lines() {
        let t = raw.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if t.contains("/*") && !t.contains("*/") {
            in_cmt = true;
            continue;
        }
        if in_cmt {
            if t.contains("*/") {
                in_cmt = false;
            }
            continue;
        }
        if !in_fence && !is_noise_prompt_line(t) {
            prose.push(t);
        }
    }

    let mut best = (i32::MIN, None::<String>);
    for (idx, raw) in prose
        .join("\n")
        .split(['\n', '。', '；', '！', '!', '？', '?', '，', ','])
        .enumerate()
    {
        let cleaned = clean_outline_topic(raw);
        let w = cleaned.width();
        if w < 3 {
            continue;
        }
        let lc = cleaned.to_ascii_lowercase();
        let score = idx.min(10) as i32
            + if ACTION_KEYWORDS.iter().any(|k| lc.contains(k)) {
                30
            } else {
                0
            }
            + if (6..=28).contains(&w) { 10 } else { 0 }
            - if META_FEEDBACK.iter().any(|f| cleaned.contains(f)) {
                25
            } else {
                0
            };
        if score > best.0 {
            best = (score, Some(cleaned));
        }
    }
    let topic = best.1.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        let fb = clean_outline_topic(user_prompt);
        if fb.is_empty() {
            "对话轮次".to_string()
        } else {
            fb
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
    let (mut out, mut in_tag, mut buf) = (String::with_capacity(raw.len()), false, String::new());
    for ch in raw.chars() {
        if ch == '<' {
            in_tag = true;
            buf.clear();
        } else if ch == '>' && in_tag {
            in_tag = false;
            let tag = buf.trim().trim_start_matches('/').to_ascii_lowercase();
            if tag == "br" || tag.starts_with("br ") || tag == "br/" {
                out.push('\n');
            }
        } else if in_tag {
            buf.push(ch);
        } else {
            out.push(ch);
        }
    }
    if in_tag {
        out.push('<');
        out.push_str(&buf);
    }
    out
}

fn collect_plain_inlines<'a>(node: &'a AstNode<'a>, out: &mut String) {
    for child in node.children() {
        match &child.data.borrow().value {
            NodeValue::Text(t) => out.push_str(t),
            NodeValue::Code(c) => out.push_str(&c.literal),
            NodeValue::Link(link) => {
                let mut label = String::new();
                collect_plain_inlines(child, &mut label);
                let is_http = link.url.starts_with("http://") || link.url.starts_with("https://");
                if label.trim().is_empty() {
                    if is_http {
                        out.push_str(&link.url);
                    }
                } else {
                    out.push_str(&label);
                    if is_http && label.trim() != link.url {
                        out.push_str(&format!(" ({})", link.url));
                    }
                }
            }
            NodeValue::Image(img) => {
                let mut alt = String::new();
                collect_plain_inlines(child, &mut alt);
                let lbl = if alt.trim().is_empty() {
                    img.title.trim()
                } else {
                    alt.trim()
                };
                if !lbl.is_empty() {
                    out.push_str(lbl);
                }
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push('\n'),
            NodeValue::HtmlInline(raw) => out.push_str(&strip_simple_html_tags(raw)),
            _ => collect_plain_inlines(child, out),
        }
    }
}

fn push_prefixed_plain(
    text: &str,
    indent: &str,
    first_prefix: &mut Option<String>,
    lines: &mut Vec<String>,
) {
    for (i, seg) in text.split('\n').enumerate() {
        let pfx = if i == 0 {
            first_prefix.take().unwrap_or_else(|| indent.to_string())
        } else {
            indent.to_string()
        };
        lines.push(format!("{pfx}{seg}"));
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
            NodeValue::Paragraph | NodeValue::Heading(_) => {
                if matches!(child.data.borrow().value, NodeValue::Heading(_)) {
                    push_plain_blank_if_needed(lines);
                }
                let mut text = String::new();
                collect_plain_inlines(child, &mut text);
                push_prefixed_plain(&text, indent, &mut first_prefix, lines);
                push_plain_blank_if_needed(lines);
            }
            NodeValue::List(list) => {
                if matches!(
                    parent.data.borrow().value,
                    NodeValue::Item(_) | NodeValue::TaskItem(_)
                ) && lines.last().is_some_and(String::is_empty)
                {
                    lines.pop();
                }
                let mut idx = list.start;
                for item in child.children() {
                    let (bullet, sub) = match &item.data.borrow().value {
                        NodeValue::TaskItem(t) => (
                            if t.symbol.is_some() { "[✓] " } else { "[ ] " }.to_string(),
                            format!("{indent}    "),
                        ),
                        _ => match list.list_type {
                            ListType::Bullet => ("• ".to_string(), format!("{indent}  ")),
                            ListType::Ordered => {
                                let b = format!("{idx}. ");
                                idx += 1;
                                let pad = format!("{indent}{}", " ".repeat(b.len()));
                                (b, pad)
                            }
                        },
                    };
                    let before = lines.len();
                    render_plain_blocks(item, &sub, Some(format!("{indent}{bullet}")), lines);
                    if lines.len() > before + 1 && lines.last().is_some_and(String::is_empty) {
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
                push_prefixed_plain(
                    cb.literal.trim_end_matches('\n'),
                    indent,
                    &mut first_prefix,
                    lines,
                );
                push_plain_blank_if_needed(lines);
            }
            NodeValue::Table(_) => {
                push_plain_blank_if_needed(lines);
                for row in child.children() {
                    if matches!(row.data.borrow().value, NodeValue::TableRow(_)) {
                        let cells: Vec<_> = row
                            .children()
                            .map(|c| {
                                let mut s = String::new();
                                collect_plain_inlines(c, &mut s);
                                s.replace('\n', " ").trim().to_string()
                            })
                            .collect();
                        lines.push(format!("{indent}{}", cells.join("\t")));
                    }
                }
                push_plain_blank_if_needed(lines);
            }
            NodeValue::ThematicBreak => push_plain_blank_if_needed(lines),
            NodeValue::HtmlBlock(html) => {
                for raw in html.literal.lines() {
                    let cleaned = strip_simple_html_tags(raw);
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

fn is_blank_line(l: &Line<'_>) -> bool {
    l.spans.iter().all(|s| s.content.trim().is_empty())
}

pub fn render_markdown_with_meta(
    content: &str,
    width: u16,
    theme: Theme,
) -> (Vec<Line<'static>>, Vec<CodeBlockMeta>) {
    let arena = Arena::new();
    let max_width = width.max(24) as usize;
    let root = parse_document(&arena, content, &markdown_options());
    let mut ctx = MdRenderer {
        theme,
        width: max_width,
        lines: Vec::new(),
        raw_code_blocks: Vec::new(),
    };
    ctx.render_blocks(root, "  ", None);
    while ctx.lines.last().is_some_and(is_blank_line) {
        ctx.lines.pop();
    }

    let wrapped = wrap_styled_lines(ctx.lines, max_width);
    let header_style = fg(theme.border_dim);
    let btn_style = fgb(theme.accent_soft);
    let mut raw_iter = ctx.raw_code_blocks.into_iter();
    let mut code_blocks = Vec::new();
    for (line_offset, line) in wrapped.iter().enumerate() {
        if line
            .spans
            .iter()
            .any(|s| s.style == header_style && s.content.starts_with("╭─"))
            && let Some(idx) = line
                .spans
                .iter()
                .position(|s| s.content.as_ref() == CODE_COPY_BTN && s.style == btn_style)
            && let Some(raw_code) = raw_iter.next()
        {
            let col_start: usize = line.spans[..idx].iter().map(|s| s.content.width()).sum();
            code_blocks.push(CodeBlockMeta {
                line_offset,
                col_start: col_start.min(u16::MAX as usize) as u16,
                col_end: (col_start + CODE_COPY_BTN.width()).min(u16::MAX as usize) as u16,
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
        if self.lines.last().is_some_and(|l| !is_blank_line(l)) {
            self.lines.push(Line::default());
        }
    }

    fn render_blocks<'a>(
        &mut self,
        parent: &'a AstNode<'a>,
        indent: &str,
        mut first_prefix: Option<(String, Style)>,
    ) {
        let th = self.theme;
        for child in parent.children() {
            match &child.data.borrow().value {
                NodeValue::Paragraph => {
                    let pfx = first_prefix.take();
                    self.render_inline_container(child, indent, pfx, fg(th.fg_primary));
                    self.push_blank_if_needed();
                }
                NodeValue::Heading(h) => {
                    self.push_blank_if_needed();
                    #[rustfmt::skip]
                    let (marker, style) = match h.level {
                        1 => ("▍ ", fgb(th.accent_brand).add_modifier(Modifier::UNDERLINED)),
                        2 => ("▸ ", fgb(th.accent_soft)),
                        3 => ("• ", fgb(th.accent_amber)),
                        _ => ("  ", fgb(th.fg_primary)),
                    };
                    self.render_inline_container(
                        child,
                        indent,
                        Some((format!("{indent}{marker}"), style)),
                        style,
                    );
                    self.push_blank_if_needed();
                }
                NodeValue::List(list) => {
                    let mut idx = list.start;
                    for item in child.children() {
                        #[rustfmt::skip]
                        let (bullet, bstyle, sub) = match &item.data.borrow().value {
                            NodeValue::TaskItem(t) if t.symbol.is_some() => (format!("{indent}[✓] "), fgb(th.accent_green), format!("{indent}    ")),
                            NodeValue::TaskItem(_) => (format!("{indent}[ ] "), fg(th.fg_muted), format!("{indent}    ")),
                            _ => match list.list_type {
                                ListType::Bullet => (format!("{indent}• "), fg(th.accent_brand), format!("{indent}  ")),
                                ListType::Ordered => {
                                    let b = format!("{indent}{idx}. ");
                                    idx += 1;
                                    let pad = " ".repeat(b.width());
                                    (b, fgb(th.accent_amber), pad)
                                }
                            },
                        };
                        let before = self.lines.len();
                        self.render_blocks(item, &sub, Some((bullet, bstyle)));
                        if self.lines.len() > before + 1
                            && self.lines.last().is_some_and(is_blank_line)
                        {
                            self.lines.pop();
                        }
                    }
                    self.push_blank_if_needed();
                }
                NodeValue::BlockQuote => {
                    let start = self.lines.len();
                    self.render_blocks(child, &format!("{indent}▎ "), None);
                    for line in &mut self.lines[start..] {
                        for span in &mut line.spans {
                            if span.content.contains('▎') {
                                span.style = fg(th.accent_soft);
                            } else if span.style.fg == Some(th.fg_primary) {
                                span.style = span
                                    .style
                                    .fg(th.fg_secondary)
                                    .add_modifier(Modifier::ITALIC);
                            }
                        }
                    }
                    self.push_blank_if_needed();
                }
                NodeValue::CodeBlock(cb) => {
                    self.render_code_block(
                        indent,
                        cb.info.split_whitespace().next().unwrap_or(""),
                        &cb.literal,
                    );
                    self.push_blank_if_needed();
                }
                NodeValue::Table(t) => {
                    self.render_table(indent, child, &t.alignments);
                    self.push_blank_if_needed();
                }
                NodeValue::ThematicBreak => {
                    let w = self.width.saturating_sub(indent.width()).max(8);
                    self.lines.push(Line::from(vec![
                        Span::raw(indent.to_string()),
                        Span::styled("─".repeat(w), fg(th.border_dim)),
                    ]));
                    self.push_blank_if_needed();
                }
                NodeValue::HtmlBlock(html) => {
                    for raw in html.literal.lines() {
                        self.lines.push(Line::from(vec![
                            Span::raw(indent.to_string()),
                            Span::styled(raw.to_string(), fg(th.fg_muted)),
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
        let mut cur = vec![match first_prefix {
            Some((p, s)) => Span::styled(p, s),
            None => Span::raw(indent.to_string()),
        }];
        self.collect_styled_inlines(container, base_style, Some(indent), None, &mut cur);
        if !cur.is_empty() {
            self.lines.push(Line::from(cur));
        }
    }

    fn collect_styled_inlines<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        style: Style,
        indent: Option<&str>,
        mut table_lines: Option<&mut Vec<Vec<Span<'static>>>>,
        cur: &mut Vec<Span<'static>>,
    ) {
        let th = self.theme;
        let is_table = table_lines.is_some();
        for child in node.children() {
            match &child.data.borrow().value {
                NodeValue::Text(t) => {
                    let s = if is_table {
                        t.replace('\t', " ")
                    } else {
                        t.to_string()
                    };
                    cur.push(Span::styled(s, style));
                }
                NodeValue::Code(c) => {
                    let s = if is_table {
                        c.literal.replace('\t', " ")
                    } else {
                        c.literal.clone()
                    };
                    cur.push(Span::styled(
                        s,
                        style.fg(th.accent_amber).add_modifier(Modifier::BOLD),
                    ));
                }
                NodeValue::Strong | NodeValue::Emph | NodeValue::Strikethrough => {
                    let next = match &child.data.borrow().value {
                        NodeValue::Strong => style.fg(th.fg_bold).add_modifier(Modifier::BOLD),
                        NodeValue::Emph => style.add_modifier(Modifier::ITALIC),
                        _ => style.fg(th.fg_muted).add_modifier(Modifier::CROSSED_OUT),
                    };
                    self.collect_styled_inlines(
                        child,
                        next,
                        indent,
                        table_lines.as_deref_mut(),
                        cur,
                    );
                }
                NodeValue::Link(link) => {
                    if let Some(tlines) = table_lines.as_deref_mut() {
                        let lst = style.fg(th.accent_brand).add_modifier(Modifier::UNDERLINED);
                        let (mut llines, mut lcur) = (Vec::new(), Vec::new());
                        self.collect_styled_inlines(child, lst, None, Some(&mut llines), &mut lcur);
                        let has_txt = llines
                            .iter()
                            .chain(std::iter::once(&lcur))
                            .flatten()
                            .any(|s| !s.content.trim().is_empty());
                        if has_txt {
                            for l in llines {
                                cur.extend(l);
                                tlines.push(std::mem::take(cur));
                            }
                            cur.extend(lcur);
                        } else if !link.url.trim().is_empty() {
                            cur.push(Span::styled(link.url.clone(), lst));
                        }
                    } else {
                        let lst = fg(th.accent_brand).add_modifier(Modifier::UNDERLINED);
                        let mut lspans = Vec::new();
                        self.collect_styled_inlines(child, lst, indent, None, &mut lspans);
                        let plain: String = lspans.iter().map(|s| s.content.as_ref()).collect();
                        cur.extend(lspans);
                        if (link.url.starts_with("http://") || link.url.starts_with("https://"))
                            && plain.trim() != link.url
                        {
                            cur.push(Span::styled(format!(" ({})", link.url), fg(th.fg_muted)));
                        }
                    }
                }
                NodeValue::Image(img) if !is_table => {
                    let st = fg(th.accent_soft);
                    let mut alt = Vec::new();
                    self.collect_styled_inlines(child, st, indent, None, &mut alt);
                    cur.push(Span::styled("[图片: ", st));
                    if alt.is_empty() {
                        cur.push(Span::styled(img.title.clone(), st));
                    } else {
                        cur.extend(alt);
                    }
                    cur.push(Span::styled("]", st));
                }
                NodeValue::SoftBreak => {
                    if is_table {
                        cur.push(Span::styled(" ".to_string(), style));
                    } else {
                        self.lines.push(Line::from(std::mem::take(cur)));
                        cur.push(Span::raw(indent.unwrap_or("").to_string()));
                    }
                }
                NodeValue::LineBreak => {
                    if let Some(tlines) = table_lines.as_deref_mut() {
                        tlines.push(std::mem::take(cur));
                    } else {
                        self.lines.push(Line::from(std::mem::take(cur)));
                        cur.push(Span::raw(indent.unwrap_or("").to_string()));
                    }
                }
                NodeValue::HtmlInline(raw) => {
                    if let Some(tlines) = table_lines.as_deref_mut() {
                        if matches!(
                            raw.trim().to_ascii_lowercase().as_str(),
                            "<br>" | "<br/>" | "<br />"
                        ) {
                            tlines.push(std::mem::take(cur));
                        } else {
                            cur.push(Span::styled(raw.replace('\t', " "), fg(th.fg_muted)));
                        }
                    } else {
                        cur.push(Span::styled(raw.clone(), fg(th.fg_muted)));
                    }
                }
                _ => self.collect_styled_inlines(
                    child,
                    style,
                    indent,
                    table_lines.as_deref_mut(),
                    cur,
                ),
            }
        }
    }

    fn render_code_block(&mut self, indent: &str, lang: &str, code: &str) {
        let box_w = self.width.saturating_sub(indent.width()).max(16);
        let border_style = fg(self.theme.border_dim);
        let right_cap = " ─╮";
        let raw_lang = if lang.is_empty() { "code" } else { lang };
        let max_lw = box_w.saturating_sub(CODE_COPY_BTN.width() + right_cap.width() + 5);
        let (mut short_lang, mut lw) = (String::new(), 0usize);
        for ch in raw_lang.chars() {
            let cw = ch.width().unwrap_or(0);
            if lw + cw > max_lw {
                break;
            }
            short_lang.push(ch);
            lw += cw;
        }
        let prefix = if short_lang.is_empty() {
            "╭─ ".to_string()
        } else {
            format!("╭─ {short_lang} ")
        };
        let rem = box_w.saturating_sub(prefix.width() + CODE_COPY_BTN.width() + right_cap.width());
        let left_hdr = if rem >= 2 {
            format!("{prefix}{} ", "─".repeat(rem - 1))
        } else {
            format!("{prefix}{}", "─".repeat(rem))
        };

        self.raw_code_blocks
            .push(code.trim_end_matches('\n').to_string());
        self.lines.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(left_hdr, border_style),
            Span::styled(CODE_COPY_BTN, fgb(self.theme.accent_soft)),
            Span::styled(right_cap, border_style),
        ]));

        let (ss, dark, light) = syntect_resources();
        let syntax = (!lang.is_empty())
            .then(|| ss.find_syntax_by_token(lang))
            .flatten()
            .unwrap_or_else(|| ss.find_syntax_plain_text());
        let mut hl = HighlightLines::new(syntax, if self.theme.is_light { light } else { dark });

        let inner_w = box_w.saturating_sub(4).max(1);
        let indent_chars: Vec<(char, Style)> =
            indent.chars().map(|c| (c, Style::default())).collect();
        let left_edge = [('│', border_style), (' ', border_style)];
        let right_edge = [(' ', border_style), ('│', border_style)];
        let flush_row =
            |code_chars: &[(char, Style)], used_w: usize, out: &mut Vec<Line<'static>>| {
                let pad = inner_w.saturating_sub(used_w);
                let mut row = Vec::with_capacity(indent_chars.len() + code_chars.len() + pad + 4);
                row.extend_from_slice(&indent_chars);
                row.extend_from_slice(&left_edge);
                row.extend_from_slice(code_chars);
                row.extend(std::iter::repeat_n((' ', Style::default()), pad));
                row.extend_from_slice(&right_edge);
                out.push(chars_to_line(&row));
            };

        let trimmed = code.trim_end_matches('\n');
        let raw_lines: Vec<&str> = if trimmed.is_empty() {
            vec![""]
        } else {
            trimmed.split('\n').collect()
        };
        for raw_line in raw_lines {
            let expanded = raw_line.replace('\t', "    ");
            let mut lchars = Vec::with_capacity(expanded.len());
            if let Ok(ranges) = hl.highlight_line(&expanded, ss) {
                for (syn_st, piece) in ranges {
                    let st = fg(Color::Rgb(
                        syn_st.foreground.r,
                        syn_st.foreground.g,
                        syn_st.foreground.b,
                    ));
                    lchars.extend(piece.chars().filter(|&c| c != '\r').map(|c| (c, st)));
                }
            } else {
                let st = fg(self.theme.fg_primary);
                lchars.extend(expanded.chars().filter(|&c| c != '\r').map(|c| (c, st)));
            }
            if lchars.is_empty() {
                flush_row(&[], 0, &mut self.lines);
                continue;
            }
            let (mut chunk, mut cw_sum) = (Vec::new(), 0usize);
            for (ch, st) in lchars {
                let cw = ch.width().unwrap_or(0);
                if cw_sum + cw > inner_w && cw_sum > 0 {
                    flush_row(&chunk, cw_sum, &mut self.lines);
                    chunk.clear();
                    cw_sum = 0;
                }
                chunk.push((ch, st));
                cw_sum += cw;
            }
            if !chunk.is_empty() {
                flush_row(&chunk, cw_sum, &mut self.lines);
            }
        }
        self.lines.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(
                format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))),
                border_style,
            ),
        ]));
    }

    fn render_table<'a>(
        &mut self,
        indent: &str,
        table_node: &'a AstNode<'a>,
        alignments: &[TableAlignment],
    ) {
        let mut rows = Vec::new();
        let mut col_count = 0usize;
        for row_node in table_node.children() {
            let is_header = matches!(row_node.data.borrow().value, NodeValue::TableRow(true));
            let base = if is_header {
                fgb(self.theme.accent_brand)
            } else {
                fg(self.theme.fg_primary)
            };
            let mut cells = Vec::new();
            for cell_node in row_node.children() {
                let (mut llines, mut cur) = (Vec::new(), Vec::new());
                self.collect_styled_inlines(cell_node, base, None, Some(&mut llines), &mut cur);
                llines.push(cur);
                cells.push(
                    llines
                        .into_iter()
                        .map(trim_logical_cell_line)
                        .collect::<Vec<_>>(),
                );
            }
            col_count = col_count.max(cells.len());
            rows.push((is_header, cells));
        }
        if col_count == 0 || rows.is_empty() {
            return;
        }

        let mut eff_indent = indent;
        let pad_each = usize::from(self.width >= eff_indent.width() + 1 + 5 * col_count);
        if self.width < eff_indent.width() + 1 + (2 * pad_each + 3) * col_count {
            eff_indent = "";
        }
        let overhead = eff_indent.width() + 1 + (2 * pad_each + 1) * col_count;
        if self.width < overhead + 2 * col_count {
            let max_w = self.width.saturating_sub(eff_indent.width()).max(4);
            let headers = rows.first().filter(|(h, _)| *h).map(|(_, c)| c.clone());
            for (r_idx, (is_h, cells)) in rows.iter().enumerate() {
                if *is_h && r_idx == 0 {
                    continue;
                }
                for (c_idx, clines) in cells.iter().enumerate() {
                    let lbl = headers
                        .as_ref()
                        .and_then(|h| h.get(c_idx))
                        .and_then(|ls| ls.first());
                    for (l_idx, cl) in clines.iter().enumerate() {
                        let mut spans = vec![Span::raw(eff_indent.to_string())];
                        if l_idx == 0
                            && let Some(hl) = lbl
                        {
                            spans.extend(hl.spans.clone());
                            spans.push(Span::styled(": ", fg(self.theme.fg_muted)));
                        }
                        spans.extend(cl.spans.clone());
                        wrap_line(Line::from(spans), max_w, false, &mut self.lines);
                    }
                }
                if r_idx + 1 < rows.len() {
                    self.lines.push(Line::from(vec![
                        Span::raw(eff_indent.to_string()),
                        Span::styled("─".repeat(max_w), fg(self.theme.border_dim)),
                    ]));
                }
            }
            return;
        }

        let mut natural = vec![2usize; col_count];
        for (_, cells) in &rows {
            for (ci, clines) in cells.iter().enumerate() {
                for l in clines {
                    natural[ci] = natural[ci].max(line_display_width(l));
                }
            }
        }
        let col_widths = compute_table_col_widths(&natural, self.width - overhead);
        let wrapped_rows: Vec<_> = rows
            .into_iter()
            .map(|(is_h, cells)| {
                let wcells = col_widths
                    .iter()
                    .enumerate()
                    .map(|(ci, &cw)| {
                        let mut w = Vec::new();
                        for ll in cells.get(ci).into_iter().flatten() {
                            if ll.spans.is_empty() || line_display_width(ll) == 0 {
                                w.push(Line::default());
                            } else {
                                wrap_line(ll.clone(), cw, false, &mut w);
                            }
                        }
                        if w.is_empty() {
                            w.push(Line::default());
                        }
                        w
                    })
                    .collect::<Vec<_>>();
                (is_h, wcells)
            })
            .collect();

        let (frame_st, sep_st) = (fg(self.theme.fg_muted), fg(self.theme.border_dim));
        let draw_sep = |l: &str, m: &str, r: &str, st: Style| {
            let parts: Vec<_> = col_widths
                .iter()
                .map(|w| "─".repeat(*w + 2 * pad_each))
                .collect();
            Line::from(vec![
                Span::raw(eff_indent.to_string()),
                Span::styled(format!("{l}{}{r}", parts.join(m)), st),
            ])
        };
        self.lines.push(draw_sep("┌", "┬", "┐", frame_st));
        let row_cnt = wrapped_rows.len();
        for (r_idx, (is_h, rcells)) in wrapped_rows.iter().enumerate() {
            let rh = rcells.iter().map(Vec::len).max().unwrap_or(1).max(1);
            for v in 0..rh {
                let mut spans = vec![
                    Span::raw(eff_indent.to_string()),
                    Span::styled("│", frame_st),
                ];
                for (ci, &cw) in col_widths.iter().enumerate() {
                    let sub = rcells.get(ci).and_then(|ls| ls.get(v));
                    let rem = cw.saturating_sub(sub.map_or(0, line_display_width));
                    let (lf, rf) = match alignments.get(ci).copied().unwrap_or(TableAlignment::None)
                    {
                        TableAlignment::Center => (rem / 2, rem - rem / 2),
                        TableAlignment::Right => (rem, 0),
                        _ => (0, rem),
                    };
                    if pad_each + lf > 0 {
                        spans.push(Span::raw(" ".repeat(pad_each + lf)));
                    }
                    if let Some(l) = sub {
                        spans.extend(l.spans.iter().cloned());
                    }
                    if rf + pad_each > 0 {
                        spans.push(Span::raw(" ".repeat(rf + pad_each)));
                    }
                    spans.push(Span::styled("│", frame_st));
                }
                self.lines.push(Line::from(spans));
            }
            if r_idx + 1 < row_cnt {
                self.lines.push(draw_sep(
                    "├",
                    "┼",
                    "┤",
                    if *is_h { frame_st } else { sep_st },
                ));
            }
        }
        self.lines.push(draw_sep("└", "┴", "┘", frame_st));
    }
}

fn trim_logical_cell_line(mut spans: Vec<Span<'static>>) -> Line<'static> {
    while let Some(f) = spans.first_mut() {
        let t = f.content.trim_start_matches(char::is_whitespace);
        if t.is_empty() {
            spans.remove(0);
        } else {
            if t.len() != f.content.len() {
                f.content = t.to_string().into();
            }
            break;
        }
    }
    while let Some(l) = spans.last_mut() {
        let t = l.content.trim_end_matches(char::is_whitespace);
        if t.is_empty() {
            spans.pop();
        } else {
            if t.len() != l.content.len() {
                l.content = t.to_string().into();
            }
            break;
        }
    }
    Line::from(spans)
}

fn compute_table_col_widths(natural: &[usize], available: usize) -> Vec<usize> {
    let n = natural.len();
    if n == 0 || natural.iter().sum::<usize>() <= available {
        return natural.to_vec();
    }
    let floor_w = (available / n).clamp(2, 6);
    let (mut widths, mut locked, mut rem, mut unlocked) =
        (vec![0usize; n], vec![false; n], available, n);
    while unlocked > 0 {
        let share = rem / unlocked;
        let mut changed = false;
        for i in 0..n {
            if !locked[i] && natural[i] <= share {
                let w = natural[i].max(floor_w).min(rem);
                widths[i] = w;
                locked[i] = true;
                rem = rem.saturating_sub(w);
                unlocked -= 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if unlocked == 0 {
        if rem > 0
            && let Some((mi, _)) = natural.iter().enumerate().max_by_key(|&(_, &v)| v)
        {
            widths[mi] += rem;
        }
        return widths;
    }
    let extra = rem.saturating_sub(unlocked * floor_w);
    let weights: Vec<_> = (0..n)
        .filter(|&i| !locked[i])
        .map(|i| (i, (natural[i].max(1) as f64).sqrt()))
        .collect();
    let total_w = weights.iter().map(|(_, wt)| *wt).sum::<f64>().max(1e-9);
    let (mut fracs, mut assigned) = (Vec::with_capacity(weights.len()), 0usize);
    for (i, wt) in weights {
        let exact = (extra as f64) * (wt / total_w);
        let add = (exact.floor() as usize).min(extra - assigned);
        widths[i] = floor_w + add;
        assigned += add;
        fracs.push((i, exact - exact.floor()));
    }
    fracs.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    for (i, _) in fracs.into_iter().take(extra.saturating_sub(assigned)) {
        widths[i] += 1;
    }
    widths
}

pub fn wrap_styled_lines(lines: Vec<Line<'static>>, max_width: usize) -> Vec<Line<'static>> {
    if max_width < 8 {
        return lines;
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        wrap_line(line, max_width, true, &mut out);
    }
    out
}

fn line_display_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|s| s.content.width()).sum()
}

struct WrapToken {
    chars: Vec<(char, Style)>,
    width: usize,
    is_space: bool,
}

fn wrap_line(
    line: Line<'static>,
    max_width: usize,
    detect_pfx: bool,
    out: &mut Vec<Line<'static>>,
) {
    let max_w = if detect_pfx {
        max_width
    } else {
        max_width.max(2)
    };
    if line.spans.is_empty() {
        out.push(Line::default());
    } else if line_display_width(&line) <= max_w {
        out.push(line);
    } else if detect_pfx {
        let (p, w, c) = detect_continuation_prefix(&line, max_w);
        wrap_line_with_prefix(line, max_w, p, w, c, out);
    } else {
        wrap_line_with_prefix(line, max_w, Vec::new(), 0, false, out);
    }
}

fn wrap_line_with_prefix(
    line: Line<'static>,
    max_width: usize,
    cont_prefix: Vec<(char, Style)>,
    cont_w: usize,
    is_code: bool,
    out: &mut Vec<Line<'static>>,
) {
    let flat: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
        .collect();
    if flat.is_empty() {
        out.push(Line::default());
        return;
    }
    let mut current = Vec::new();
    let (mut cur_w, mut first) = (0usize, true);
    let flush = |cur: &mut Vec<(char, Style)>,
                 cw: &mut usize,
                 fst: &mut bool,
                 out: &mut Vec<Line<'static>>| {
        trim_trailing_ascii_spaces(cur, cont_w, is_code);
        out.push(chars_to_line(cur));
        *cur = cont_prefix.clone();
        *cw = cont_w;
        *fst = false;
    };

    for tok in tokenize_for_cjk_wrap(&flat, cont_w, is_code) {
        if tok.is_space && !is_code {
            if !first && cur_w <= cont_w {
                continue;
            }
            if cur_w + tok.width <= max_width {
                current.extend(tok.chars);
                cur_w += tok.width;
            } else {
                flush(&mut current, &mut cur_w, &mut first, out);
            }
            continue;
        }
        if cur_w + tok.width <= max_width {
            current.extend(tok.chars);
            cur_w += tok.width;
        } else if cur_w > cont_w && cont_w + tok.width <= max_width {
            flush(&mut current, &mut cur_w, &mut first, out);
            current.extend(tok.chars);
            cur_w += tok.width;
        } else {
            for (ch, st) in tok.chars {
                let cw = ch.width().unwrap_or(0);
                if cur_w + cw > max_width && cur_w > 0 {
                    flush(&mut current, &mut cur_w, &mut first, out);
                    if ch == ' ' && !is_code && cur_w == cont_w {
                        continue;
                    }
                }
                current.push((ch, st));
                cur_w += cw;
            }
        }
    }
    if !current.is_empty() {
        trim_trailing_ascii_spaces(&mut current, cont_w, is_code);
        out.push(chars_to_line(&current));
    }
}

fn trim_trailing_ascii_spaces(chars: &mut Vec<(char, Style)>, keep_min: usize, is_code: bool) {
    if is_code {
        return;
    }
    let mut total: usize = chars.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
    while total > keep_min && chars.last().is_some_and(|(c, _)| *c == ' ') {
        chars.pop();
        total = total.saturating_sub(1);
    }
}

fn chars_to_line(chars: &[(char, Style)]) -> Line<'static> {
    if chars.is_empty() {
        return Line::default();
    }
    let (mut spans, mut buf, mut cur_st) = (Vec::new(), String::new(), chars[0].1);
    for &(ch, st) in chars {
        if st != cur_st {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), cur_st));
            }
            cur_st = st;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur_st));
    }
    Line::from(spans)
}

fn detect_continuation_prefix(
    line: &Line<'static>,
    max_width: usize,
) -> (Vec<(char, Style)>, usize, bool) {
    let max_indent = (max_width / 3).max(2);
    if line.spans.len() >= 2
        && line.spans[0].content.chars().all(|c| c == ' ')
        && line.spans[1].content.as_ref() == "│ "
    {
        let pfx: Vec<_> = line.spans[..2]
            .iter()
            .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
            .collect();
        let w: usize = pfx.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
        if w <= max_indent {
            return (pfx, w, true);
        }
    }
    if let Some(first) = line.spans.first() {
        let s = first.content.as_ref();
        if let Some(idx) = s.find("│ ")
            && s[..idx].chars().all(|c| c == ' ')
        {
            let ps = &s[..idx + "│ ".len()];
            if ps.width() <= max_indent {
                return (
                    ps.chars().map(|c| (c, first.style)).collect(),
                    ps.width(),
                    false,
                );
            }
        }
        if s.contains('▎') && s.width() <= max_indent {
            let (mut pfx, mut seen) = (Vec::new(), false);
            for ch in s.chars() {
                if ch == '▎' {
                    seen = true;
                    pfx.push(('▎', first.style));
                } else if !seen || ch == ' ' {
                    pfx.push((' ', first.style));
                } else {
                    pfx.extend(std::iter::repeat_n(
                        (' ', Style::default()),
                        ch.width().unwrap_or(1),
                    ));
                }
            }
            return (pfx, s.width(), false);
        }
        if is_structural_marker_prefix(s) {
            let w = s.width().min(max_indent);
            return (vec![(' ', Style::default()); w], w, false);
        }
        let sp = s.chars().take_while(|c| *c == ' ').count().min(max_indent);
        if sp > 0 {
            return (vec![(' ', Style::default()); sp], sp, false);
        }
    }
    (Vec::new(), 0, false)
}

fn is_structural_marker_prefix(s: &str) -> bool {
    let t = s.trim_start_matches(' ');
    if t.is_empty() {
        return !s.is_empty();
    }
    matches!(t, "• " | "▍ " | "▸ " | "[✓] " | "[ ] " | "│ ")
        || t.strip_suffix(". ")
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn tokenize_for_cjk_wrap(
    flat: &[(char, Style)],
    prefix_cols: usize,
    is_code: bool,
) -> Vec<WrapToken> {
    let (mut tokens, n, mut i) = (Vec::new(), flat.len(), 0usize);
    if prefix_cols > 0 {
        let (mut pfx, mut pw) = (Vec::new(), 0usize);
        while i < n && pw + flat[i].0.width().unwrap_or(0) <= prefix_cols && pw < prefix_cols {
            pw += flat[i].0.width().unwrap_or(0);
            pfx.push(flat[i]);
            i += 1;
        }
        if !pfx.is_empty() {
            tokens.push(WrapToken {
                chars: pfx,
                width: pw,
                is_space: false,
            });
        }
    }
    while i < n {
        let (ch, st) = flat[i];
        let cw = ch.width().unwrap_or(0);
        if matches!(ch, ' ' | '\t') {
            let (mut sp, mut sw) = (vec![(ch, st)], cw);
            i += 1;
            while !is_code && i < n && matches!(flat[i].0, ' ' | '\t') {
                sw += flat[i].0.width().unwrap_or(0);
                sp.push(flat[i]);
                i += 1;
            }
            tokens.push(WrapToken {
                chars: sp,
                width: sw,
                is_space: true,
            });
        } else if is_cjk_breakable(ch) {
            let (mut unit, mut uw) = (vec![(ch, st)], cw);
            i += 1;
            if !is_code {
                if is_opening_cjk_punct(ch) && i < n && flat[i].0 != ' ' {
                    uw += flat[i].0.width().unwrap_or(0);
                    unit.push(flat[i]);
                    i += 1;
                }
                while i < n && is_closing_kinsoku_punct(flat[i].0) && uw <= 6 {
                    uw += flat[i].0.width().unwrap_or(0);
                    unit.push(flat[i]);
                    i += 1;
                }
            }
            tokens.push(WrapToken {
                chars: unit,
                width: uw,
                is_space: false,
            });
        } else {
            let (mut word, mut ww) = (vec![(ch, st)], cw);
            i += 1;
            while i < n && !matches!(flat[i].0, ' ' | '\t') && !is_cjk_breakable(flat[i].0) {
                let nc = flat[i];
                ww += nc.0.width().unwrap_or(0);
                word.push(nc);
                i += 1;
                if (is_code && matches!(nc.0, '/' | '-' | '_') && ww >= 8)
                    || (!is_code && matches!(nc.0, '/' | '-') && ww >= 10)
                {
                    break;
                }
            }
            while !is_code && i < n && is_closing_kinsoku_punct(flat[i].0) && ww <= 28 {
                ww += flat[i].0.width().unwrap_or(0);
                word.push(flat[i]);
                i += 1;
            }
            tokens.push(WrapToken {
                chars: word,
                width: ww,
                is_space: false,
            });
        }
    }
    tokens
}

fn is_cjk_breakable(ch: char) -> bool {
    !ch.is_ascii() && (ch.width().unwrap_or(0) >= 2 || "·—…“”‘’".contains(ch))
}

fn is_opening_cjk_punct(ch: char) -> bool {
    "（《「『【〔〖〘〚“‘".contains(ch)
}

fn is_closing_kinsoku_punct(ch: char) -> bool {
    "，。！？；：、）》」』】〕〗〙〛”’％…—·,.;:!?)".contains(ch)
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
