//! 终端显示的 gpui 胶水层。
//!
//! 行缓冲解析（CR / 退格 / EL / SGR）、按键到 PTY 字节映射与面板像素到列行
//! 估算在 [pawork_terminal]；本模块只把属性分段映射成主题色 StyledText runs，
//! 测量字符列宽、渲染行内光标，并用原生 EntityInputHandler 接入输入法。

use gpui::{
    font, App, Bounds, Context, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    FontWeight, Keystroke, Pixels, Point, Rgba, StyledText, TextRun, UTF16Selection, Window,
};
use std::ops::Range;

use super::theme::{font as theme_font, light};

pub(crate) use pawork_terminal::{size_from_bounds_scaled, TERMINAL_LINE_HEIGHT};

/// 面板像素变化后延迟下发 terminal_resize，避免拖拽窗口时连发。
pub(crate) const TERMINAL_RESIZE_DEBOUNCE: std::time::Duration =
    std::time::Duration::from_millis(80);

// ANSI 16 色适配浅色输出面；白色系使用中性灰，保持默认背景上的可读性。
const SGR_PALETTE: [u32; 16] = [
    0x1b1b1f, 0xb3352b, 0x2f7438, 0x765400, 0x245cca, 0x8b3f95, 0x116b80, 0x4b4b55, 0x5f5f6a,
    0xbd3124, 0x287b38, 0x806000, 0x306bce, 0x9c3aa6, 0x00798b, 0x5f5f6a,
];

fn palette_color(index: u8) -> Rgba {
    gpui::rgb(SGR_PALETTE[index.min(15) as usize])
}

fn cell_color(attrs: pawork_terminal::Attrs) -> (Rgba, Option<Rgba>) {
    let theme = light();
    let mut fg = attrs.fg.map(palette_color).unwrap_or(theme.text.emphasis);
    let mut bg = attrs.bg.map(palette_color);
    if attrs.inverse {
        let inverted_fg = bg.unwrap_or(theme.bg.base);
        bg = Some(fg);
        fg = inverted_fg;
    }
    if attrs.dim && !attrs.bold {
        fg = theme.text.secondary;
    }
    (fg, bg)
}

fn run_for(attrs: pawork_terminal::Attrs, len: usize) -> TextRun {
    let (color, background) = cell_color(attrs);
    let mut face = font(theme_font::MONO);
    if attrs.bold {
        face.weight = FontWeight::BOLD;
    }
    TextRun {
        len,
        font: face,
        color: color.into(),
        background_color: background.map(Into::into),
        underline: None,
        strikethrough: None,
    }
}

/// 用当前等宽字体测量非 ASCII 字符的列宽，避免 CJK 回移覆盖提示符。
pub(crate) fn terminal_screen(
    raw: &str,
    columns: u16,
    rows: u16,
    window: &Window,
) -> pawork_terminal::Screen {
    let mut screen = pawork_terminal::Screen::with_size(columns, rows);
    let mut widths = std::collections::HashMap::new();
    let mut run = run_for(pawork_terminal::Attrs::default(), 1);
    let cell = f32::from(
        window
            .text_system()
            .shape_line("m".into(), gpui::px(12.0), &[run.clone()], None)
            .width,
    )
    .max(1.0);
    screen.feed_with_width(raw, |ch| {
        if ch.is_ascii() {
            return 1;
        }
        *widths.entry(ch).or_insert_with(|| {
            run.len = ch.len_utf8();
            let width = window
                .text_system()
                .shape_line(ch.to_string().into(), gpui::px(12.0), &[run.clone()], None)
                .width;
            (f32::from(width) / cell).round().clamp(0.0, 2.0) as usize
        })
    });
    screen
}

/// 光标与预编辑文字嵌在 shell 的实际光标位置，不维护第二份命令草稿。
///
/// 逐行全量排版的参照实现，只供测试核对 [`TerminalScreenCache`] 的逐行结果；
/// 面板渲染走缓存加可见行窗口。
#[cfg(test)]
pub(crate) fn render_terminal_lines(
    screen: &pawork_terminal::Screen,
    preedit: &str,
    caret: bool,
) -> Vec<(gpui::SharedString, StyledText)> {
    compose_lines(screen, preedit, caret)
        .into_iter()
        .map(|(text, runs)| {
            let shared = gpui::SharedString::from(text.clone());
            (shared, StyledText::new(text).with_runs(runs))
        })
        .collect()
}

