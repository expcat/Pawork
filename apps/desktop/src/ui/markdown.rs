//! Timeline 的小型 Markdown 子集；渲染与 AX 高度估算共用解析后的可见文本。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, FontStyle, FontWeight, InteractiveText, Rgba, SharedString, StyledText,
    TextRun,
};

use super::components::button::{Button, ButtonPadding, ButtonVariant};
use super::components::icon::{icon, Icon};
use super::i18n::t;
use super::theme::{font, light, metrics};
use super::AppView;

/// 代码头与复制动作共用 32px 槽；代码正文独立使用 14/22。
const CODE_HEADER_HEIGHT: f32 = metrics::ICON_BUTTON_MIN_SIZE;
const TABLE_CELL_PAD_X: f32 = 6.0;
const LINK_LABEL_URL_CHARS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum InlineStyle {
    #[default]
    Plain,
    Bold,
    Emphasis,
    Code,
    Link,
}

#[derive(Debug)]
struct Span {
    text: String,
    style: InlineStyle,
    target: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading,
    List,
    Quote,
    Code,
    Table,
}

#[derive(Debug)]
struct Block {
    kind: BlockKind,
    lines: Vec<Vec<Span>>,
    code: String,
    table: Vec<Vec<Vec<Span>>>,
    alignments: Vec<gpui::TextAlign>,
    /// Fence info string 的首个空白分隔词；空或缺失为 None。
    language: Option<String>,
}

impl Block {
    fn font_size(&self) -> gpui::Rems {
        match self.kind {
            BlockKind::Code => font::BASE,
            BlockKind::Heading => font::HEADER_TITLE,
            _ => font::BODY,
        }
    }

    fn line_height(&self) -> gpui::Rems {
        if self.kind == BlockKind::Code {
            font::DESCRIPTION_LINE_HEIGHT
        } else {
            font::from_pixels(metrics::MSG_LINE_HEIGHT)
        }
    }

    fn line_gap(&self) -> f32 {
        if self.kind == BlockKind::List {
            metrics::SPACE_1
        } else {
            0.0
        }
    }

    fn inset(&self) -> f32 {
        match self.kind {
            BlockKind::Code => 24.0,
            BlockKind::Quote => 14.0,
            _ => 0.0,
        }
    }
}

fn literal(text: &str, style: InlineStyle) -> Span {
    Span {
        text: text.to_owned(),
        style,
        target: None,
    }
}

/// URL 内成对括号属于地址；深度为零的右括号才结束链接。
fn link_end(text: &str, markdown: bool) -> Option<usize> {
    let mut depth = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(index),
            ')' => depth -= 1,
            _ if !markdown && (ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | ']')) => {
                return Some(index);
            }
            _ => {}
        }
    }
    (!markdown).then_some(text.len())
}

/// 只剥离已闭合的标记；扫描按 Unicode 字符前进，代码内容不再解析。
fn inline(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut rest = text;
    let mut plain = String::new();
    while !rest.is_empty() {
        let mut matched = None;
        let mut target_url = None;
        for (marker, style) in [
            ("`", InlineStyle::Code),
            ("**", InlineStyle::Bold),
            ("*", InlineStyle::Emphasis),
        ] {
            if let Some(inner) = rest.strip_prefix(marker) {
                if let Some(end) = inner.find(marker).filter(|end| *end > 0) {
                    matched = Some((end + marker.len() * 2, inner[..end].to_owned(), style));
                    break;
                }
            }
        }
        if let Some(label) = rest.strip_prefix('[') {
            if let Some(label_end) = label.find("](") {
                let target = &label[label_end + 2..];
                if let Some(target_end) = link_end(target, true).filter(|end| *end > 0) {
                    target_url =
                        http_url(&target[..target_end]).then(|| target[..target_end].to_owned());
                    matched = Some((
                        1 + label_end + 2 + target_end + 1,
                        format!("{} ({})", &label[..label_end], &target[..target_end]),
                        InlineStyle::Link,
                    ));
                }
            }
        }
        if matched.is_none() && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let end = link_end(rest, false).unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';', '!', '?', '。', '，']);
            if http_url(url) {
                target_url = Some(url.to_owned());
                matched = Some((url.len(), url.to_owned(), InlineStyle::Link));
            }
        }
        if let Some((consumed, content, style)) = matched {
            if !plain.is_empty() {
                spans.push(Span {
                    text: std::mem::take(&mut plain),
                    style: InlineStyle::Plain,
                    target: None,
                });
            }
            spans.push(Span {
                text: content,
                style,
                target: target_url,
            });
            rest = &rest[consumed..];
        } else {
            let ch = rest.chars().next().expect("nonempty remainder");
            plain.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    if !plain.is_empty() || spans.is_empty() {
        spans.push(Span {
            text: plain,
            style: InlineStyle::Plain,
            target: None,
        });
    }
    spans
}

fn fence(line: &str) -> Option<(char, usize, &str)> {
    let marker = line.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let count = line.chars().take_while(|ch| *ch == marker).count();
    (count >= 3).then(|| (marker, count, &line[count..]))
}

fn fence_language(info: &str) -> Option<String> {
    let token = info.trim().split_whitespace().next()?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_owned())
    }
}

// 分隔行完整到达前保留原文，避免流式输入丢失内容。
fn table_cells(line: &str) -> Option<Vec<String>> {
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.trim().chars().peekable();
    let mut ticks = 0;
    let mut pipe = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cell.push('|');
        } else if ch == '`' {
            let mut count = 1;
            while chars.peek() == Some(&'`') {
                chars.next();
                count += 1;
            }
            if ticks == 0 {
                ticks = count;
            } else if ticks == count {
                ticks = 0;
            }
            cell.extend(std::iter::repeat_n('`', count));
        } else if ch == '|' && ticks == 0 {
            pipe = true;
            cells.push(cell.trim().to_owned());
            cell.clear();
        } else {
            cell.push(ch);
        }
    }
    cells.push(cell.trim().to_owned());
    if line.trim().starts_with('|') {
        cells.remove(0);
    }
    if line.trim().ends_with('|') && cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    (pipe && !cells.is_empty()).then_some(cells)
}