#[cfg(test)]
fn compose_lines(
    screen: &pawork_terminal::Screen,
    preedit: &str,
    caret: bool,
) -> Vec<(String, Vec<TextRun>)> {
    let (cursor_row, _) = screen.cursor();
    let cursor_byte = screen.cursor_byte_offset();
    screen
        .display_lines()
        .into_iter()
        .enumerate()
        .map(|(row, line)| {
            let (text, runs) = base_line(&line);
            if row == cursor_row && (caret || !preedit.is_empty()) {
                apply_cursor(text, runs, cursor_byte, preedit, caret)
            } else {
                (text, runs)
            }
        })
        .collect()
}

fn base_line(line: &pawork_terminal::StyledLine) -> (String, Vec<TextRun>) {
    let text = line.text.clone();
    let mut runs = line
        .spans
        .iter()
        .map(|span| run_for(span.attrs, span.len))
        .collect::<Vec<_>>();
    if runs.is_empty() {
        runs.push(run_for(pawork_terminal::Attrs::default(), text.len()));
    }
    (text, runs)
}

/// 光标反显与预编辑只改光标所在行；runs 的切分与原先逐行渲染一致。
fn apply_cursor(
    mut text: String,
    runs: Vec<TextRun>,
    cursor: usize,
    preedit: &str,
    caret: bool,
) -> (String, Vec<TextRun>) {
    let cursor = cursor.min(text.len());
    let char_len = text[cursor..].chars().next().map_or(0, char::len_utf8);
    let mut offset = 0;
    let mut cursor_runs = Vec::new();
    for run in runs {
        let end = offset + run.len;
        if offset <= cursor && cursor < end {
            if cursor > offset {
                cursor_runs.push(TextRun {
                    len: cursor - offset,
                    ..run.clone()
                });
            }
            if !preedit.is_empty() {
                cursor_runs.push(TextRun {
                    len: preedit.len(),
                    underline: Some(gpui::UnderlineStyle {
                        thickness: gpui::px(1.0),
                        color: Some(light().text.primary.into()),
                        wavy: false,
                    }),
                    ..run.clone()
                });
            }
            cursor_runs.push(TextRun {
                len: char_len,
                color: if caret {
                    light().bg.base.into()
                } else {
                    run.color
                },
                background_color: if caret {
                    Some(light().text.emphasis.into())
                } else {
                    run.background_color
                },
                ..run.clone()
            });
            if end > cursor + char_len {
                cursor_runs.push(TextRun {
                    len: end - cursor - char_len,
                    ..run
                });
            }
        } else {
            cursor_runs.push(run);
        }
        offset = end;
    }
    text.insert_str(cursor, preedit);
    (text, cursor_runs)
}

/// 上下多留的行数。滚动一帧内的亚像素差和内边距不能露出空白。
const TERMINAL_ROW_OVERSCAN: usize = 8;

/// 滚动内容里的一段：真实行，或用来撑高度的空白。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TerminalRowSegment {
    /// 行容器都是定宽 `w_full`，滚动内容宽度只取直接子元素的布局框，
    /// 所以空白段不需要带任何文字也不会改变横向范围。
    Gap {
        height_px: f32,
    },
    Lines {
        start: usize,
        end: usize,
    },
}