fn table_alignments(line: &str, columns: usize) -> Option<Vec<gpui::TextAlign>> {
    let cells = table_cells(line)?;
    if cells.len() != columns {
        return None;
    }
    cells
        .iter()
        .map(|cell| {
            let dashes = cell.trim_matches(':');
            if dashes.len() < 3 || !dashes.bytes().all(|b| b == b'-') {
                return None;
            }
            Some(if cell.starts_with(':') && cell.ends_with(':') {
                gpui::TextAlign::Center
            } else if cell.ends_with(':') {
                gpui::TextAlign::Right
            } else {
                gpui::TextAlign::Left
            })
        })
        .collect()
}

fn http_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with('/')
                && !rest.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        })
}

#[derive(Clone, Debug)]
pub(super) struct MessageAction {
    pub label: String,
    pub content: String,
    pub open: bool,
}

/// 工具输出是原文，不按 Markdown 改写；只识别 HTTP(S) 来源。
pub(super) fn source_links(text: &str) -> Vec<(Range<usize>, String)> {
    let mut links = Vec::new();
    let mut offset = 0;
    while offset < text.len() {
        let rest = &text[offset..];
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = link_end(rest, false).unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';', '!', '?', '。', '，']);
            if http_url(url) {
                links.push((offset..offset + url.len(), url.to_string()));
                offset += url.len();
                continue;
            }
        }
        offset += rest.chars().next().unwrap().len_utf8();
    }
    links
}

pub(super) fn source_actions(text: &str) -> Vec<MessageAction> {
    let mut urls = Vec::new();
    let mut actions = Vec::new();
    for (_, url) in source_links(text) {
        if urls.contains(&url) {
            continue;
        }
        urls.push(url.clone());
        for open in [true, false] {
            actions.push(MessageAction {
                label: format!(
                    "{} {} · {}",
                    t(if open {
                        "timeline.open_link"
                    } else {
                        "timeline.copy_link"
                    }),
                    urls.len(),
                    truncated_url(&url)
                ),
                content: url.clone(),
                open,
            });
        }
    }
    actions
}

fn source_line_style(line: &str) -> (gpui::Rems, gpui::Rems) {
    if http_url(line.trim()) && !line.trim().contains(char::is_whitespace) {
        (font::META, font::META_LINE_HEIGHT)
    } else {
        (font::BASE, font::DESCRIPTION_LINE_HEIGHT)
    }
}

/// 工具原文与来源 URL 共用同一分行、字号和行高，供首帧测高。
pub(super) fn source_text_height(text: &str, width: f32, rem: f32) -> f32 {
    text.lines()
        .map(|line| {
            let (size, line_height) = source_line_style(line);
            super::timeline_entry::estimated_wrapped_lines(line, width, size.0 * rem).max(1) as f32
                * (line_height.0 * rem).round()
        })
        .sum()
}

pub(super) fn source_text_element(id: String, text: String, color: Rgba) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .children(text.lines().enumerate().map(|(index, line)| {
            let (size, line_height) = source_line_style(line);
            div()
                .text_size(size)
                .line_height(line_height)
                .font_family(font::MONO)
                .min_h(line_height)
                .child(source_line_element(
                    format!("{id}-{index}"),
                    line.to_owned(),
                    color,
                ))
        }))
}