/// 视口内的行，加上跟随态下的尾部窗口。
///
/// 跟随态的 `scroll_to_bottom` 要到 prepaint 才改 offset。只按上一帧偏移建行会在贴底时漏掉新尾巴；
/// 只按尾巴建行会在从顶部跳回底部时漏掉落点。两处都建，重叠则合成一段。
/// 视口高度还未知时返回全部行，避免首帧按 0 高度裁成空白。
pub(crate) fn terminal_row_segments(
    line_count: usize,
    line_height_px: f32,
    pad_y_px: f32,
    viewport_height_px: f32,
    offset_y_px: f32,
    following: bool,
) -> Vec<TerminalRowSegment> {
    if line_count == 0 || line_height_px <= 0.0 || viewport_height_px <= 0.0 {
        return full_rows(line_count);
    }
    let lines_h = line_count as f32 * line_height_px;
    let max_scroll = (lines_h + pad_y_px * 2.0 - viewport_height_px).max(0.0);
    let scrolled = (-offset_y_px).max(0.0).min(max_scroll);
    let mut ranges = vec![row_window(
        scrolled,
        viewport_height_px,
        pad_y_px,
        line_height_px,
        line_count,
    )];
    if following {
        ranges.push(row_window(
            max_scroll,
            viewport_height_px,
            pad_y_px,
            line_height_px,
            line_count,
        ));
    }
    ranges.sort_by_key(|range| range.0);
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    let mut segments = Vec::new();
    let mut cursor = 0usize;
    for (start, end) in merged {
        if start > cursor {
            segments.push(gap_segment(cursor, start, line_height_px));
        }
        if end > start {
            segments.push(TerminalRowSegment::Lines { start, end });
        }
        cursor = end;
    }
    if cursor < line_count {
        segments.push(gap_segment(cursor, line_count, line_height_px));
    }
    segments
}

fn gap_segment(start: usize, end: usize, line_height_px: f32) -> TerminalRowSegment {
    TerminalRowSegment::Gap {
        height_px: (end - start) as f32 * line_height_px,
    }
}

fn full_rows(line_count: usize) -> Vec<TerminalRowSegment> {
    if line_count == 0 {
        Vec::new()
    } else {
        vec![TerminalRowSegment::Lines {
            start: 0,
            end: line_count,
        }]
    }
}

fn row_window(
    scroll_top: f32,
    viewport: f32,
    pad: f32,
    line_h: f32,
    count: usize,
) -> (usize, usize) {
    let overscan = TERMINAL_ROW_OVERSCAN as isize;
    let start = (((scroll_top - pad) / line_h).floor() as isize - overscan).max(0) as usize;
    let end = (((scroll_top + viewport - pad) / line_h).ceil() as isize + overscan).max(0) as usize;
    let start = start.min(count);
    let mut end = end.clamp(start, count);
    if start == end && count > 0 {
        if start >= count {
            return (count - 1, count);
        }
        end = (start + 1).min(count);
    }
    (start, end)
}

struct CachedLine {
    text: String,
    runs: Vec<TextRun>,
}

#[derive(Clone, PartialEq)]
struct TerminalScreenKey {
    revision: u64,
    session_id: Option<String>,
    columns: u16,
    rows: u16,
    /// 字符宽度测量与渲染字号都跟窗口 rem 走。
    rem_size: Pixels,
}

/// 按输出修订号缓存的终端屏幕。键未变时不重新解析。
pub(crate) struct TerminalScreenCache {
    key: Option<TerminalScreenKey>,
    screen: pawork_terminal::Screen,
    lines: Vec<CachedLine>,
    #[cfg(test)]
    parse_count: u64,
    #[cfg(test)]
    rendered_rows: usize,
    #[cfg(test)]
    rendered_ranges: Vec<(usize, usize)>,
    #[cfg(test)]
    show_all_lines: bool,
}

impl TerminalScreenCache {
    pub(crate) fn new() -> Self {
        Self {
            key: None,
            screen: pawork_terminal::Screen::new(),
            lines: Vec::new(),
            #[cfg(test)]
            parse_count: 0,
            #[cfg(test)]
            rendered_rows: 0,
            #[cfg(test)]
            rendered_ranges: Vec::new(),
            #[cfg(test)]
            show_all_lines: false,
        }
    }

    pub(crate) fn sync(&mut self, terminal: &crate::projection::TerminalState, window: &Window) {
        if self.matches(terminal, window.rem_size()) {
            return;
        }
        let screen = terminal_screen(&terminal.output, terminal.columns, terminal.rows, window);
        let lines = screen
            .display_lines()
            .iter()
            .map(base_line)
            .map(|(text, runs)| CachedLine { text, runs })
            .collect::<Vec<_>>();
        self.key = Some(TerminalScreenKey {
            revision: terminal.output_revision,
            session_id: terminal.session_id.clone(),
            columns: terminal.columns,
            rows: terminal.rows,
            rem_size: window.rem_size(),
        });
        self.screen = screen;
        self.lines = lines;
        #[cfg(test)]
        {
            self.parse_count += 1;
        }
    }