fn source_line_element(id: String, text: String, color: Rgba) -> gpui::AnyElement {
    let links = source_links(&text);
    if links.is_empty() {
        return text.into_any_element();
    }
    let mut runs = Vec::new();
    let mut start = 0;
    for (range, _) in &links {
        for (len, link) in [(range.start - start, false), (range.len(), true)] {
            if len == 0 {
                continue;
            }
            runs.push(TextRun {
                len,
                font: gpui::font(font::MONO),
                color: color.into(),
                background_color: None,
                strikethrough: None,
                underline: link.then_some(gpui::UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(color.into()),
                    wavy: false,
                }),
            });
        }
        start = range.end;
    }
    if start < text.len() {
        runs.push(TextRun {
            len: text.len() - start,
            font: gpui::font(font::MONO),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    let ranges = links.iter().map(|(range, _)| range.clone()).collect();
    InteractiveText::new(
        SharedString::from(id),
        StyledText::new(text).with_runs(runs),
    )
    .on_click(ranges, move |index, _, cx| {
        cx.open_url(&links[index].1);
    })
    .into_any_element()
}

fn block_links(block: &Block) -> Vec<String> {
    let mut links = Vec::new();
    for span in block
        .lines
        .iter()
        .flatten()
        .chain(block.table.iter().flatten().flatten())
    {
        if let Some(target) = &span.target {
            if !links.contains(target) {
                links.push(target.clone());
            }
        }
    }
    links
}

pub(super) fn message_actions(text: &str) -> Vec<MessageAction> {
    let mut actions = Vec::new();
    let mut codes = 0;
    let mut links = Vec::new();
    for block in parse_cached(text).iter() {
        if block.kind == BlockKind::Code {
            codes += 1;
            actions.push(MessageAction {
                label: format!("{} {codes}", t("timeline.copy_code")),
                content: block.code.clone(),
                open: false,
            });
        }
        for link in block_links(&block) {
            if links.contains(&link) {
                continue;
            }
            links.push(link.clone());
            let number = links.len();
            let suffix = truncated_url(&link);
            actions.push(MessageAction {
                label: format!("{} {number} · {suffix}", t("timeline.open_link")),
                content: link.clone(),
                open: true,
            });
            actions.push(MessageAction {
                label: format!("{} {number} · {suffix}", t("timeline.copy_link")),
                content: link,
                open: false,
            });
        }
    }
    actions
}

fn truncated_url(url: &str) -> String {
    let display = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let count = display.chars().count();
    if count <= LINK_LABEL_URL_CHARS {
        display.to_owned()
    } else {
        let keep = LINK_LABEL_URL_CHARS.saturating_sub(1);
        format!("{}…", display.chars().take(keep).collect::<String>())
    }
}

pub(super) struct MessageCodeCopy {
    pub identifier: String,
    pub content: String,
    pub focus_key: String,
}

pub(super) fn message_code_copy_id(entry_id: &str, block_index: usize) -> String {
    format!("{entry_id}-code-{block_index}")
}

pub(super) fn message_code_copies(entry_id: &str, text: &str) -> Vec<MessageCodeCopy> {
    parse_cached(text)
        .iter()
        .enumerate()
        .filter(|(_, block)| block.kind == BlockKind::Code)
        .map(|(index, block)| MessageCodeCopy {
            identifier: message_code_copy_id(entry_id, index),
            content: block.code.clone(),
            focus_key: format!("{entry_id}:code:{index}"),
        })
        .collect()
}

/// 测高结果；同一正文可同时取列宽、代码块数和行数（parse 经跨帧缓存）。
pub(super) struct MessageMeasure {
    blocks: Arc<Vec<Block>>,
}

impl MessageMeasure {
    pub(super) fn new(text: &str) -> Self {
        Self {
            blocks: parse_cached(text),
        }
    }

    pub(super) fn needs_full_width(&self) -> bool {
        self.blocks
            .iter()
            .any(|block| matches!(block.kind, BlockKind::Code | BlockKind::Table))
    }

    /// 仍是平均字宽 0.6 × 字号的近似；按渲染可见文本与引用/代码缩进估算。
    /// 代码头计入一行，height 补其像素差；表格按内容列宽不折行。
    fn block_line_counts(&self, width_px: f32, rem_px: f32) -> Vec<usize> {
        self.blocks
            .iter()
            .map(|block| {
                let font_px = block.font_size().0 * rem_px;
                let chars_per_line = (((width_px - block.inset()).max(1.0) / (font_px * 0.6))
                    .floor() as usize)
                    .max(1);
                let header = usize::from(block.kind == BlockKind::Code);
                let table_lines = block.table.len();
                header
                    + table_lines
                    + block
                        .lines
                        .iter()
                        .map(|line| {
                            if block.kind == BlockKind::Code {
                                return 1;
                            }
                            line.iter()
                                .map(|span| span.text.chars().count())
                                .sum::<usize>()
                                .div_ceil(chars_per_line)
                                .max(1)
                        })
                        .sum::<usize>()
            })
            .collect()
    }

    pub(super) fn height(&self, width_px: f32, rem_px: f32) -> f32 {
        self.blocks
            .iter()
            .zip(self.block_line_counts(width_px, rem_px))
            .map(|(block, lines)| {
                let line_height = (block.line_height().0 * rem_px).round();
                lines as f32 * line_height
                    + if block.kind == BlockKind::Code {
                        CODE_HEADER_HEIGHT - line_height
                    } else {
                        0.0
                    }
                    + if block.kind == BlockKind::Table {
                        block.table.len() as f32
                    } else {
                        0.0
                    }
                    + block.line_gap() * block.lines.len().saturating_sub(1) as f32
            })
            .sum::<f32>()
            + metrics::MSG_PARAGRAPH_GAP * self.blocks.len().saturating_sub(1) as f32
    }
}

/// 两代合计的条目上界。当前代写满一半就降代，热数据留在上一代里。
const PARSE_CACHE_CAPACITY: usize = 4096;
/// 主时间线与子代理对话栏可以同时流式，最近插入槽只留这几条。
const PARSE_CACHE_RECENT: usize = 4;

struct CachedParse {
    blocks: Arc<Vec<Block>>,
    /// 曾被前缀替换误删后又被请求。此后不再当作流式前缀丢掉。
    keep: bool,
}

/// 正文到 parse 结果。键是 `Arc<str>`，最近插入列表与表项共享这一份全文。
struct ParseCache {
    current: HashMap<Arc<str>, CachedParse>,
    previous: HashMap<Arc<str>, CachedParse>,
    /// 从旧到新，只在插入时更新。命中不刷新，避免稳定消息一直占着流式槽。
    recent: Vec<Arc<str>>,
    /// 刚被前缀替换删掉的正文哈希，不留全文。同一正文再插入时置 `keep`。
    evicted: Vec<u64>,
    #[cfg(test)]
    parses: u64,
}

impl ParseCache {
    fn new() -> Self {
        Self {
            current: HashMap::new(),
            previous: HashMap::new(),
            recent: Vec::new(),
            evicted: Vec::new(),
            #[cfg(test)]
            parses: 0,
        }
    }

    fn get_or_parse(&mut self, text: &str) -> Arc<Vec<Block>> {
        if let Some(entry) = self.current.get(text) {
            return entry.blocks.clone();
        }
        if let Some(blocks) = self.promote(text) {
            return blocks;
        }
        #[cfg(test)]
        {
            self.parses += 1;
        }
        let blocks = Arc::new(parse(text));
        self.insert(text, blocks.clone());
        blocks
    }

    /// 上一代命中时升到当前代。返回值与表里原来的 `Arc` 是同一个。
    fn promote(&mut self, text: &str) -> Option<Arc<Vec<Block>>> {
        let (key, entry) = self.previous.remove_entry(text)?;
        let blocks = entry.blocks.clone();
        self.rotate_if_full();
        self.current.insert(key, entry);
        Some(blocks)
    }

    fn insert(&mut self, text: &str, blocks: Arc<Vec<Block>>) {
        self.evict_stream_prefixes(text);
        self.rotate_if_full();
        let hash = hash_text(text);
        let keep = self.evicted.contains(&hash);
        if keep {
            self.evicted.retain(|item| *item != hash);
        }
        let key: Arc<str> = Arc::from(text);
        self.previous.remove(text_of(&key));
        self.current
            .insert(key.clone(), CachedParse { blocks, keep });
        self.remember(key);
    }

    /// 当前代达到容量的一半：丢掉上一代，当前代降为上一代。
    /// 刚用过的条目还在，下次命中再升回来。两代合计不超过容量。
    fn rotate_if_full(&mut self) {
        if self.current.len() >= PARSE_CACHE_CAPACITY / 2 {
            self.previous = std::mem::take(&mut self.current);
        }
    }

    /// 新正文以最近插入的某条为严格前缀时，那条是同一条流式消息的旧快照，删掉。
    ///
    /// 替换只发生在未命中之后。两条正文一旦都在表里，之后的访问只返回原来的
    /// `Arc`，表不变，所以一对稳定前缀不会每帧互相驱逐。较短的那条若其实是
    /// 另一条稳定消息，这次删除只让它下次重解析一次；重新插入后记为 `keep`，
    /// 超集再变长也不再删它。`keep` 只挡住前缀替换，长期不访问仍由分代淘汰。
    fn evict_stream_prefixes(&mut self, text: &str) {
        let recent = self.recent.clone();
        for key in recent {
            if text.len() <= key.len() || !text.starts_with(text_of(&key)) {
                continue;
            }
            if self.is_kept(&key) {
                continue;
            }
            let dropped_current = self.current.remove(text_of(&key)).is_some();
            let dropped_previous = self.previous.remove(text_of(&key)).is_some();
            self.recent
                .retain(|existing| text_of(existing) != text_of(&key));
            if dropped_current || dropped_previous {
                self.note_evicted(hash_text(text_of(&key)));
            }
        }
    }

    fn is_kept(&self, key: &Arc<str>) -> bool {
        self.current
            .get(text_of(key))
            .is_some_and(|entry| entry.keep)
            || self
                .previous
                .get(text_of(key))
                .is_some_and(|entry| entry.keep)
    }

    fn note_evicted(&mut self, hash: u64) {
        self.evicted.retain(|item| *item != hash);
        self.evicted.push(hash);
        if self.evicted.len() > PARSE_CACHE_RECENT {
            self.evicted.remove(0);
        }
    }

    fn remember(&mut self, key: Arc<str>) {
        self.recent
            .retain(|existing| text_of(existing) != text_of(&key));
        self.recent.push(key);
        if self.recent.len() > PARSE_CACHE_RECENT {
            self.recent.remove(0);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }
}

fn text_of(key: &Arc<str>) -> &str {
    &**key
}

/// 只用于认出「刚被前缀替换删掉的正文又被请求」。碰撞最多多留一条，不改变 parse 结果。
fn hash_text(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// parse 结果按正文跨帧缓存：render、测高（`MessageMeasure`）、消息菜单与
/// AX 代码复制共用。parse 只读取正文，宽度与字号不进键。
fn parse_cached(text: &str) -> Arc<Vec<Block>> {
    thread_local! {
        static CACHE: RefCell<ParseCache> = RefCell::new(ParseCache::new());
    }
    CACHE.with(|cache| cache.borrow_mut().get_or_parse(text))
}

/// 列宽 = 该列最长单元格字符宽度 × 0.6 字号 + 左右 padding；行数估算同源（按内容、不按 160）。
fn table_column_widths(table: &[Vec<Vec<Span>>], font_px: f32) -> Vec<f32> {
    let columns = table.iter().map(|row| row.len()).max().unwrap_or(0);
    (0..columns)
        .map(|col| {
            let max_chars = table
                .iter()
                .map(|row| {
                    row.get(col)
                        .map(|cell| {
                            cell.iter()
                                .map(|span| span.text.chars().count())
                                .sum::<usize>()
                        })
                        .unwrap_or(0)
                })
                .max()
                .unwrap_or(0);
            max_chars as f32 * font_px * 0.6 + TABLE_CELL_PAD_X * 2.0
        })
        .collect()
}

fn table_column_widths_shaped(
    table: &[Vec<Vec<Span>>],
    window: &gpui::Window,
    color: Rgba,
) -> Vec<f32> {
    let font_size = font::BODY.to_pixels(window.rem_size());
    let columns = table.iter().map(|row| row.len()).max().unwrap_or(0);
    (0..columns)
        .map(|col| {
            let max_width = table
                .iter()
                .enumerate()
                .map(|(row_index, row)| {
                    let Some(cell) = row.get(col) else {
                        return 0.0;
                    };
                    let kind = if row_index == 0 {
                        BlockKind::Heading
                    } else {
                        BlockKind::Paragraph
                    };
                    cell.iter()
                        .map(|span| {
                            let mut face = gpui::font(if span.style == InlineStyle::Code {
                                font::MONO
                            } else {
                                ".SystemUIFont"
                            });
                            if kind == BlockKind::Heading || span.style == InlineStyle::Bold {
                                face.weight = FontWeight::SEMIBOLD;
                            }
                            if span.style == InlineStyle::Emphasis {
                                face.style = FontStyle::Italic;
                            }
                            let run = TextRun {
                                len: span.text.len(),
                                font: face,
                                color: color.into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            f32::from(
                                window
                                    .text_system()
                                    .shape_line(span.text.clone().into(), font_size, &[run], None)
                                    .width,
                            )
                        })
                        .sum::<f32>()
                })
                .fold(0.0_f32, f32::max);
            max_width + TABLE_CELL_PAD_X * 2.0
        })
        .collect()
}

/// 点击时再读 parse 结果里的 `code`。渲染帧只抓住 `Arc` 与下标，
/// 剪贴板字节仍是 parse 写入的原始 code（含原始换行）。
fn code_block_source(blocks: &Arc<Vec<Block>>, index: usize) -> String {
    blocks[index].code.clone()
}

fn copy_code_button(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
    window: &gpui::Window,
    identifier: String,
    focus_key: String,
    blocks: Arc<Vec<Block>>,
    block_index: usize,
) -> gpui::Stateful<gpui::Div> {
    let focus = view.timeline_detail_focus(&focus_key, cx);
    let focused = focus.is_focused(window);
    let click_blocks = Arc::clone(&blocks);
    let activate_blocks = blocks;
    view.settings_element(identifier.clone())
        .flex_none()
        .opacity(if focused { 1.0 } else { 0.0 })
        .group_hover("markdown-code", |style| style.opacity(1.0))
        .child(
            Button::new(SharedString::from(identifier.clone()))
                .variant(ButtonVariant::Ghost)
                .padding(ButtonPadding::None)
                .width(px(CODE_HEADER_HEIGHT))
                .height(px(CODE_HEADER_HEIGHT))
                .center()
                .vcenter()
                .text_color(light().text.secondary)
                .child(icon(Icon::Copy))
                .tooltip(t("timeline.copy_code"))
                .track_focus(&focus)
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.copy_timeline_text(code_block_source(&click_blocks, block_index), cx);
                }))
                .on_activate(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.copy_timeline_text(code_block_source(&activate_blocks, block_index), cx);
                })),
        )
}