    fn matches(&self, terminal: &crate::projection::TerminalState, rem_size: Pixels) -> bool {
        self.key.as_ref().is_some_and(|key| {
            key.revision == terminal.output_revision
                && key.columns == terminal.columns
                && key.rows == terminal.rows
                && key.rem_size == rem_size
                && key.session_id.as_deref() == terminal.session_id.as_deref()
        })
    }

    pub(crate) fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub(crate) fn cursor(&self) -> (usize, usize) {
        self.screen.cursor()
    }

    pub(crate) fn cursor_visible(&self) -> bool {
        self.screen.cursor_visible
    }

    /// 视口高度未知，或测试要求与全量渲染对照时，不按行裁剪。
    #[cfg(test)]
    pub(crate) fn force_all_lines(&self) -> bool {
        self.show_all_lines
    }

    #[cfg(not(test))]
    #[allow(unused_variables)]
    pub(crate) fn force_all_lines(&self) -> bool {
        false
    }

    pub(crate) fn styled_row(&self, row: usize, preedit: &str, caret: bool) -> StyledText {
        let (text, runs) = self.composed_row(row, preedit, caret);
        StyledText::new(text).with_runs(runs)
    }

    fn composed_row(&self, row: usize, preedit: &str, caret: bool) -> (String, Vec<TextRun>) {
        let line = &self.lines[row];
        let (cursor_row, _) = self.screen.cursor();
        if row == cursor_row && (caret || !preedit.is_empty()) {
            apply_cursor(
                line.text.clone(),
                line.runs.clone(),
                self.screen.cursor_byte_offset(),
                preedit,
                caret,
            )
        } else {
            (line.text.clone(), line.runs.clone())
        }
    }

    #[cfg(test)]
    fn composed_lines(&self, preedit: &str, caret: bool) -> Vec<(String, Vec<TextRun>)> {
        (0..self.lines.len())
            .map(|row| self.composed_row(row, preedit, caret))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn note_rendered(&mut self, segments: &[TerminalRowSegment]) {
        self.rendered_rows = 0;
        self.rendered_ranges.clear();
        for segment in segments {
            if let TerminalRowSegment::Lines { start, end } = segment {
                self.rendered_rows += end - start;
                self.rendered_ranges.push((*start, *end));
            }
        }
    }
}

/// 缓存与当前输出一致时借用已解析屏幕；否则现算，不写缓存。
/// 无障碍树只有 `&self`，不能在建树时补缓存。
pub(crate) fn cached_terminal_screen<'a>(
    cache: &'a TerminalScreenCache,
    terminal: &crate::projection::TerminalState,
    window: &Window,
) -> std::borrow::Cow<'a, pawork_terminal::Screen> {
    if cache.matches(terminal, window.rem_size()) {
        std::borrow::Cow::Borrowed(&cache.screen)
    } else {
        std::borrow::Cow::Owned(terminal_screen(
            &terminal.output,
            terminal.columns,
            terminal.rows,
            window,
        ))
    }
}

/// 原生输入法接入点。只缓存尚未提交的 IME 预编辑；提交立即交给 PTY。
pub(crate) struct TerminalInput {
    focus: FocusHandle,
    preedit: String,
    selection: Range<usize>,
    pub cursor_bounds: Option<Bounds<Pixels>>,
}