fn parse(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut fenced = None;
    let mut separated = true;
    let mut source = text.split_inclusive('\n').peekable();
    while let Some(original) = source.next() {
        let raw = original.trim_end_matches('\n').trim_end_matches('\r');
        let line = raw.trim_start();
        if let Some((marker, count)) = fenced {
            if fence(line).is_some_and(|(end_marker, end_count, tail)| {
                end_marker == marker && end_count >= count && tail.trim().is_empty()
            }) {
                fenced = None;
                separated = true;
            } else {
                blocks
                    .last_mut()
                    .expect("open code block")
                    .code
                    .push_str(original);
                blocks
                    .last_mut()
                    .expect("open code block")
                    .lines
                    .push(vec![literal(raw, InlineStyle::Code)]);
            }
            continue;
        }
        if let Some((marker, count, info)) =
            fence(line).filter(|(marker, _, tail)| *marker != '`' || !tail.contains('`'))
        {
            blocks.push(Block {
                kind: BlockKind::Code,
                lines: Vec::new(),
                code: String::new(),
                table: Vec::new(),
                alignments: Vec::new(),
                language: fence_language(info),
            });
            fenced = Some((marker, count));
            continue;
        }
        if line.is_empty() {
            separated = true;
            continue;
        }
        if let Some(header) = table_cells(raw) {
            if let Some(alignments) = source
                .peek()
                .and_then(|next| table_alignments(next, header.len()))
            {
                source.next();
                let mut rows = vec![header.into_iter().map(|cell| inline(&cell)).collect()];
                while let Some(cells) = source
                    .peek()
                    .and_then(|next| table_cells(next))
                    .filter(|cells| cells.len() == alignments.len())
                {
                    source.next();
                    rows.push(cells.into_iter().map(|cell| inline(&cell)).collect());
                }
                blocks.push(Block {
                    kind: BlockKind::Table,
                    lines: Vec::new(),
                    code: String::new(),
                    table: rows,
                    alignments,
                    language: None,
                });
                separated = true;
                continue;
            }
        }
        let hashes = line.bytes().take_while(|ch| *ch == b'#').count();
        let (kind, content) = if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            (BlockKind::Heading, line[hashes..].trim_start().to_owned())
        } else if let Some(quote) = line.strip_prefix('>') {
            (
                BlockKind::Quote,
                quote.strip_prefix(' ').unwrap_or(quote).to_owned(),
            )
        } else if let Some(item) = ["- ", "* ", "+ "]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
        {
            (BlockKind::List, format!("• {item}"))
        } else {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 && (line[digits..].starts_with(". ") || line[digits..].starts_with(") "))
            {
                (BlockKind::List, line.to_owned())
            } else {
                (BlockKind::Paragraph, raw.to_owned())
            }
        };
        let spans = inline(&content);
        if !separated
            && kind != BlockKind::Heading
            && blocks.last().is_some_and(|block| block.kind == kind)
        {
            blocks.last_mut().expect("matching block").lines.push(spans);
        } else {
            blocks.push(Block {
                kind,
                lines: vec![spans],
                code: String::new(),
                table: Vec::new(),
                alignments: Vec::new(),
                language: None,
            });
        }
        separated = false;
    }
    for block in &mut blocks {
        if block.lines.is_empty() && block.kind != BlockKind::Table {
            block.lines.push(vec![literal("", InlineStyle::Code)]);
        }
    }
    blocks
}