pub(crate) enum TerminalInputEvent {
    Write(String),
    Changed,
}
impl EventEmitter<TerminalInputEvent> for TerminalInput {}
impl Focusable for TerminalInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl TerminalInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            preedit: String::new(),
            selection: 0..0,
            cursor_bounds: None,
        }
    }
    pub fn preedit(&self) -> &str {
        &self.preedit
    }
    pub fn is_composing(&self) -> bool {
        !self.preedit.is_empty()
    }
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.preedit.clear();
        self.selection = 0..0;
        cx.emit(TerminalInputEvent::Changed);
        cx.notify();
    }
}
impl EntityInputHandler for TerminalInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.preedit.encode_utf16().collect::<Vec<_>>();
        let start = range.start.min(text.len());
        let range = start..range.end.min(text.len()).max(start);
        *actual = Some(range.clone());
        String::from_utf16(&text[range]).ok()
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.selection.clone(),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.is_composing()
            .then(|| 0..self.preedit.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear(cx);
        if !text.is_empty() {
            cx.emit(TerminalInputEvent::Write(text.to_owned()));
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut utf16 = self.preedit.encode_utf16().collect::<Vec<_>>();
        let range = range.unwrap_or(0..utf16.len());
        let start = range.start.min(utf16.len());
        utf16.splice(
            start..range.end.min(utf16.len()).max(start),
            text.encode_utf16(),
        );
        self.preedit = String::from_utf16_lossy(&utf16);
        self.selection = selected
            .map(|r| start + r.start..start + r.end)
            .unwrap_or(utf16.len()..utf16.len());
        cx.emit(TerminalInputEvent::Changed);
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.cursor_bounds.unwrap_or(bounds))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.selection.end)
    }
}

/// 焦点在终端窗口时，把 gpui 按键映射成 PTY 字节。
pub(crate) fn keystroke_to_pty_bytes(keystroke: &Keystroke) -> Option<String> {
    pawork_terminal::key_to_pty_bytes(&pawork_terminal::KeyEvent {
        key: keystroke.key.to_string(),
        key_char: keystroke.key_char.as_ref().map(ToString::to_string),
        modifiers: pawork_terminal::Modifiers {
            control: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
            platform: keystroke.modifiers.platform,
            function: keystroke.modifiers.function,
        },
    })
}