fn styled_line(
    spans: &[Span],
    kind: BlockKind,
    color: Rgba,
) -> (StyledText, Vec<(Range<usize>, String)>) {
    let mut text = String::new();
    let mut runs = Vec::new();
    let mut links = Vec::new();
    let mut start = 0usize;
    for span in spans {
        let mut face = gpui::font(if span.style == InlineStyle::Code {
            font::MONO
        } else {
            ".SystemUIFont"
        });
        if kind == BlockKind::Heading || span.style == InlineStyle::Bold {
            face.weight = FontWeight::SEMIBOLD;
        }
        if span.style == InlineStyle::Emphasis {
            face.style = FontStyle::Italic;
        }
        runs.push(TextRun {
            len: span.text.len(),
            font: face,
            color: color.into(),
            background_color: (span.style == InlineStyle::Code)
                .then(|| light().surface.raised.into()),
            underline: (span.style == InlineStyle::Link).then(|| gpui::UnderlineStyle {
                thickness: px(1.0),
                color: Some(color.into()),
                wavy: false,
            }),
            strikethrough: None,
        });
        let end = start + span.text.len();
        if let Some(url) = span.target.as_deref().filter(|url| http_url(url)) {
            links.push((start..end, url.to_owned()));
        }
        text.push_str(&span.text);
        start = end;
    }
    (StyledText::new(text).with_runs(runs), links)
}

fn line_element(
    element_id: String,
    spans: &[Span],
    kind: BlockKind,
    color: Rgba,
) -> gpui::AnyElement {
    let (styled, links) = styled_line(spans, kind, color);
    if links.is_empty() {
        return styled.into_any_element();
    }
    let ranges: Vec<Range<usize>> = links.iter().map(|(range, _)| range.clone()).collect();
    let urls: Vec<String> = links.into_iter().map(|(_, url)| url).collect();
    InteractiveText::new(SharedString::from(element_id), styled)
        .on_click(ranges, move |index, _, cx| {
            if let Some(url) = urls.get(index) {
                if http_url(url) {
                    cx.open_url(url);
                }
            }
        })
        .into_any_element()
}

/// Code and tables use the full reading column; prose keeps the user bubble cap.
pub(super) fn message_needs_full_width(text: &str) -> bool {
    MessageMeasure::new(text).needs_full_width()
}