pub(crate) fn terminal_text_size() -> gpui::Rems {
    theme_font::SM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_history_and_inline_composition_have_complete_text_runs() {
        let mut screen = pawork_terminal::Screen::with_size(40, 10);
        screen.feed("\r\n\r\n$ \x1b[31mecho\x1b[0m 中\x1b[1D");
        for preedit in ["", "中文"] {
            let lines = render_terminal_lines(&screen, preedit, true);
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[0].0.as_ref(), " ");
            assert!(lines[2].0.contains(preedit));
        }
    }

    #[test]
    fn gpui_keystrokes_convert_to_pty_bytes() {
        let ctrl_c = gpui::Keystroke::parse("ctrl-c").unwrap();
        assert_eq!(keystroke_to_pty_bytes(&ctrl_c).as_deref(), Some("\u{3}"));
        let up = gpui::Keystroke::parse("up").unwrap();
        assert_eq!(keystroke_to_pty_bytes(&up).as_deref(), Some("\u{1b}[A"));
        let shift_a = gpui::Keystroke {
            modifiers: gpui::Modifiers {
                shift: true,
                ..gpui::Modifiers::none()
            },
            key: "a".into(),
            key_char: Some("A".into()),
        };
        assert_eq!(keystroke_to_pty_bytes(&shift_a).as_deref(), Some("A"));
        let cmd_a = gpui::Keystroke::parse("cmd-a").unwrap();
        assert_eq!(keystroke_to_pty_bytes(&cmd_a), None);
    }

    #[test]
    fn terminal_row_windows_cover_viewport_and_follow_tail() {
        let line_h = 16.0;
        let pad = 4.0;
        let viewport = 160.0;
        let count = 100;
        let full = super::terminal_row_segments(count, line_h, pad, 0.0, 0.0, true);
        assert_eq!(
            full,
            vec![super::TerminalRowSegment::Lines {
                start: 0,
                end: count
            }]
        );

        let middle = super::terminal_row_segments(
            count,
            line_h,
            pad,
            viewport,
            -(pad + 50.0 * line_h),
            false,
        );
        assert_eq!(
            middle,
            vec![
                super::TerminalRowSegment::Gap {
                    height_px: 42.0 * line_h,
                },
                super::TerminalRowSegment::Lines { start: 42, end: 68 },
                super::TerminalRowSegment::Gap {
                    height_px: 32.0 * line_h,
                },
            ]
        );

        let split = super::terminal_row_segments(count, line_h, pad, viewport, 0.0, true);
        assert!(split
            .iter()
            .any(|segment| matches!(segment, super::TerminalRowSegment::Lines { start: 0, .. })));
        assert!(split
            .iter()
            .any(|segment| matches!(segment, super::TerminalRowSegment::Lines { end: 100, .. })));
        assert!(split
            .iter()
            .any(|segment| matches!(segment, super::TerminalRowSegment::Gap { .. })));
        let shown: usize = split
            .iter()
            .map(|segment| match segment {
                super::TerminalRowSegment::Lines { start, end } => end - start,
                super::TerminalRowSegment::Gap { .. } => 0,
            })
            .sum();
        assert!(shown < count);

        let max_scroll = count as f32 * line_h + pad * 2.0 - viewport;
        let tail = super::terminal_row_segments(count, line_h, pad, viewport, -max_scroll, true);
        assert!(tail
            .iter()
            .any(|segment| matches!(segment, super::TerminalRowSegment::Lines { end: 100, .. })));
        assert!(tail
            .iter()
            .all(|segment| !matches!(segment, super::TerminalRowSegment::Lines { start: 0, .. })));
        assert!(matches!(
            tail.first(),
            Some(super::TerminalRowSegment::Gap { .. })
        ));
    }

    #[gpui::test]
    fn cached_terminal_lines_match_direct_render_and_parse_once(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let sample =
                "\u{1b}[31mred\u{1b}[0m plain\rOVER\nsecond\u{8}X\n\u{1b}[1m中文\u{1b}[0m wide\n";
            let mut terminal = crate::projection::TerminalState {
                session_id: Some("term-a".into()),
                output: sample.into(),
                output_revision: 1,
                columns: 80,
                rows: 24,
                ..crate::projection::TerminalState::default()
            };
            let mut cache = super::TerminalScreenCache::new();
            cache.sync(&terminal, window);
            cache.sync(&terminal, window);
            assert_eq!(cache.parse_count, 1);
            assert!(cache.matches(&terminal, window.rem_size()));
            assert!(!cache.matches(&terminal, window.rem_size() + gpui::px(1.0)));
            terminal.session_id = Some("term-b".into());
            assert!(!cache.matches(&terminal, window.rem_size()));
            terminal.session_id = Some("term-a".into());

            let direct =
                super::terminal_screen(&terminal.output, terminal.columns, terminal.rows, window);
            for preedit in ["", "预编辑"] {
                for caret in [false, true] {
                    let expected = super::compose_lines(&direct, preedit, caret);
                    let cached = cache.composed_lines(preedit, caret);
                    assert_eq!(cached.len(), expected.len());
                    let rendered = super::render_terminal_lines(&direct, preedit, caret);
                    for ((text, runs), (cached_text, cached_runs)) in
                        expected.iter().zip(cached.iter())
                    {
                        assert_eq!(cached_text, text);
                        assert_eq!(cached_runs, runs);
                        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), text.len());
                    }
                    for ((text, _), (rendered_text, _)) in expected.iter().zip(rendered.iter()) {
                        assert_eq!(rendered_text.as_ref(), text);
                    }
                    assert!(expected.iter().any(|(text, _)| text.contains('中')));
                    assert!(expected.iter().any(|(_, runs)| runs.len() > 1));
                }
            }

            terminal.output.push_str("\nNEW-LINE");
            terminal.output_revision += 1;
            cache.sync(&terminal, window);
            assert_eq!(cache.parse_count, 2);
            assert!(cache
                .composed_lines("", false)
                .iter()
                .any(|(text, _)| text.contains("NEW-LINE")));

            terminal.columns = 40;
            cache.sync(&terminal, window);
            assert_eq!(cache.parse_count, 3);
        });
    }

    #[gpui::test]
    fn terminal_page_reuses_parse_and_virtualizes_rows(cx: &mut gpui::TestAppContext) {
        let platform = std::sync::Arc::new(crate::platform::Platform::new());
        let socket = std::env::temp_dir().join("terminal-screen-cache.sock");
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::ui::AppView::new(platform, socket, None, cx));
        let mut output = "宽".repeat(30);
        output.push('\n');
        for index in 1..6000 {
            output.push_str(&format!("L{index:04}\n"));
        }
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.projection.connection = crate::projection::ConnectionState::Connected {
                    instance_id: "term-cache".into(),
                };
                view.projection.workspace_id = Some("ws-a".into());
                view.projection
                    .apply_terminal_created("ws-a".into(), "term-a".into());
                assert!(view.projection.apply_terminal_output("term-a", &output));
                view.inspector_open = true;
                view.inspector_motion
                    .snap(crate::ui::theme::metrics::INSPECTOR_WIDTH);
                view.inspector_tab = crate::ui::inspector::InspectorTab::Terminal;
                view.terminal_scroll.jump_to_bottom();
            });
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        draw(cx);
        draw(cx);
        cx.update(|window, cx| {
            let view = view.read(cx);
            assert_eq!(view.terminal_screen_cache.parse_count, 1);
            assert!(view.terminal_screen_cache.line_count() > 5000);
            assert!(view.terminal_screen_cache.lines[0].text.contains('宽'));
            assert_eq!(view.terminal_screen_cache.lines[4000].text, "L4000");
            let shown = view.terminal_screen_cache.rendered_rows;
            assert!(
                shown * 4 < view.terminal_screen_cache.line_count(),
                "virtualized {shown} rows"
            );
            assert!(view
                .terminal_screen_cache
                .rendered_ranges
                .iter()
                .all(|(start, _)| *start > 0));
            assert!(f32::from(view.terminal_scroll.handle().bounds().size.height) > 40.0);
            let tree = view.accessibility_tree(window, cx);
            let node = tree.find("terminal-output").expect("terminal output");
            assert!(node.value.as_deref().unwrap_or("").contains("L5999"));
            assert_eq!(view.terminal_screen_cache.parse_count, 1);
        });
        let virtual_max = cx.update(|_, cx| view.read(cx).terminal_scroll.handle().max_offset());
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.terminal_screen_cache.show_all_lines = true;
            });
        });
        draw(cx);
        let full_max = cx.update(|_, cx| view.read(cx).terminal_scroll.handle().max_offset());
        assert_eq!(full_max.height, virtual_max.height);
        assert_eq!(full_max.width, virtual_max.width);
        assert_eq!(
            cx.update(|_, cx| view.read(cx).terminal_screen_cache.parse_count),
            1
        );
        cx.update(|window, cx| {
            view.update(cx, |view, _| {
                view.terminal_screen_cache.show_all_lines = false;
                let scale = f32::from(window.rem_size()) / crate::ui::theme::font::BASE_REM_PIXELS;
                let line_h = super::TERMINAL_LINE_HEIGHT * scale;
                let pad = pawork_terminal::TERMINAL_OUTPUT_PAD_Y * scale;
                view.terminal_scroll.handle().set_offset(gpui::point(
                    gpui::px(0.0),
                    gpui::px(-(pad + 4000.0 * line_h)),
                ));
                view.terminal_scroll.sync_following();
                assert!(!view.terminal_scroll.is_following());
            });
        });
        draw(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view
                .terminal_screen_cache
                .rendered_ranges
                .iter()
                .any(|(start, end)| *start <= 4000 && 4000 < *end));
            assert_eq!(view.terminal_screen_cache.parse_count, 1);
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.terminal_scroll.jump_to_bottom();
            });
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.terminal_scroll.is_scrolled_to_bottom());
                view.terminal_scroll.content_arriving();
                assert!(view
                    .projection
                    .apply_terminal_output("term-a", "TAIL-MARKER\n"));
                view.terminal_scroll.follow_new_content();
            });
        });
        draw(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view.terminal_scroll.is_following());
            assert!(view.terminal_scroll.is_scrolled_to_bottom());
            assert_eq!(view.terminal_screen_cache.parse_count, 2);
            let marker = view
                .terminal_screen_cache
                .lines
                .iter()
                .position(|line| line.text.contains("TAIL-MARKER"))
                .expect("marker line");
            assert!(view
                .terminal_screen_cache
                .rendered_ranges
                .iter()
                .any(|(start, end)| *start <= marker && marker < *end));
        });
    }
}