/// 代码行盒内垂直居中。产品字阶下行高大于 caret，插入条落在行内。
fn code_caret_top(line_height: gpui::Rems, rem_size: gpui::Pixels) -> gpui::Pixels {
    (line_height.to_pixels(rem_size) - px(metrics::STREAM_CARET_HEIGHT)) * 0.5
}

fn streaming_caret(color: Rgba) -> gpui::Div {
    let caret = div()
        .w(px(metrics::STREAM_CARET_WIDTH))
        .h(px(metrics::STREAM_CARET_HEIGHT))
        .rounded(px(1.0))
        .bg(color)
        .flex_none();
    // debug_bounds 只认 selector。生产构建不加。
    #[cfg(test)]
    let caret = caret.debug_selector(|| "streaming-caret".into());
    caret
}

pub(super) fn message_body_element(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
    window: &gpui::Window,
    entry_id: &str,
    text: &str,
    color: Rgba,
    streaming: bool,
) -> gpui::Div {
    let mut body = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(metrics::MSG_PARAGRAPH_GAP))
        .text_size(font::BODY)
        .line_height(font::from_pixels(metrics::MSG_LINE_HEIGHT))
        .text_color(color);
    let blocks = parse_cached(text);
    let last_block = blocks.len().saturating_sub(1);
    for (index, block) in blocks.iter().enumerate() {
        let mut element = div()
            .flex()
            .flex_col()
            .text_size(block.font_size())
            .line_height(block.line_height());
        if block.kind == BlockKind::Code {
            let language_label = block
                .language
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| name.to_owned())
                .unwrap_or_else(|| t("timeline.code_block").to_string());
            element = element
                .group("markdown-code")
                .px(px(12.0))
                .bg(light().surface.raised)
                .rounded(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(px(CODE_HEADER_HEIGHT))
                        .child(div().flex().flex_row().flex_1().min_w_0().child({
                            let label = div()
                                .text_size(font::BODY_SM)
                                .line_height(font::META_LINE_HEIGHT)
                                .text_color(light().text.secondary)
                                .truncate();
                            #[cfg(test)]
                            let label = label.debug_selector({
                                let key = format!("{entry_id}-code-lang-{index}={language_label}");
                                move || key
                            });
                            label.child(language_label)
                        }))
                        .child(copy_code_button(
                            view,
                            cx,
                            window,
                            message_code_copy_id(entry_id, index),
                            format!("{entry_id}:code:{index}"),
                            Arc::clone(&blocks),
                            index,
                        )),
                );
        } else if block.kind == BlockKind::Quote {
            element = element
                .pl(px(12.0))
                .border_l_2()
                .border_color(light().border.subtle);
        }
        if block.kind == BlockKind::Table {
            let widths = table_column_widths_shaped(&block.table, window, color);
            let table_width: f32 = widths.iter().sum();
            // Taffy 会把首选宽度夹到滚动口。ScrollHandle 只读直接子元素的
            // 布局边界，所以 min_w 必须是 shape 后的表宽，不能靠绘制溢出。
            let mut table = div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(table_width))
                .min_w(px(table_width));
            for (row_index, row) in block.table.iter().enumerate() {
                let mut row_element = div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .w(px(table_width))
                    .min_w(px(table_width))
                    .border_b_1()
                    .border_color(light().border.subtle);
                if row_index == 0 {
                    row_element = row_element.bg(light().surface.hover);
                }
                for (cell_index, cell) in row.iter().enumerate() {
                    let width = widths
                        .get(cell_index)
                        .copied()
                        .unwrap_or(TABLE_CELL_PAD_X * 2.0);
                    row_element = row_element.child(
                        div()
                            .w(px(width))
                            .flex_none()
                            .px(px(TABLE_CELL_PAD_X))
                            .text_align(block.alignments[cell_index])
                            .min_h(font::from_pixels(metrics::MSG_LINE_HEIGHT))
                            .whitespace_nowrap()
                            .child(line_element(
                                format!("{entry_id}-cell-{index}-{row_index}-{cell_index}"),
                                cell,
                                if row_index == 0 {
                                    BlockKind::Heading
                                } else {
                                    BlockKind::Paragraph
                                },
                                color,
                            )),
                    );
                }
                table = table.child(row_element);
            }
            element = element.child(
                view.settings_element(format!("{entry_id}-table-scroll-{index}"))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .overflow_x_scroll()
                    .child(table),
            );
        }
        let mut line_rows = Vec::new();
        let last_line = block.lines.len().saturating_sub(1);
        // 表格作为最后一块时不画 caret。代码块的 caret 挂在最后一行行尾。
        let attach_caret = streaming && index == last_block && block.kind != BlockKind::Table;
        for (line_index, line) in block.lines.iter().enumerate() {
            // Taffy can clamp an auto-width row to the viewport even when its
            // nowrap text overflows. Give the scroll child its shaped width.
            let code_width = if block.kind == BlockKind::Code {
                let text: String = line.iter().map(|span| span.text.as_str()).collect();
                let run = TextRun {
                    len: text.len(),
                    font: gpui::font(font::MONO),
                    color: color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(
                        text.into(),
                        block.font_size().to_pixels(window.rem_size()),
                        &[run],
                        None,
                    )
                    .width
            } else {
                px(0.)
            };
            let caret_on_line = attach_caret && line_index == last_line;
            // caret 绝对定位，不参与行高。min_w 加上间隔与 caret 宽，nowrap 行的
            // 布局盒包住行尾插入条，横滚才到得了它，行高仍是 min_h。
            let code_min = if caret_on_line && block.kind == BlockKind::Code {
                code_width + px(metrics::SPACE_1 + metrics::STREAM_CARET_WIDTH)
            } else {
                code_width
            };
            let line_row = div()
                .min_h(block.line_height())
                .when(block.kind == BlockKind::Code, |line| {
                    line.whitespace_nowrap().min_w(code_min)
                })
                .when(caret_on_line && block.kind == BlockKind::Code, |row| {
                    row.relative()
                })
                .when(caret_on_line && block.kind != BlockKind::Code, |row| {
                    row.flex()
                        .flex_row()
                        .items_center()
                        .gap(px(metrics::SPACE_1))
                })
                .child(line_element(
                    format!("{entry_id}-md-{index}-{line_index}"),
                    line,
                    block.kind,
                    color,
                ));
            #[cfg(test)]
            let line_row = line_row.debug_selector({
                let key = format!("{entry_id}-md-{index}-{line_index}");
                move || key
            });
            let line_row = if caret_on_line && block.kind == BlockKind::Code {
                line_row.child(
                    streaming_caret(color)
                        .absolute()
                        .left(code_width + px(metrics::SPACE_1))
                        .top(code_caret_top(block.line_height(), window.rem_size())),
                )
            } else if caret_on_line {
                line_row.child(streaming_caret(color))
            } else {
                line_row
            };
            line_rows.push(line_row.into_any_element());
        }
        element = if block.kind == BlockKind::Code {
            let mut scroll = view
                .settings_element(format!("{entry_id}-code-scroll-{index}"))
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .overflow_x_scroll();
            for row in line_rows {
                scroll = scroll.child(row);
            }
            element.w_full().min_w_0().child(scroll)
        } else if block.kind == BlockKind::Table {
            element.w_full().min_w_0()
        } else {
            let mut lines = div().flex().flex_col().gap(px(block.line_gap()));
            for row in line_rows {
                lines = lines.child(row);
            }
            element.child(lines)
        };
        body = body.child(element);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citation_sources_keep_utf8_ranges_and_share_open_copy_actions() {
        let text = "来源 **原文**\nhttps://example.test/a_(b)\n摘要🙂\nhttps://example.test/a_(b)\nfile:///private\njavascript:alert(1)";
        let links = source_links(text);
        assert_eq!(links.len(), 2);
        for (range, url) in links {
            assert_eq!(&text[range], url);
            assert_eq!(url, "https://example.test/a_(b)");
        }
        let actions = source_actions(text);
        assert_eq!(actions.len(), 2);
        assert!(actions[0].open);
        assert!(!actions[1].open);
        assert_eq!(actions[0].content, actions[1].content);
    }

    #[test]
    fn markdown_blocks_and_visible_inline_text_share_line_counts() {
        let text = "# Title\nParagraph **bold** *em* `code` [docs](https://example.test)\n\n- item\n2. second\n> quote\n```rust\nlet x = **raw**;\n\n```";
        let blocks = parse(text);
        assert_eq!(
            blocks.iter().map(|block| block.kind).collect::<Vec<_>>(),
            [
                BlockKind::Heading,
                BlockKind::Paragraph,
                BlockKind::List,
                BlockKind::Quote,
                BlockKind::Code
            ]
        );
        let paragraph = &blocks[1].lines[0];
        assert_eq!(
            paragraph
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            "Paragraph bold em code docs (https://example.test)"
        );
        assert_eq!(
            paragraph
                .iter()
                .filter(|span| span.style != InlineStyle::Plain)
                .map(|span| span.style)
                .collect::<Vec<_>>(),
            [
                InlineStyle::Bold,
                InlineStyle::Emphasis,
                InlineStyle::Code,
                InlineStyle::Link
            ]
        );
        assert_eq!(blocks[4].lines[0][0].text, "let x = **raw**;");
        assert_eq!(blocks[4].language.as_deref(), Some("rust"));
        assert_eq!(
            MessageMeasure::new(text).block_line_counts(600.0, 16.0),
            [1, 1, 2, 1, 3]
        );
        assert_eq!(parse("```\nlet x = 1;\n```")[0].language, None);
        assert_eq!(
            parse("``` rust extra\nlet x = 1;\n```")[0]
                .language
                .as_deref(),
            Some("rust")
        );

        let text = "| 名称 | 值 |\n| :--- | ---: |\n| 中文\\|字 | `a|b` |\n\n```rust\r\n  let a = 1;\r\n\r\n```\n[文档](https://example.test) https://other.test。";
        let blocks = parse(text);
        assert_eq!(blocks[0].kind, BlockKind::Table);
        assert_eq!(
            blocks[0].alignments,
            [gpui::TextAlign::Left, gpui::TextAlign::Right]
        );
        assert_eq!(blocks[0].table[1][0][0].text, "中文|字");
        assert_eq!(blocks[0].table[1][1][0].text, "a|b");
        let widths = table_column_widths(&blocks[0].table, 14.0);
        assert_eq!(widths.len(), 2);
        assert!(
            widths.iter().all(|width| (*width - 160.0).abs() > 1.0),
            "content-sized columns, not 160px: {widths:?}"
        );
        assert!(widths.iter().all(|width| *width > TABLE_CELL_PAD_X * 2.0));
        let actions = message_actions(text);
        assert_eq!(actions.len(), 5);
        assert!(actions[0].label.ends_with(" 1"));
        assert_eq!(actions[0].content, "  let a = 1;\r\n\r\n");
        assert_eq!(actions[1].content, "https://example.test");
        assert!(actions[1].open);
        assert!(actions[1].label.contains("1"));
        assert!(actions[1].label.contains("example.test"));
        assert_eq!(actions[4].content, "https://other.test");
        assert!(!actions[4].open);
        assert!(actions[4].label.contains("other.test"));
        assert_eq!(
            MessageMeasure::new(text).block_line_counts(900.0, 16.0),
            [2, 3, 1]
        );
        let url = "https://en.wikipedia.org/wiki/Function_(mathematics)";
        for source in [format!("[定义]({url})"), format!("({url}).")] {
            let actions = message_actions(&source);
            assert_eq!(actions.len(), 2);
            assert!(actions[0].open);
            assert!(!actions[1].open);
            assert!(actions.iter().all(|action| action.content == url));
        }
        let nested = "https://example.test/a_(b_(c))";
        let nested_actions = message_actions(&format!("[嵌套]({nested})"));
        assert_eq!(nested_actions.len(), 2);
        assert!(nested_actions.iter().all(|action| action.content == nested));
    }

    #[test]
    fn streaming_unicode_and_unclosed_markers_preserve_content() {
        for text in [
            "中文 **未完成",
            "🙂 `代码",
            "[链接](尚未闭合",
            "[定义](https://example.test/a_(b)",
        ] {
            assert_eq!(
                inline(text)
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>(),
                text
            );
        }
        assert!(message_actions(
            "[bad](javascript:alert) [file](file:///tmp/a) `https://code.test`"
        )
        .is_empty());
        assert_eq!(
            parse("| 中文 | 值 |\n| --- | --")[0].kind,
            BlockKind::Paragraph
        );
        assert_eq!(
            message_actions("```\n  unfinished")[0].content,
            "  unfinished"
        );
        let single_line = parse("```hello```\nnormal");
        assert_eq!(single_line[0].kind, BlockKind::Paragraph);
        assert!(single_line[0].lines[0]
            .iter()
            .any(|span| span.text.contains("hello")));
        let blocks = parse("```\n中文 **原样**\n🙂");
        assert_eq!(blocks[0].lines[0][0].text, "中文 **原样**");
        assert_eq!(blocks[0].lines[1][0].text, "🙂");
        assert_eq!(blocks[0].language, None);
        let spans = inline("**中文**🙂");
        assert_eq!(spans[0].text.len(), 6);
        assert_eq!(spans[1].text, "🙂");
    }

    #[test]
    fn parse_cache_collapses_streaming_prefixes() {
        let mut cache = ParseCache::new();
        let full: String = "x".repeat(5000);
        let mut last = cache.get_or_parse(&full[..1]);
        for len in 2..=full.len() {
            last = cache.get_or_parse(&full[..len]);
            assert!(
                cache.len() <= PARSE_CACHE_RECENT,
                "streaming prefixes occupied {}",
                cache.len()
            );
        }
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.parses, 5000);
        let hit = cache.get_or_parse(&full);
        assert!(std::sync::Arc::ptr_eq(&last, &hit));
        assert_eq!(cache.parses, 5000);

        let mut unicode = ParseCache::new();
        let text = "中文🙂";
        let mut acc = String::new();
        let mut last_unicode = None;
        for ch in text.chars() {
            acc.push(ch);
            last_unicode = Some(unicode.get_or_parse(&acc));
        }
        assert_eq!(unicode.len(), 1);
        let again = unicode.get_or_parse(text);
        assert!(std::sync::Arc::ptr_eq(
            last_unicode.as_ref().expect("unicode prefix"),
            &again
        ));
        assert_eq!(unicode.parses, text.chars().count() as u64);
    }

    #[test]
    fn parse_cache_keeps_hot_entry_and_evicts_cold_within_bound() {
        let mut cache = ParseCache::new();
        let cold = cache.get_or_parse("cold");
        let stable = cache.get_or_parse("stable");
        for i in 0..(PARSE_CACHE_CAPACITY + 32) {
            let again = cache.get_or_parse("stable");
            assert!(
                std::sync::Arc::ptr_eq(&stable, &again),
                "stable entry was reparsed at {i}"
            );
            cache.get_or_parse(&format!("k{i:08}"));
            assert!(
                cache.len() <= PARSE_CACHE_CAPACITY,
                "cache grew to {}",
                cache.len()
            );
        }
        let cold_again = cache.get_or_parse("cold");
        assert!(
            !std::sync::Arc::ptr_eq(&cold, &cold_again),
            "untouched entry stayed after more than a capacity of other texts"
        );
        assert!(cache.len() <= PARSE_CACHE_CAPACITY);
    }

    #[test]
    fn parse_cache_prefix_pair_stabilizes_without_reparsing() {
        let mut cache = ParseCache::new();
        let prefix = "fn main() {";
        let mut body = String::from("fn main() {\n    let x = 1;\n}");
        assert!(body.starts_with(prefix));
        for _ in 0..4 {
            cache.get_or_parse(prefix);
            cache.get_or_parse(&body);
        }
        let settled = cache.parses;
        let prefix_hit = cache.get_or_parse(prefix);
        let body_hit = cache.get_or_parse(&body);
        assert_eq!(cache.parses, settled);
        assert!(std::sync::Arc::ptr_eq(
            &prefix_hit,
            &cache.get_or_parse(prefix)
        ));
        assert!(std::sync::Arc::ptr_eq(
            &body_hit,
            &cache.get_or_parse(&body)
        ));

        let before_growth = cache.parses;
        for i in 0..8 {
            body.push_str(&format!("\n// {i}"));
            let again = cache.get_or_parse(prefix);
            assert!(std::sync::Arc::ptr_eq(&prefix_hit, &again));
            cache.get_or_parse(&body);
            assert!(cache.len() <= 2, "prefix pair left {} entries", cache.len());
        }
        assert_eq!(cache.parses, before_growth + 8);
        assert!(std::sync::Arc::ptr_eq(
            &prefix_hit,
            &cache.get_or_parse(prefix)
        ));
    }

    #[test]
    fn code_copy_reads_raw_fence_bytes() {
        let text = "```rust\r\n  let a = 1;\r\n\r\n```";
        let mut cache = ParseCache::new();
        let blocks = cache.get_or_parse(text);
        let index = blocks
            .iter()
            .position(|block| block.kind == BlockKind::Code)
            .expect("code block");
        assert_eq!(code_block_source(&blocks, index), "  let a = 1;\r\n\r\n");
    }

    #[test]
    fn code_stream_caret_fits_inside_code_line() {
        for rem in [16.0, 20.0, 24.0] {
            let line = super::font::DESCRIPTION_LINE_HEIGHT.to_pixels(gpui::px(rem));
            let top = code_caret_top(super::font::DESCRIPTION_LINE_HEIGHT, gpui::px(rem));
            assert!(top >= gpui::px(0.0), "caret top {top:?} at rem {rem}");
            let bottom = top + gpui::px(super::metrics::STREAM_CARET_HEIGHT);
            assert!(
                bottom <= line,
                "caret bottom {bottom:?} exceeds code line {line:?} at rem {rem}"
            );
        }
    }
}
