//! 单行/多行 Composer 输入框。
//!
//! Adapted from gpui 0.2.2 examples/input.rs (Apache-2.0).
//! 裁剪范围：保留内容/占位符/marked_range（IME）/UTF16Selection、
//! Backspace/Delete/Home/End/左右/Paste，以及点击聚焦（波 C 多轮/IME 必需）。
//! R5 Wave B：shift 选择、鼠标点选/拖选、Copy/Cut/SelectAll、Undo/Redo、overflow scroll。

use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use super::theme::{font, light, metrics};
use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, ClipboardItem, Context,
    CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, Font, GlobalElementId, Hsla, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, ScrollHandle, ShapedLine, SharedString,
    StrikethroughStyle, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Home,
        SelectLeft,
        SelectRight,
        SelectToLineStart,
        SelectToLineEnd,
        SelectAll,
        End,
        Paste,
        NewLine,
        Cut,
        Copy,
        Undo,
        Redo,
        SendMessage,
        EditorIndent,
        EditorUp,
        EditorDown,
        EditorSelectUp,
        EditorSelectDown,
    ]
);

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    element_id: SharedString,
    secure: bool,
    read_only: bool,
    soft_wrap: bool,
    code_editor: bool,
    min_height: f32,
    max_height: f32,
    selected_range: Range<usize>,
    selection_reversed: bool,
    is_selecting: bool,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    scroll: ScrollHandle,
    pending_caret_scroll: bool,
    last_line_height: Pixels,
    marked_range: Option<Range<usize>>,
    /// 全文视觉行。命中、IME、光标与滚动共用；绘制裁剪不得缩短这份数据。
    last_layout: Option<Rc<Vec<ShapedLine>>>,
    last_line_starts: Rc<Vec<usize>>,
    last_bounds: Option<gpui::Bounds<Pixels>>,
    /// 同一份正文的排版备忘，最近使用的在前，最多 `SHAPE_MEMO_SLOTS` 份。
    /// 只改光标、选区或滚动时键不变，直接复用，不再逐行 shaping。
    /// 放在 RefCell 里，是为了在布局测高的共享借用中写入，而不在布局途中 update 实体。
    shape_memos: RefCell<Vec<ShapedMemo>>,
    /// 代码编辑器 / 只读长行的最小内容宽。与视觉行备忘分开，避免挤掉 prepaint 槽。
    editor_width_memo: RefCell<Option<EditorWidthMemo>>,
    #[cfg(test)]
    shape_calls: Cell<u64>,
    #[cfg(test)]
    lines_painted: u64,
}

/// secure 模式掩码字符（U+2022，3 字节 UTF-8）；每个 grapheme 一个。
const SECURE_MASK: &str = "•";

/// 撤销栈最多保留的快照数。每次替换、`set_text`、`clear` 都压入整份文本；
/// 不封顶时逐字输入会按 O(n²) 把历史留到关窗。超出后丢弃最旧的快照。
const UNDO_STACK_LIMIT: usize = 256;

/// 排版备忘的份数。同一帧里布局引擎会按不同可用宽度多次测高（无宽度约束、
/// 确定宽度），prepaint 在占位符颜色或 IME 组合下划线下又是另一个键。
/// 少于这些键的个数时备忘会在一帧之内互相挤掉，等于没有缓存。
const SHAPE_MEMO_SLOTS: usize = 4;

/// SET-010：API key 单行语义。secure 输入剔除 CR/LF（粘贴 / AX set-value / IME 共用）。
fn sanitize_secure<'a>(secure: bool, text: &'a str) -> Cow<'a, str> {
    if !secure {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace(['\r', '\n'], ""))
}

#[derive(Clone)]
struct EditSnapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

/// 影响视觉行断行与字形的全部输入。任一项不等就重算，宁可多排一次。
#[derive(PartialEq)]
struct ShapeKey {
    text: SharedString,
    font: Font,
    color: Hsla,
    background_color: Option<Hsla>,
    underline: Option<UnderlineStyle>,
    strikethrough: Option<StrikethroughStyle>,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    wraps: bool,
    marked: Option<Range<usize>>,
    /// 组合区下划线。`marked` 为空时不参与绘制，厚度 / 颜色仍进入键。
    mark_underline: UnderlineStyle,
}

impl ShapeKey {
    fn new(
        text: SharedString,
        base: &TextRun,
        marked: Option<Range<usize>>,
        font_size: Pixels,
        line_height: Pixels,
        wrap_width: Option<Pixels>,
        wraps: bool,
    ) -> Self {
        Self {
            text,
            font: base.font.clone(),
            color: base.color,
            background_color: base.background_color,
            underline: base.underline,
            strikethrough: base.strikethrough,
            font_size,
            line_height,
            wrap_width,
            wraps,
            marked,
            mark_underline: UnderlineStyle {
                color: Some(base.color),
                thickness: px(metrics::UNDERLINE_THICKNESS),
                wavy: false,
            },
        }
    }
}

struct ShapedMemo {
    key: ShapeKey,
    lines: Rc<Vec<ShapedLine>>,
    starts: Rc<Vec<usize>>,
}

struct EditorWidthMemo {
    text: SharedString,
    font: Font,
    color: Hsla,
    font_size: Pixels,
    width: Pixels,
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut input = Self::with_placeholder(
            "Message Pawork… (Enter to send, Shift+Enter for newline)",
            cx,
        );
        input.soft_wrap = true;
        input
    }

    pub fn with_placeholder(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            element_id: SharedString::from("composer-input"),
            secure: false,
            read_only: false,
            soft_wrap: false,
            code_editor: false,
            min_height: metrics::COMPOSER_INPUT_MIN_HEIGHT,
            max_height: composer_input_max_height(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_line_starts: Rc::new(Vec::new()),
            last_bounds: None,
            shape_memos: RefCell::new(Vec::new()),
            editor_width_memo: RefCell::new(None),
            #[cfg(test)]
            shape_calls: Cell::new(0),
            #[cfg(test)]
            lines_painted: 0,
            is_selecting: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            scroll: ScrollHandle::new(),
            pending_caret_scroll: false,
            last_line_height: px(metrics::ZERO),
        }
    }

    pub fn code_editor(mut self) -> Self {
        self.code_editor = true;
        self.min_height = 24.;
        self
    }

    fn editor_indent(&mut self, _: &EditorIndent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_composing() {
            self.replace_text_in_range(None, "    ", window, cx);
        }
        cx.stop_propagation();
    }
    fn editor_move(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        let pos = self.cursor_offset();
        let ranges = line_byte_ranges(&self.content);
        let row = ranges
            .iter()
            .rposition(|(start, _)| *start <= pos)
            .unwrap_or(0);
        let next = if down {
            (row + 1).min(ranges.len() - 1)
        } else {
            row.saturating_sub(1)
        };
        let column = self.content[ranges[row].0..pos].graphemes(true).count();
        let (start, end) = ranges[next];
        let offset = self.content[start..end]
            .grapheme_indices(true)
            .nth(column)
            .map_or(end, |(i, _)| start + i);
        if select {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
        cx.stop_propagation();
    }
    pub fn text(&self) -> &str {
        &self.content
    }

    /// IME 组合中（marked_range 存在）：Enter 属于输入法确认，不触发发送。
    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.push_undo();
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_line_starts = Rc::new(Vec::new());
        self.last_bounds = None;
        cx.notify();
    }

    /// Composer 动态 hint：空内容时显示，颜色走 theme placeholder token。
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder == placeholder {
            return;
        }
        self.placeholder = placeholder;
        cx.notify();
    }

    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    /// 覆盖 GPUI element id（Composer 默认 `composer-input`；Terminal 用
    /// `terminal-input`，避免与 Composer AX 节点冲突）。
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.element_id = id.into();
        self
    }

    /// Product panels opt into the window's keyboard traversal explicitly.
    pub fn tab_stop(mut self, enabled: bool) -> Self {
        self.focus_handle = self.focus_handle.tab_stop(enabled);
        self
    }

    /// 覆盖高度钳制。Composer 走面板预算；Terminal 独立 28–220，不被
    /// Composer 面板预算截断。
    pub fn height_clamp(mut self, min: f32, max: f32) -> Self {
        self.min_height = min;
        self.max_height = max.max(min);
        self
    }

    /// SET-010 secure 模式：渲染按 grapheme 掩码，Copy/Cut 不写剪贴板，
    /// 换行被剔除（API key 单行语义）；明文只留在本实体内存与编辑栈，
    /// AX value 由宿主发布掩码（本组件不参与 AX 树构建）。
    pub fn secure(mut self) -> Self {
        self.secure = true;
        self
    }

    /// 可选中复制的只读信息；内部 reset_text 仍可跟随 Host 更新。
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self.focus_handle = self.focus_handle.tab_stop(true);
        self
    }

    /// secure 掩码串（非 secure 或空内容返回 None；空内容走 placeholder）。
    pub(crate) fn secure_mask(&self) -> Option<String> {
        if !self.secure || self.content.is_empty() {
            return None;
        }
        Some(self.content.graphemes(true).map(|_| SECURE_MASK).collect())
    }

    /// 显示文本字节长（secure：grapheme 数 × 掩码字节长）。
    fn display_text_len(&self) -> usize {
        if !self.secure {
            return self.content.len();
        }
        self.content.graphemes(true).count() * SECURE_MASK.len()
    }

    /// content 字节偏移 → 显示文本字节偏移（grapheme 一一对应）。
    fn to_display_offset(&self, offset: usize) -> usize {
        if !self.secure {
            return offset;
        }
        let offset = offset.min(self.content.len());
        self.content[..offset].graphemes(true).count() * SECURE_MASK.len()
    }

    /// 显示文本字节偏移 → content 字节偏移（越界回落末尾）。
    fn from_display_offset(&self, offset: usize) -> usize {
        if !self.secure {
            return offset;
        }
        self.content
            .grapheme_indices(true)
            .nth(offset / SECURE_MASK.len())
            .map(|(index, _)| index)
            .unwrap_or(self.content.len())
    }

    /// 由原生 Accessibility set-value 入口替换全文；与普通输入相同地把光标
    /// 收到末尾并清除 IME marked range / 旧布局缓存。
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.push_undo();
        self.content = sanitize_secure(self.secure, text.into().as_ref())
            .into_owned()
            .into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_line_starts = Rc::new(Vec::new());
        self.last_bounds = None;
        self.pending_caret_scroll = true;
        cx.notify();
    }

    /// 布局后使用实际显示行数；首帧尚未测量时按显式行保底。
    pub fn visual_line_count(&self) -> usize {
        self.last_layout.as_ref().map_or_else(
            || line_byte_ranges(&self.content).len().max(1),
            |lines| lines.len(),
        )
    }

    pub(crate) fn viewport_height(&self) -> Option<f32> {
        self.last_bounds
            .map(|_| f32::from(self.scroll.bounds().size.height))
    }

    fn display_text(&self) -> SharedString {
        if let Some(mask) = self.secure_mask() {
            mask.into()
        } else if self.content.is_empty() {
            self.placeholder.clone()
        } else {
            self.content.clone()
        }
    }

    fn wraps(&self) -> bool {
        self.soft_wrap && !self.secure && !self.read_only
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn restore_snapshot(&mut self, snap: EditSnapshot) {
        self.content = snap.content;
        self.selected_range = snap.selected_range;
        self.selection_reversed = snap.selection_reversed;
        self.marked_range = None;
        self.last_layout = None;
        self.last_line_starts = Rc::new(Vec::new());
        self.last_bounds = None;
        self.is_selecting = false;
        self.pending_caret_scroll = true;
    }

    fn push_undo(&mut self) {
        let snap = if let Some(marked) = &self.marked_range {
            let content = format!(
                "{}{}",
                &self.content[..marked.start],
                &self.content[marked.end..]
            );
            EditSnapshot {
                content: content.into(),
                selected_range: marked.start..marked.start,
                selection_reversed: false,
            }
        } else {
            self.snapshot()
        };
        self.undo_stack.push(snap);
        // 每条编辑独立入栈，不与上一次（含 IME commit 之前的编辑）合并。
        let overflow = self.undo_stack.len().saturating_sub(UNDO_STACK_LIMIT);
        if overflow > 0 {
            self.undo_stack.drain(..overflow);
        }
        self.redo_stack.clear();
    }

    #[cfg(test)]
    pub(crate) fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[cfg(test)]
    pub(crate) fn shape_calls(&self) -> u64 {
        self.shape_calls.get()
    }

    #[cfg(test)]
    pub(crate) fn lines_painted(&self) -> u64 {
        self.lines_painted
    }

    fn record_shapes(&self, count: u64) {
        #[cfg(test)]
        {
            self.shape_calls
                .set(self.shape_calls.get().saturating_add(count));
        }
        #[cfg(not(test))]
        {
            let _ = count;
        }
    }

    fn record_painted(&mut self, count: u64) {
        #[cfg(test)]
        {
            self.lines_painted = self.lines_painted.saturating_add(count);
        }
        #[cfg(not(test))]
        {
            let _ = count;
        }
    }

    fn recall_shape(&self, key: &ShapeKey) -> Option<(Rc<Vec<ShapedLine>>, Rc<Vec<usize>>)> {
        let mut memos = self.shape_memos.borrow_mut();
        let hit = memos.iter().position(|memo| memo.key.eq(key))?;
        // 命中的换到最前，未命中时挤掉的是最久未用的那份。
        if hit > 0 {
            let memo = memos.remove(hit);
            memos.insert(0, memo);
        }
        let memo = memos.first()?;
        Some((Rc::clone(&memo.lines), Rc::clone(&memo.starts)))
    }

    fn remember_shape(&self, key: ShapeKey, lines: Rc<Vec<ShapedLine>>, starts: Rc<Vec<usize>>) {
        let mut memos = self.shape_memos.borrow_mut();
        // 正文已变的备忘不会再命中，立刻放掉，大文件不必多留几份旧排版。
        memos.retain(|memo| memo.key.text == key.text);
        memos.insert(0, ShapedMemo { key, lines, starts });
        memos.truncate(SHAPE_MEMO_SLOTS);
    }

    /// 命中时复用上一份全文视觉行与 byte 起点。`ShapedLine` 的字形是 `Arc`，
    /// 这里再用 `Rc` 包住整份 `Vec`，测高与 prepaint 不用各克隆一遍行。
    fn cached_visual_lines(
        &self,
        key: ShapeKey,
        base: &TextRun,
        window: &Window,
    ) -> (Rc<Vec<ShapedLine>>, Rc<Vec<usize>>) {
        if let Some(hit) = self.recall_shape(&key) {
            return hit;
        }
        let (lines, starts, shapes) = shape_visual_lines(
            &key.text,
            base,
            key.marked.as_ref(),
            key.font_size,
            key.wrap_width,
            window,
        );
        self.record_shapes(shapes);
        let lines = Rc::new(lines);
        let starts = Rc::new(starts);
        self.remember_shape(key, Rc::clone(&lines), Rc::clone(&starts));
        (lines, starts)
    }

    /// 与 `content.lines()` + 无下划线的 `shape_line` 同口径。键不含选区。
    fn cached_unwrapped_content_width(
        &self,
        font: &Font,
        color: Hsla,
        font_size: Pixels,
        window: &Window,
    ) -> Pixels {
        // 先取出键再比较，避免 RefCell 借用与 content 借用叠在一起。
        let cached = self.editor_width_memo.borrow().as_ref().map(|memo| {
            (
                memo.text.clone(),
                memo.font.clone(),
                memo.color,
                memo.font_size,
                memo.width,
            )
        });
        if let Some((text, memo_font, memo_color, memo_size, width)) = cached {
            if text == self.content
                && memo_font.eq(font)
                && memo_color == color
                && memo_size == font_size
            {
                return width;
            }
        }
        let mut shapes = 0u64;
        let width = self
            .content
            .lines()
            .map(|line| {
                shapes += 1;
                window
                    .text_system()
                    .shape_line(
                        line.to_string().into(),
                        font_size,
                        &[TextRun {
                            len: line.len(),
                            font: font.clone(),
                            color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                    )
                    .width
            })
            .fold(px(0.), |width, next| width.max(next));
        self.record_shapes(shapes);
        *self.editor_width_memo.borrow_mut() = Some(EditorWidthMemo {
            text: self.content.clone(),
            font: font.clone(),
            color,
            font_size,
            width,
        });
        width
    }

    pub(crate) fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    pub(crate) fn replace_byte_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_to_utf16(&range);
        self.replace_text_in_range(Some(range), text, window, cx);
    }

    pub(crate) fn reset_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        let end = if self.code_editor {
            0
        } else {
            self.content.len()
        };
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_line_starts = Rc::new(Vec::new());
        self.last_bounds = None;
        self.is_selecting = false;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.pending_caret_scroll = true;
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        // SET-010：secure 输入不把明文写入剪贴板（no-op 而非报错）。
        if self.secure {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        // SET-010：secure 输入禁止 Cut 泄漏明文。
        if self.secure || self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
        self.replace_text_in_range(None, "", window, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.snapshot());
        self.restore_snapshot(prev);
        cx.notify();
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.snapshot());
        self.restore_snapshot(next);
        cx.notify();
    }
    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.secure {
                // API key 单行语义：剔除粘贴带入的换行（含尾随换行）。
                text.replace(['\r', '\n'], "")
            } else {
                text.replace("\r\n", "\n")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn new_line(&mut self, _: &NewLine, window: &mut Window, cx: &mut Context<Self>) {
        if self.secure || (self.code_editor && self.is_composing()) {
            return;
        }
        self.replace_text_in_range(None, "\n", window, cx);
        cx.stop_propagation();
    }

    /// 点击 Composer 必须把焦点拉回输入框。`track_focus` 会注册自动聚焦，
    /// 但点过侧栏/时间线后仍需要显式 `window.focus`，否则键盘/IME/粘贴
    /// 进不了第二轮。
    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        let index = self.index_for_mouse_position(event.position, window);
        if event.modifiers.shift {
            self.select_to(index, cx);
        } else {
            self.move_to(index, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position, window), cx);
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.pending_caret_scroll = true;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.pending_caret_scroll = true;
        cx.notify()
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>, window: &Window) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        let Some(lines) = self.last_layout.as_ref() else {
            return 0;
        };
        if lines.is_empty() {
            return 0;
        }
        let line_height = if self.last_line_height > px(metrics::ZERO) {
            self.last_line_height
        } else {
            window.line_height()
        };
        let viewport = self.scroll.bounds();
        let hit_bounds = if viewport.size.height > px(metrics::ZERO) {
            viewport
        } else {
            bounds
        };
        if position.y < hit_bounds.top() {
            return 0;
        }
        if position.y > hit_bounds.bottom() {
            return self.content.len();
        }
        // last_bounds 已归一化为布局原点（见 PrepaintState::content_bounds），
        // 内容 y = 视口内 y − scroll offset；该式在稳态帧与滚动后一帧的
        // 过渡态下均成立。
        let content_y = f32::from(position.y - bounds.top()) - f32::from(self.scroll.offset().y);
        let mut index = 0usize;
        if line_height > px(metrics::ZERO) {
            index = (content_y.max(0.0) / f32::from(line_height)) as usize;
        }
        index = index.min(lines.len() - 1);
        let line = &lines[index];
        let start = *self.last_line_starts.get(index).unwrap_or(&0);
        let local = line.closest_index_for_x(position.x - bounds.left() - self.scroll.offset().x);
        // last_layout 为显示文本（secure 掩码）空间：换算回 content 偏移。
        let display_index = (start + local).min(self.display_text_len());
        self.from_display_offset(display_index)
    }

    fn scroll_caret_into_view(&mut self) {
        if self.last_line_starts.is_empty() || self.last_line_height <= px(metrics::ZERO) {
            return;
        }
        // 视口必须取 ScrollHandle 记录的容器高；last_bounds 是完整内容高，
        // 拿它当视口会让「caret 超出视口」永不成立（R5 Wave B 评审 F3 死症）。
        let viewport = f32::from(self.scroll.bounds().size.height);
        if viewport <= 0.0 {
            // 容器尚未 prepaint，等下一帧（pending 标记保留）。
            return;
        }
        let Some((line_index, _)) = line_index_for_offset(
            &self.last_line_starts,
            self.to_display_offset(self.cursor_offset()),
        ) else {
            return;
        };
        let line_top = f32::from(self.last_line_height) * line_index as f32;
        let line_bottom = line_top + f32::from(self.last_line_height);
        let current = f32::from(self.scroll.offset().y);
        let mut next = current;
        if line_top + current < 0.0 {
            next = -line_top;
        } else if line_bottom + current > viewport {
            next = viewport - line_bottom;
        }
        let mut offset = self.scroll.offset();
        if self.read_only || self.code_editor {
            if let Some(line) = self
                .last_layout
                .as_ref()
                .and_then(|lines| lines.get(line_index))
            {
                let cursor = self.cursor_offset() - self.last_line_starts[line_index];
                let x = line.x_for_index(cursor);
                let width = self.scroll.bounds().size.width - px(16.);
                if x + offset.x < px(0.) {
                    offset.x = -x;
                } else if x + offset.x > width {
                    offset.x = width - x;
                }
            }
        }
        offset.y = px(next);
        if offset != self.scroll.offset() {
            self.scroll.set_offset(offset);
        }
        self.pending_caret_scroll = false;
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let new_text = sanitize_secure(self.secure, new_text);
        self.push_undo();
        self.content = (self.content[0..range.start].to_owned()
            + new_text.as_ref()
            + &self.content[range.end..])
            .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        cx.notify();
        self.pending_caret_scroll = true;
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let new_text = sanitize_secure(self.secure, new_text);
        self.content = (self.content[0..range.start].to_owned()
            + new_text.as_ref()
            + &self.content[range.end..])
            .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selection| {
                let byte_offset = |offset| {
                    let mut utf16 = 0;
                    new_text
                        .char_indices()
                        .find_map(|(index, ch)| {
                            if utf16 >= offset {
                                Some(index)
                            } else {
                                utf16 += ch.len_utf16();
                                None
                            }
                        })
                        .unwrap_or(new_text.len())
                };
                range.start + byte_offset(selection.start)..range.start + byte_offset(selection.end)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());

        self.pending_caret_scroll = true;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: gpui::Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        let lines = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        // IME 标记范围以 content 偏移表达；布局在显示文本空间。
        let range = self.to_display_offset(range.start)..self.to_display_offset(range.end);
        let (line_index, line_start) = line_index_for_offset(&self.last_line_starts, range.start)?;
        let line = lines.get(line_index)?;
        let line_height = self.last_line_height;
        let local_start = range.start.saturating_sub(line_start);
        let local_end = range.end.saturating_sub(line_start).min(line.len());
        let origin = self
            .last_bounds
            .map_or(bounds.origin, |bounds| bounds.origin)
            + self.scroll.offset();
        let top = origin.y + line_height * line_index as f32;
        Some(gpui::Bounds::from_corners(
            point(origin.x + line.x_for_index(local_start), top),
            point(origin.x + line.x_for_index(local_end), top + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.last_bounds?;
        Some(self.offset_to_utf16(self.index_for_mouse_position(point, window)))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Rc<Vec<ShapedLine>>,
    line_starts: Rc<Vec<usize>>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    /// 去掉滚动平移的布局原点 bounds（origin − element_offset）。GPUI 0.2.2
    /// 滚动容器子元素 prepaint bounds 是否含 scroll offset 取决于帧时序，
    /// 归一化后鼠标 / IME 坐标映射在任何帧状态下都一致。
    content_bounds: gpui::Bounds<Pixels>,
}

fn line_byte_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx));
            start = idx + 1;
        }
    }
    ranges.push((start, text.len()));
    ranges
}

/// 测高与绘制共用 GPUI 换行边界。每个显示行保留原文 byte 起点，
/// 光标、选择、鼠标、IME 与滚动继续消费同一份行布局，不改草稿内容。
fn shape_visual_lines(
    text: &SharedString,
    base: &TextRun,
    marked: Option<&Range<usize>>,
    font_size: Pixels,
    wrap_width: Option<Pixels>,
    window: &Window,
) -> (Vec<ShapedLine>, Vec<usize>, u64) {
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    let mut shapes = 0u64;
    for (start, end) in line_byte_ranges(text) {
        let mut boundaries = vec![start];
        if let Some(width) = wrap_width {
            let runs = runs_for_span(start, end, base, marked);
            shapes += 1;
            let wrapped = window
                .text_system()
                .shape_text(
                    text[start..end].to_string().into(),
                    font_size,
                    &runs,
                    Some((width - px(metrics::CURSOR_WIDTH)).max(px(1.))),
                    None,
                )
                .expect("input text shaping");
            for line in wrapped {
                for boundary in line.wrap_boundaries() {
                    let index =
                        line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                    // 输入操作以 grapheme 为单位，不能把组合字符拆到两行。
                    let index = text[start..end]
                        .grapheme_indices(true)
                        .map(|(offset, _)| offset)
                        .take_while(|offset| *offset <= index)
                        .last()
                        .unwrap_or(0);
                    if start + index > *boundaries.last().unwrap() {
                        boundaries.push(start + index);
                    }
                }
            }
        }
        boundaries.push(end);
        let mut index = 0;
        while index + 1 < boundaries.len() {
            let start = boundaries[index];
            let mut end = boundaries[index + 1];
            let mut shape = |line_end| {
                shapes += 1;
                window.text_system().shape_line(
                    text[start..line_end].to_string().into(),
                    font_size,
                    &runs_for_span(start, line_end, base, marked),
                    None,
                )
            };
            let mut line = shape(end);
            if let Some(width) = wrap_width {
                let width = (width - px(metrics::CURSOR_WIDTH)).max(px(1.));
                // grapheme 边界修正与行首重新 shaping 可能改变字宽；以最终
                // 显示行复核，让剩余文字进入下一行，不能在右侧裁掉。
                while line.width > width {
                    let fit = line.closest_index_for_x(width);
                    let next_end = text[start..end]
                        .grapheme_indices(true)
                        .map(|(offset, _)| offset)
                        .filter(|offset| *offset > 0 && *offset <= fit)
                        .last();
                    let Some(next_end) = next_end else {
                        break;
                    };
                    end = start + next_end;
                    line = shape(end);
                }
            }
            if end < boundaries[index + 1] {
                if index + 2 == boundaries.len() {
                    boundaries.insert(index + 1, end);
                } else {
                    boundaries[index + 1] = end;
                }
            }
            lines.push(line);
            starts.push(start);
            index += 1;
        }
    }
    (lines, starts, shapes)
}

/// 与 `Bounds::intersects` 的纵向条件一致：边相贴不算相交。
fn vertically_intersects(top: Pixels, bottom: Pixels, mask: &gpui::Bounds<Pixels>) -> bool {
    top < mask.bottom() && bottom > mask.top()
}

/// 均匀行高下的候选下标。两侧各多留一行，最终仍用纵向相交判定，避免浮点误差漏行。
fn visible_line_span(
    origin_y: Pixels,
    line_height: Pixels,
    len: usize,
    mask: &gpui::Bounds<Pixels>,
) -> Range<usize> {
    if len == 0 || !(line_height > px(metrics::ZERO)) {
        return 0..0;
    }
    let lh = f32::from(line_height);
    let rel_top = f32::from(mask.top() - origin_y);
    let rel_bottom = f32::from(mask.bottom() - origin_y);
    let first = ((rel_top / lh).floor() as isize).saturating_sub(1).max(0) as usize;
    let last = ((rel_bottom / lh).ceil() as isize).saturating_add(1).max(0) as usize;
    let first = first.min(len);
    let last = last.min(len).max(first);
    first..last
}

fn line_index_for_offset(starts: &[usize], offset: usize) -> Option<(usize, usize)> {
    if starts.is_empty() {
        return None;
    }
    let mut index = 0;
    for (i, start) in starts.iter().enumerate() {
        if *start <= offset {
            index = i;
        } else {
            break;
        }
    }
    Some((index, starts[index]))
}

fn composer_input_max_height() -> f32 {
    // 面板预算扣掉 border / pad / gap / footer 动作槽后，才是输入区可增长高度。
    (metrics::COMPOSER_PANEL_MAX_HEIGHT
        - metrics::COMPOSER_BORDER
        - metrics::COMPOSER_PAD * 2.0
        - metrics::COMPOSER_GAP
        - metrics::COMPOSER_SEND_SIZE)
        .max(metrics::COMPOSER_INPUT_MIN_HEIGHT)
}

fn runs_for_span(
    span_start: usize,
    span_end: usize,
    base: &TextRun,
    marked: Option<&Range<usize>>,
) -> Vec<TextRun> {
    let len = span_end.saturating_sub(span_start);
    if len == 0 {
        return Vec::new();
    }
    let Some(marked) = marked else {
        return vec![TextRun {
            len,
            ..base.clone()
        }];
    };
    if marked.end <= span_start || marked.start >= span_end {
        return vec![TextRun {
            len,
            ..base.clone()
        }];
    }
    let mark_start = marked.start.max(span_start) - span_start;
    let mark_end = marked.end.min(span_end) - span_start;
    let mut runs = Vec::new();
    if mark_start > 0 {
        runs.push(TextRun {
            len: mark_start,
            ..base.clone()
        });
    }
    if mark_end > mark_start {
        runs.push(TextRun {
            len: mark_end - mark_start,
            underline: Some(UnderlineStyle {
                color: Some(base.color),
                thickness: px(metrics::UNDERLINE_THICKNESS),
                wavy: false,
            }),
            ..base.clone()
        });
    }
    if mark_end < len {
        runs.push(TextRun {
            len: len - mark_end,
            ..base.clone()
        });
    }
    runs.into_iter().filter(|run| run.len > 0).collect()
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.align_self = Some(gpui::AlignSelf::FlexStart);
        style.size.width = relative(1.).into();
        // 只读字段和文件编辑器保留长行，通过横滚查看和选择。
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let base = text_style.to_run(0);
        let entity = self.input.clone();
        let (display_text, wrap, min_height) = {
            let input = entity.read(cx);
            if (input.read_only || input.code_editor) && !input.secure {
                let font = text_style.font();
                let width = input.cached_unwrapped_content_width(
                    &font,
                    text_style.color,
                    font_size,
                    window,
                );
                style.min_size.width = (width + px(metrics::COMPOSER_TEXT_INSET)).into();
                style.flex_shrink = 0.;
            }
            (input.display_text(), input.wraps(), input.min_height)
        };
        style.flex_shrink = 0.;
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let wrap_width = width.filter(|_| wrap);
            // 测高不带 marked：组合下划线不改变行数口径，与 prepaint 分槽缓存。
            let (lines, _) = entity.read(cx).cached_visual_lines(
                ShapeKey::new(
                    display_text.clone(),
                    &base,
                    None,
                    font_size,
                    line_height,
                    wrap_width,
                    wrap,
                ),
                &base,
                window,
            );
            let content_width = lines
                .iter()
                .fold(px(0.), |width, line| width.max(line.width));
            size(
                width.unwrap_or(content_width + px(metrics::CURSOR_WIDTH)),
                (line_height * lines.len() as f32 + px(metrics::COMPOSER_TEXT_INSET))
                    .max(px(min_height)),
            )
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let content_bounds = gpui::Bounds {
            // 只去掉输入框自身滚动，保留 Settings 等祖先的位移；否则
            // 页面滚动后的鼠标坐标会被错误映射到内容首行。
            origin: bounds.origin - self.input.read(cx).scroll.offset(),
            size: bounds.size,
        };
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        // SET-010 secure：布局/光标/选择一律在显示文本（掩码）空间进行，
        // 偏移经 grapheme 映射换算；content 明文不进任何布局产物。
        let (display_text, selected_range, cursor, text_color, marked, wraps) = {
            let input = self.input.read(cx);
            let text_color = if input.content.is_empty() {
                light().text.placeholder.into()
            } else {
                style.color
            };
            let marked = input.marked_range.as_ref().map(|range| {
                input.to_display_offset(range.start)..input.to_display_offset(range.end)
            });
            (
                input.display_text(),
                input.to_display_offset(input.selected_range.start)
                    ..input.to_display_offset(input.selected_range.end),
                input.to_display_offset(input.cursor_offset()),
                text_color,
                marked,
                input.wraps(),
            )
        };
        let base = TextRun {
            len: 0,
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let (lines, line_starts) = self.input.read(cx).cached_visual_lines(
            ShapeKey::new(
                display_text.clone(),
                &base,
                marked,
                font_size,
                line_height,
                wraps.then_some(bounds.size.width),
                wraps,
            ),
            &base,
            window,
        );

        let mut selection = Vec::new();
        let cursor_quad = if selected_range.is_empty() {
            line_index_for_offset(&line_starts, cursor).and_then(|(index, start)| {
                let line = lines.get(index)?;
                let top = bounds.top() + line_height * index as f32;
                Some(fill(
                    gpui::Bounds::new(
                        point(bounds.left() + line.x_for_index(cursor - start), top),
                        size(px(metrics::CURSOR_WIDTH), line_height),
                    ),
                    gpui::blue(),
                ))
            })
        } else {
            for (index, start) in line_starts.iter().copied().enumerate() {
                let end = line_starts
                    .get(index + 1)
                    .copied()
                    .unwrap_or(display_text.len());
                let overlap_start = selected_range.start.max(start);
                let overlap_end = selected_range.end.min(end);
                if overlap_start >= overlap_end {
                    continue;
                }
                let Some(line) = lines.get(index) else {
                    continue;
                };
                let top = bounds.top() + line_height * index as f32;
                selection.push(fill(
                    gpui::Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(overlap_start - start), top),
                        point(
                            bounds.left() + line.x_for_index(overlap_end - start),
                            top + line_height,
                        ),
                    ),
                    light().accent.selection,
                ));
            }
            None
        };
        PrepaintState {
            lines,
            line_starts,
            cursor: cursor_quad,
            selection,
            content_bounds,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        // content_mask 已与祖先裁剪相交，和 bounds 同为窗口坐标。
        // Composer 与代码编辑器都在 TextInput 自身 overflow 上滚动（文件外层
        // 只 track_scroll、不滚动）；prepaint 已把该 offset 加进 bounds.origin。
        // 祖先若再滚动，mask 与 element offset 仍覆盖。只按纵向相交跳过绘制，
        // 横向长行继续画，由 mask 裁字形。last_layout 仍写入全文。
        let mask = window.content_mask().bounds;
        for quad in prepaint.selection.drain(..) {
            if vertically_intersects(quad.bounds.top(), quad.bounds.bottom(), &mask) {
                window.paint_quad(quad);
            }
        }
        let line_height = window.line_height();
        let mut painted = 0u64;
        let visible = visible_line_span(bounds.origin.y, line_height, prepaint.lines.len(), &mask);
        for index in visible {
            let top = bounds.origin.y + line_height * index as f32;
            if !vertically_intersects(top, top + line_height, &mask) {
                continue;
            }
            prepaint.lines[index]
                .paint(point(bounds.origin.x, top), line_height, window, cx)
                .unwrap();
            painted += 1;
        }

        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                if vertically_intersects(cursor.bounds.top(), cursor.bounds.bottom(), &mask) {
                    window.paint_quad(cursor);
                }
            }
        }

        let scroll_pending = self.input.update(cx, |input, _cx| {
            if input.last_line_starts.as_ref() != prepaint.line_starts.as_ref()
                || input.last_line_height != line_height
            {
                input.pending_caret_scroll = true;
            }
            input.last_layout = Some(Rc::clone(&prepaint.lines));
            input.last_line_starts = Rc::clone(&prepaint.line_starts);
            input.last_bounds = Some(prepaint.content_bounds);
            input.last_line_height = line_height;
            input.record_painted(painted);
            input.pending_caret_scroll
        });
        if scroll_pending {
            let input = self.input.clone();
            // ScrollHandle 的 max_offset 在父容器 paint 收尾才更新。
            // 等本帧结束再滚动，避免新字号 / 窄窗的目标被旧范围钳掉。
            cx.defer(move |cx| {
                input.update(cx, |input, cx| {
                    if input.pending_caret_scroll {
                        let before = input.scroll.offset();
                        input.scroll_caret_into_view();
                        if input.scroll.offset() != before {
                            cx.notify();
                        }
                    }
                });
            });
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 固定单行输入也必须容纳当前字号的行高与 py_1 内边距。
        let text_size = if self.soft_wrap && !self.code_editor {
            font::BODY
        } else {
            font::BASE
        };
        let line_min_height = (text_size.0 * 1.5 + 0.5) * f32::from(window.rem_size());
        div()
            .flex()
            .key_context(if self.code_editor {
                "TextInput CodeEditor"
            } else {
                "TextInput"
            })
            .when(self.code_editor, |el| {
                el.h_full().min_h_0().font_family("Menlo")
            })
            .when(!self.code_editor, |el| {
                el.max_h(px(self.max_height.max(line_min_height)))
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::new_line))
            .on_action(cx.listener(Self::editor_indent))
            .on_action(
                cx.listener(|input, _: &EditorUp, _, cx| input.editor_move(false, false, cx)),
            )
            .on_action(
                cx.listener(|input, _: &EditorDown, _, cx| input.editor_move(true, false, cx)),
            )
            .on_action(
                cx.listener(|input, _: &EditorSelectUp, _, cx| input.editor_move(false, true, cx)),
            )
            .on_action(
                cx.listener(|input, _: &EditorSelectDown, _, cx| input.editor_move(true, true, cx)),
            )
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_to_line_start))
            .on_action(cx.listener(Self::select_to_line_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(|input, _: &SendMessage, _, cx| {
                if input.read_only {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .id(self.element_id.clone())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .py_1()
            .px_2()
            .rounded_sm()
            .bg(light().surface.raised)
            .text_size(text_size)
            .when(self.soft_wrap && !self.code_editor, |element| {
                element.line_height(font::from_pixels(metrics::MSG_LINE_HEIGHT))
            })
            .overflow_y_scroll()
            .when(self.read_only || self.code_editor, |element| {
                element.overflow_x_scroll()
            })
            .track_scroll(&self.scroll)
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        point, px, size, AppContext, EntityInputHandler, Focusable, Modifiers, TestAppContext,
        VisualTestContext,
    };

    use super::{line_byte_ranges, TextInput};

    const PROBE_WINDOW: gpui::Size<gpui::Pixels> = size(px(640.), px(360.));

    /// 真窗口挂载单个 TextInput（与 u1_probe 同路径）：overflow scroll 与
    /// 点击映射的断言依赖真实布局 / paint。
    fn mount_input(cx: &mut TestAppContext) -> (gpui::Entity<TextInput>, &mut VisualTestContext) {
        cx.update(|cx| crate::ui::install_keybindings(cx));
        let (input, cx) = cx.add_window_view(|_window, cx| TextInput::new(cx));
        cx.simulate_resize(PROBE_WINDOW);
        cx.refresh().expect("refresh after mount");
        cx.run_until_parked();
        (input, cx)
    }

    fn focus_input(input: &gpui::Entity<TextInput>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let handle = input.read(cx).focus_handle(cx);
            window.focus(&handle);
            window.activate_window();
        });
        cx.refresh().expect("refresh after focus");
        cx.run_until_parked();
    }

    fn eighty_lines() -> String {
        (0..80)
            .map(|i| format!("line-{i:02}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn paste_three_lines_counts_three_visual_lines() {
        assert_eq!(line_byte_ranges("a\nb\nc").len(), 3);
        assert_eq!(line_byte_ranges("").len(), 1);
        assert_eq!(line_byte_ranges("single").len(), 1);
        assert_eq!(line_byte_ranges("trail\n").len(), 2);
    }

    #[gpui::test]
    fn accessibility_set_text_replaces_content_and_clears_marked_range(cx: &mut TestAppContext) {
        let input = cx.new(TextInput::new);
        input.update(cx, |input, cx| {
            input.marked_range = Some(0..0);
            input.set_text("AX 输入", cx);
            assert_eq!(input.text(), "AX 输入");
            assert_eq!(
                input.selected_range,
                input.content.len()..input.content.len()
            );
            assert!(input.marked_range.is_none());
        });
    }

    #[gpui::test]
    fn secure_input_exposes_only_grapheme_mask(cx: &mut TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx).secure());
        input.update(cx, |input, cx| {
            input.set_text("sk-live\nplaintext\r", cx);
            assert_eq!(input.text(), "sk-liveplaintext");
            let masked = input.secure_mask().expect("secure input exposes the mask");
            assert!(!masked.contains("sk-liveplaintext"));
            assert_eq!(masked.chars().count(), "sk-liveplaintext".chars().count());
        });
        // 非 secure 输入不发布掩码（走普通明文渲染路径）。
        let plain = cx.new(|cx| TextInput::with_placeholder("visible", cx));
        plain.update(cx, |plain, cx| {
            plain.set_text("visible", cx);
            assert_eq!(plain.secure_mask(), None);
        });
    }

    #[gpui::test]
    fn set_placeholder_updates_empty_hint(cx: &mut TestAppContext) {
        let input = cx.new(TextInput::new);
        input.update(cx, |input, cx| {
            assert!(input.placeholder().contains("Enter to send"));
            input.set_placeholder(
                "Run in progress — sending is disabled. Cancel remains available.",
                cx,
            );
            assert_eq!(
                input.placeholder(),
                "Run in progress — sending is disabled. Cancel remains available."
            );
        });
    }

    #[test]
    fn composer_viewport_budget_keeps_panel_within_max() {
        // R5 Wave B 起输入区不再自我 clamp：TextElement 按完整内容高布局，
        // 视口由父容器 max_h = composer_input_max_height() 兑现；此处锁定
        // 预算算术，面板总高合同（≤220）由该 max_h 保证。
        let viewport_max = super::composer_input_max_height();
        use crate::ui::theme::metrics;
        assert!(viewport_max >= metrics::COMPOSER_INPUT_MIN_HEIGHT);
        assert!(viewport_max < metrics::COMPOSER_MAX_HEIGHT);
        let panel = metrics::COMPOSER_BORDER
            + metrics::COMPOSER_PAD * 2.0
            + viewport_max
            + metrics::COMPOSER_GAP
            + metrics::COMPOSER_SEND_SIZE;
        assert!(panel <= metrics::COMPOSER_PANEL_MAX_HEIGHT + 0.5);
    }

    #[gpui::test]
    fn wrapped_draft_keeps_text_hit_testing_and_ime_in_sync(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        focus_input(&input, cx);
        for rem in [16., 20., 24.] {
            cx.update(|window, _| window.set_rem_size(px(rem)));
            for width in [640., 320.] {
                cx.simulate_resize(size(px(width), px(360.)));
                for text in [
                    "中文长草稿需要自然换行，所有内容都可以完整编辑。".repeat(35),
                    format!("/{}", "long_path_without_spaces/".repeat(45)),
                    format!("{}\n\n显式末行\n", "中文👩‍💻é混合文字 ".repeat(45)),
                ] {
                    input.update(cx, |input, cx| input.reset_text(text.clone(), cx));
                    cx.refresh().unwrap();
                    cx.run_until_parked();
                    input.read_with(cx, |input, _| {
                        let lines = input.last_layout.as_ref().unwrap();
                        assert!(lines.len() > super::line_byte_ranges(&text).len());
                        assert_eq!(
                            lines
                                .iter()
                                .map(|line| line.text.as_ref())
                                .collect::<String>(),
                            text.replace('\n', "")
                        );
                        assert!(
                            lines
                                .iter()
                                .all(|line| line.width <= input.last_bounds.unwrap().size.width),
                            "rem={rem} width={width} bounds={:?} oversized={:?}",
                            input.last_bounds,
                            lines
                                .iter()
                                .filter(|line| line.width > input.last_bounds.unwrap().size.width)
                                .map(|line| (&line.text, line.width))
                                .collect::<Vec<_>>()
                        );
                        assert!(input.scroll.max_offset().height > px(0.));
                        assert!(input.scroll.offset().y < px(0.));
                        assert_eq!(input.scroll.offset().x, px(0.));
                    });
                    // 在换行并滚动后的最后一行点选，平台 IME 坐标须往返同一位置。
                    let (click, expected) = input.read_with(cx, |input, _| {
                        let index = input.last_line_starts.len() - 1;
                        (
                            point(
                                input.last_bounds.unwrap().left(),
                                input.last_bounds.unwrap().top()
                                    + input.scroll.offset().y
                                    + input.last_line_height * (index as f32 + 0.5),
                            ),
                            input.last_line_starts[index],
                        )
                    });
                    cx.simulate_click(click, Modifiers::none());
                    cx.run_until_parked();
                    assert_eq!(
                        input.read_with(cx, |input, _| input.selected_range()),
                        expected..expected
                    );
                    cx.update(|window, cx| {
                        input.update(cx, |input, cx| {
                            let utf16 = input.offset_to_utf16(expected);
                            assert_eq!(
                                input.character_index_for_point(click, window, cx),
                                Some(utf16)
                            );
                            let bounds = input
                                .bounds_for_range(
                                    utf16..utf16,
                                    input.last_bounds.unwrap(),
                                    window,
                                    cx,
                                )
                                .unwrap();
                            assert!(
                                (bounds.top() + input.last_line_height / 2. - click.y).abs()
                                    < px(1.)
                            );
                            input.replace_and_mark_text_in_range(
                                None,
                                "ni",
                                Some(2..2),
                                window,
                                cx,
                            );
                            assert_eq!(input.selected_range(), expected + 2..expected + 2);
                            input.replace_and_mark_text_in_range(
                                None,
                                "nih",
                                Some(3..3),
                                window,
                                cx,
                            );
                            assert_eq!(input.selected_range(), expected + 3..expected + 3);
                            input.replace_text_in_range(None, "你", window, cx);
                        })
                    });
                    cx.dispatch_action(super::Undo);
                    cx.run_until_parked();
                    assert_eq!(
                        input.read_with(cx, |input, _| input.text().to_string()),
                        text
                    );
                }
            }
        }
    }

    #[gpui::test]
    fn terminal_height_clamp_is_independent_of_composer_budget(cx: &mut TestAppContext) {
        // Terminal 独立 28–220，不被 Composer 面板预算（159）截断。
        let terminal = cx.new(|cx| TextInput::new(cx).height_clamp(28.0, 220.0));
        terminal.update(cx, |terminal, _| {
            assert_eq!(terminal.min_height, 28.0);
            assert_eq!(terminal.max_height, 220.0);
            assert!(terminal.max_height > super::composer_input_max_height());
        });
        let composer = cx.new(TextInput::new);
        composer.update(cx, |composer, _| {
            assert_eq!(
                composer.min_height,
                crate::ui::theme::metrics::COMPOSER_INPUT_MIN_HEIGHT
            );
            assert_eq!(composer.max_height, super::composer_input_max_height());
        });
    }
    #[gpui::test]
    fn shift_select_via_action_handlers(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        focus_input(&input, cx);
        input.update(cx, |input, cx| {
            input.reset_text("abcd", cx);
            input.move_to(2, cx);
        });
        cx.dispatch_action(super::SelectLeft);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.selected_range()), 1..2);
        cx.dispatch_action(super::SelectLeft);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.selected_range()), 0..2);
        cx.dispatch_action(super::SelectRight);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.selected_range()), 1..2);
        let selected = input.read_with(cx, |i, _| i.text()[i.selected_range()].to_string());
        assert_eq!(selected, "b");
    }

    #[gpui::test]
    fn readonly_login_text_selects_copies_and_rejects_edits(cx: &mut TestAppContext) {
        use gpui::{div, prelude::*, Context, Entity, ScrollHandle, Window};
        struct LoginPage {
            input: Entity<TextInput>,
            scroll: ScrollHandle,
        }
        impl Render for LoginPage {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("login-page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().h(px(200.)))
                    .child(self.input.clone())
                    .child(div().h(px(400.)))
            }
        }
        cx.update(|cx| crate::ui::install_keybindings(cx));
        let (page, cx) = cx.add_window_view(|_, cx| LoginPage {
            input: cx.new(|cx| TextInput::new(cx).read_only()),
            scroll: ScrollHandle::new(),
        });
        let input = page.read_with(cx, |page, _| page.input.clone());
        cx.simulate_resize(PROBE_WINDOW);
        let text = format!(
            "https://example.com/authorize?state={}\nCode ABCD-1234",
            "a".repeat(160)
        );
        input.update(cx, |input, cx| input.reset_text(text.clone(), cx));
        focus_input(&input, cx);
        page.update(cx, |page, _| {
            page.scroll.set_offset(point(px(0.), px(-160.)))
        });
        cx.refresh().unwrap();
        let code_click = input.read_with(cx, |input, _| {
            let viewport = input.scroll.bounds();
            point(
                viewport.left() + px(12.),
                viewport.top() + input.last_line_height * 1.5 + px(4.),
            )
        });
        cx.simulate_click(code_click, Modifiers::none());
        cx.run_until_parked();
        assert!(
            input.read_with(cx, |input, _| input.selected_range().start) > text.find('\n').unwrap(),
            "clicking the code after page scroll must select the code line"
        );
        cx.dispatch_action(super::SelectAll);
        cx.dispatch_action(super::Copy);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(text.clone())
            )
        });
        assert!(
            input.read_with(cx, |input, _| input.scroll.max_offset().width > px(0.)),
            "long URL must scroll horizontally"
        );
        cx.dispatch_action(super::Cut);
        cx.dispatch_action(super::Paste);
        cx.dispatch_action(super::Backspace);
        cx.dispatch_action(super::Delete);
        cx.dispatch_action(super::NewLine);
        cx.dispatch_action(super::Undo);
        cx.dispatch_action(super::Redo);
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "changed", window, cx);
                input.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                assert_eq!(input.text(), text);
                assert!(!input.is_composing());
                assert_eq!(input.undo_len(), 0);
            })
        });
        // 横滚后点击仍映回真实原文位置，不能把 offset 漏计进选择。
        let click = input.update(cx, |input, _| {
            let bounds = input.last_bounds.unwrap();
            let x = input.last_layout.as_ref().unwrap()[0].x_for_index(100);
            input.scroll.set_offset(point(px(20.) - x, px(0.)));
            input.pending_caret_scroll = false;
            point(
                bounds.left() + px(20.),
                bounds.top() + input.last_line_height / 2.,
            )
        });
        cx.refresh().unwrap();
        cx.simulate_click(click, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            input.read_with(cx, |input, _| input.selected_range()),
            100..100
        );
    }

    #[gpui::test]
    fn ime_commit_stacks_single_undo_via_input_handler(cx: &mut TestAppContext) {
        // 平台 IME 真实路径：replace_and_mark_text_in_range（拼音中间态）→
        // replace_text_in_range（commit）。中间态不入 undo 栈，commit 恰好
        // 单次入栈，undo 一步回到 commit 前。
        let (input, cx) = mount_input(cx);
        focus_input(&input, cx);
        input.update(cx, |input, cx| input.reset_text("", cx));
        let before = input.read_with(cx, |i, _| i.undo_len());
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            });
        });
        let (composing, mid) = input.read_with(cx, |i, _| (i.is_composing(), i.undo_len()));
        assert!(composing, "marked 区间存在即组合中");
        assert_eq!(mid, before, "拼音中间态不得入 undo 栈");
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "你", window, cx);
            });
        });
        cx.run_until_parked();
        let (text, stacked, composing) = input.read_with(cx, |i, _| {
            (i.text().to_string(), i.undo_len(), i.is_composing())
        });
        assert_eq!(text, "你");
        assert!(!composing);
        assert_eq!(stacked, before + 1, "commit 必须恰好单次入栈");
        cx.dispatch_action(super::Undo);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.text().to_string()), "");
        cx.dispatch_action(super::Redo);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.text().to_string()), "你");
    }

    /// 换行后的组合输入。NewLine / Undo / Redo 是动作派发（对应
    /// shift-enter 与 undo 绑定），不是模拟按键。preedit / update / commit
    /// 走 EntityInputHandler。Enter 直接调用 AppView::on_send_message，
    /// 即 Enter 动作落到的 handler。投影标成 Connected 只为打开 can_send；
    /// 没有 Host，不把发送命令当成成功。
    #[gpui::test]
    fn newline_ime_does_not_send_while_can_send(cx: &mut TestAppContext) {
        use crate::projection::{ConnectionState, ModelEntry};
        use crate::ui::AppView;

        cx.update(|cx| crate::ui::install_keybindings(cx));
        let platform = std::sync::Arc::new(crate::platform::Platform::new());
        let socket =
            std::env::temp_dir().join(format!("pawork-ime-gate-{}.sock", std::process::id()));
        let (view, cx) = cx.add_window_view(|_, cx| AppView::new(platform, socket, None, cx));
        cx.simulate_resize(PROBE_WINDOW);

        let mut settled = false;
        for _ in 0..40 {
            cx.run_until_parked();
            let connecting = view.read_with(cx, |view, _| {
                matches!(view.projection.connection, ConnectionState::Connecting)
            });
            if !connecting {
                settled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            settled,
            "missing socket should leave Connecting before the IME gate"
        );

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.projection.set_connection(ConnectionState::Connected {
                    instance_id: "ac02".into(),
                });
                view.projection.active_session_id = Some("session-ac02".into());
                view.projection.set_models(vec![ModelEntry {
                    provider_id: "glm-coding".into(),
                    id: "glm-5.2".into(),
                    display_name: "GLM 5.2".into(),
                    ..ModelEntry::default()
                }]);
                view.text_input
                    .update(cx, |input, cx| input.reset_text("已有", cx));
                window.focus(&view.composer_focus_handle(cx));
                window.activate_window();
                cx.notify();
            });
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(
                view.can_send(cx),
                "ordinary non-empty draft must be sendable before composition"
            );
            assert!(!view.composer_sending);
        });

        cx.dispatch_action(super::NewLine);
        cx.run_until_parked();
        let undo_before = view.read_with(cx, |view, cx| {
            let input = view.text_input.read(cx);
            assert_eq!(input.text(), "已有\n");
            assert!(!input.is_composing());
            input.undo_len()
        });

        let reject_enter = |cx: &mut VisualTestContext, marked: &str| {
            view.read_with(cx, |view, cx| {
                let input = view.text_input.read(cx);
                assert_eq!(input.text(), marked);
                assert!(input.is_composing());
                assert_eq!(input.undo_len(), undo_before);
                assert!(
                    view.can_send(cx),
                    "composition must not close can_send; Enter is a separate gate"
                );
            });
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.on_send_message(&super::SendMessage, window, cx);
                });
            });
            view.read_with(cx, |view, cx| {
                assert_eq!(view.text_input.read(cx).text(), marked);
                assert!(view.text_input.read(cx).is_composing());
                assert_eq!(view.text_input.read(cx).undo_len(), undo_before);
                assert!(!view.composer_sending);
                assert!(view.pending_home_send.is_none());
                assert!(view.composer_send_target.is_none());
                assert!(view.projection.active_run_id.is_none());
            });
        };

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.text_input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                });
            });
        });
        reject_enter(cx, "已有\nni");

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.text_input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "nih", None, window, cx);
                });
            });
        });
        reject_enter(cx, "已有\nnih");

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.text_input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, "你", window, cx);
                });
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            let input = view.text_input.read(cx);
            assert_eq!(input.text(), "已有\n你");
            assert!(!input.is_composing());
            assert_eq!(input.undo_len(), undo_before + 1, "commit 必须恰好单次入栈");
            assert!(view.can_send(cx));
            assert!(!view.composer_sending, "commit must not send by itself");
        });
        cx.dispatch_action(super::Undo);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.text_input.read(cx).text(), "已有\n");
        });
        cx.dispatch_action(super::Redo);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.text_input.read(cx).text(), "已有\n你");
            assert!(!view.composer_sending);
        });
    }

    #[gpui::test]
    fn overflow_scroll_engages_and_caret_scrolls_into_view(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        input.update(cx, |input, cx| {
            input.reset_text(eighty_lines(), cx);
            input.move_to(0, cx);
        });
        cx.refresh().expect("refresh after paste");
        cx.run_until_parked();
        let (max_offset, viewport, offset_at_top) = input.read_with(cx, |i, _| {
            (
                i.scroll.max_offset(),
                i.scroll.bounds().size.height,
                i.scroll.offset(),
            )
        });
        assert!(
            max_offset.height > px(0.),
            "80 行内容必须产生真实可滚动区间"
        );
        assert!(
            viewport <= px(super::composer_input_max_height() + 0.5),
            "composer 视口不得突破面板预算：{viewport:?}"
        );
        assert!(
            viewport >= px(crate::ui::theme::metrics::COMPOSER_INPUT_MIN_HEIGHT),
            "composer 视口不得小于单行保底：{viewport:?}"
        );
        assert_eq!(
            offset_at_top,
            point(px(0.), px(0.)),
            "caret 在首行时不需要滚动"
        );
        let end = input.read_with(cx, |i, _| i.text().len());
        input.update(cx, |input, cx| input.move_to(end, cx));
        cx.refresh().expect("refresh after caret to end");
        cx.run_until_parked();
        let (offset, max_offset) =
            input.read_with(cx, |i, _| (i.scroll.offset(), i.scroll.max_offset()));
        assert!(
            offset.y < px(0.),
            "caret 移到末行后必须向上滚动（GPUI offset 语义：向下滚动为负）：{offset:?}"
        );
        assert!(
            f32::from(offset.y).abs() <= f32::from(max_offset.height) + 0.5,
            "滚动量不得超出 max_offset：offset={offset:?} max={max_offset:?}"
        );
    }

    #[gpui::test]
    fn click_maps_to_visible_line_with_scroll_offset(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        input.update(cx, |input, cx| {
            input.reset_text(eighty_lines(), cx);
        });
        cx.refresh().expect("refresh after paste");
        cx.run_until_parked();
        // reset_text 把 caret 放到末尾 → 内容首帧后已滚到底（offset<0）。
        let (offset, viewport_top, elem_top, left, line_height, starts) =
            input.read_with(cx, |i, _| {
                let b = i.last_bounds.expect("painted bounds");
                (
                    i.scroll.offset(),
                    i.scroll.bounds().top(),
                    b.top(),
                    b.left(),
                    i.last_line_height,
                    i.last_line_starts.clone(),
                )
            });
        assert!(offset.y < px(0.), "前置：必须已处于滚动态");
        assert_eq!(starts.len(), 80);
        // 精确期望行：last_bounds 已归一化为布局原点（与帧时序无关），
        // 内容 y = 点击 y − 元素顶 − offset.y；双重计入 offset 会撞
        // ≈2×expected，漏计会撞首行，均无法通过相等断言。
        let click = point(left + px(8.), viewport_top + line_height / 2.0);
        let expected_line = ((f32::from(click.y - elem_top) - f32::from(offset.y)).max(0.0)
            / f32::from(line_height)) as usize;
        assert!(
            (1..=78).contains(&expected_line),
            "前置：期望行必须是被滚入视口的中间行（实测 expected={expected_line}）"
        );
        cx.simulate_click(click, Modifiers::none());
        cx.run_until_parked();
        let caret = input.read_with(cx, |i, _| i.selected_range().start);
        let (line, _) = super::line_index_for_offset(&starts, caret).expect("caret maps to a line");
        assert_eq!(
            line, expected_line,
            "滚动态点击必须精确映回物理可见行（caret={caret}）"
        );
        // IME/AX 的 character_index_for_point 必须与鼠标映射同一坐标语义。
        let ime_index = cx
            .update(|window, cx| {
                input.update(cx, |input, cx| {
                    input.character_index_for_point(click, window, cx)
                })
            })
            .expect("point inside bounds");
        // 内容全 ASCII，UTF-16 偏移 = 字节偏移。
        let (ime_line, _) =
            super::line_index_for_offset(&starts, ime_index).expect("ime index maps to a line");
        assert_eq!(ime_line, expected_line, "IME 映射必须与鼠标映射一致");
        // 再点视口末行：caret 必须严格更靠后且不越出末行。
        let viewport_bottom = input.read_with(cx, |i, _| i.scroll.bounds().bottom());
        let click = point(left + px(8.), viewport_bottom - line_height / 2.0);
        cx.simulate_click(click, Modifiers::none());
        cx.run_until_parked();
        let caret_bottom = input.read_with(cx, |i, _| i.selected_range().start);
        let (line_bottom, _) =
            super::line_index_for_offset(&starts, caret_bottom).expect("caret maps to a line");
        assert!(line_bottom > line, "视口末行点击必须比首行更靠后");
        assert!(line_bottom <= 79, "不得越出末行");
    }

    #[gpui::test]
    fn reset_text_restores_draft_without_undo_history(cx: &mut TestAppContext) {
        let input = cx.new(TextInput::new);
        input.update(cx, |input, cx| {
            input.reset_text("draft-A", cx);
            input.set_text("mutated", cx);
            assert_eq!(input.undo_len(), 1);
            input.reset_text("draft-B", cx);
            assert_eq!(input.text(), "draft-B");
            assert_eq!(input.undo_len(), 0);
            input.reset_text("", cx);
            assert_eq!(input.text(), "");
        });
    }

    #[gpui::test]
    fn file_editor_keys_insert_and_navigate_without_sending(cx: &mut TestAppContext) {
        cx.update(|cx| crate::ui::install_keybindings(cx));
        let (input, cx) =
            cx.add_window_view(|_, cx| TextInput::with_placeholder("", cx).code_editor());
        cx.simulate_resize(PROBE_WINDOW);
        input.update(cx, |input, cx| input.reset_text("ab\n中d", cx));
        focus_input(&input, cx);
        cx.simulate_keystrokes("right down");
        assert_eq!(input.read_with(cx, |i, _| i.selected_range()), 6..6);
        cx.simulate_keystrokes("enter tab");
        assert_eq!(
            input.read_with(cx, |i, _| i.text().to_string()),
            "ab\n中\n    d"
        );
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(
            input.read_with(cx, |i, _| i.text().to_string()),
            "ab\n中\nd"
        );
        input.update(cx, |input, cx| {
            input.reset_text("long line ".repeat(100), cx)
        });
        cx.simulate_keystrokes("end");
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert!(input.read_with(cx, |i, _| i.scroll.offset().x) < px(0.));
    }

    #[gpui::test]
    fn undo_stack_drops_oldest_and_keeps_recent_edits(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        let limit = super::UNDO_STACK_LIMIT;
        let extra = 5usize;
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                for i in 0..limit + extra {
                    input.set_text(format!("rev-{i}"), cx);
                }
                assert_eq!(input.undo_len(), limit);
                assert_eq!(input.text(), format!("rev-{}", limit + extra - 1));
                for step in 1..=3 {
                    input.undo(&super::Undo, window, cx);
                    assert_eq!(input.text(), format!("rev-{}", limit + extra - 1 - step));
                    assert_eq!(input.undo_len(), limit - step);
                }
                input.redo(&super::Redo, window, cx);
                assert_eq!(input.text(), format!("rev-{}", limit + extra - 3));
                assert_eq!(input.undo_len(), limit - 2);
                while input.undo_len() > 0 {
                    input.undo(&super::Undo, window, cx);
                }
                // 被丢掉的是更早的 rev-0..rev-{extra-2} 与最初空文本，不是最近一条。
                assert_eq!(input.text(), format!("rev-{}", extra - 1));
                assert_eq!(input.undo_len(), 0);
                input.undo(&super::Undo, window, cx);
                assert_eq!(input.text(), format!("rev-{}", extra - 1));
                input.redo(&super::Redo, window, cx);
                assert_eq!(input.text(), format!("rev-{extra}"));
            });
        });
    }

    #[gpui::test]
    fn cursor_move_reuses_layout_until_text_or_font_size_changes(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        focus_input(&input, cx);
        // 空内容走占位符。只移动光标不得再 shaping。
        cx.refresh().unwrap();
        cx.run_until_parked();
        let placeholder_calls = input.read_with(cx, |i, _| i.shape_calls());
        assert!(placeholder_calls > 0);
        input.update(cx, |input, cx| input.move_to(0, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(
            input.read_with(cx, |i, _| i.shape_calls()),
            placeholder_calls
        );

        let text = "中文长草稿需要自然换行，所有内容都可以完整编辑。".repeat(20);
        input.update(cx, |input, cx| input.reset_text(text.clone(), cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        input.update(cx, |input, cx| input.move_to(0, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        let (starts, calls, hit_point) = input.read_with(cx, |input, _| {
            let bounds = input.last_bounds.unwrap();
            (
                input.last_line_starts.clone(),
                input.shape_calls(),
                point(
                    bounds.left() + px(8.),
                    bounds.top() + input.scroll.offset().y + input.last_line_height * 0.5,
                ),
            )
        });
        assert!(starts.len() > 1, "软换行必须产生多条视觉行");
        let hit = cx.update(|window, cx| {
            input.update(cx, |input, _| {
                input.index_for_mouse_position(hit_point, window)
            })
        });
        assert!(hit < starts[1]);

        input.update(cx, |input, cx| input.move_to(3, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let hit_after_move = cx.update(|window, cx| {
            input.update(cx, |input, _| {
                input.index_for_mouse_position(hit_point, window)
            })
        });
        input.read_with(cx, |input, _| {
            assert_eq!(input.last_line_starts.as_ref(), starts.as_ref());
            assert_eq!(input.shape_calls(), calls);
            assert_eq!(input.selected_range(), 3..3);
        });
        assert_eq!(hit_after_move, hit);

        input.update(cx, |input, cx| input.select_to(6, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let hit_after_select = cx.update(|window, cx| {
            input.update(cx, |input, _| {
                input.index_for_mouse_position(hit_point, window)
            })
        });
        input.read_with(cx, |input, _| {
            assert_eq!(input.last_line_starts.as_ref(), starts.as_ref());
            assert_eq!(input.shape_calls(), calls);
            assert_eq!(input.selected_range(), 3..6);
        });
        assert_eq!(hit_after_select, hit);

        // 125%（rem 20 / 16）。字号与行高进入备忘键，必须重排一次，之后再命中。
        // 在同一次 update 里标脏：`cx.refresh()` 只登记 effect，要等下一次 update 才重绘。
        cx.update(|window, _| {
            window.set_rem_size(px(20.));
            window.refresh();
        });
        cx.run_until_parked();
        let resized = input.read_with(cx, |input, _| input.shape_calls());
        assert!(resized > calls, "字号变化必须重排");
        input.update(cx, |input, cx| input.move_to(0, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (resized_starts, resized_calls) = input.read_with(cx, |input, _| {
            (input.last_line_starts.clone(), input.shape_calls())
        });
        assert_eq!(resized_calls, resized);

        let edited = format!("改\n{text}");
        input.update(cx, |input, cx| input.set_text(edited.clone(), cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert!(input.shape_calls() > resized_calls);
            assert_ne!(input.last_line_starts.as_ref(), resized_starts.as_ref());
            assert_eq!(
                input
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect::<String>(),
                edited.replace('\n', "")
            );
        });
    }

    #[gpui::test]
    fn code_editor_reuses_layout_and_paints_only_visible_lines(cx: &mut TestAppContext) {
        let (input, cx) =
            cx.add_window_view(|_, cx| TextInput::with_placeholder("", cx).code_editor());
        cx.simulate_resize(PROBE_WINDOW);
        let line_count = 300;
        let text = (0..line_count)
            .map(|i| format!("L{i:04}"))
            .collect::<Vec<_>>()
            .join("\n");
        input.update(cx, |input, cx| input.reset_text(text, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        let (starts, calls, painted_before, hit_point) = input.read_with(cx, |input, _| {
            let bounds = input.last_bounds.unwrap();
            (
                input.last_line_starts.clone(),
                input.shape_calls(),
                input.lines_painted(),
                point(
                    bounds.left() + px(4.),
                    bounds.top() + input.scroll.offset().y + input.last_line_height * 0.5,
                ),
            )
        });
        assert_eq!(starts.len(), line_count);
        assert!(input.read_with(cx, |i, _| i.scroll.max_offset().height > px(0.)));
        let hit = cx.update(|window, cx| {
            input.update(cx, |input, _| {
                input.index_for_mouse_position(hit_point, window)
            })
        });

        input.update(cx, |input, cx| {
            input.move_to(1, cx);
            input.select_to(3, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let hit_after = cx.update(|window, cx| {
            input.update(cx, |input, _| {
                input.index_for_mouse_position(hit_point, window)
            })
        });
        let (painted_after, calls_after) = input.read_with(cx, |input, _| {
            assert_eq!(input.last_line_starts.as_ref(), starts.as_ref());
            assert_eq!(input.selected_range(), 1..3);
            assert_eq!(input.last_layout.as_ref().unwrap().len(), line_count);
            (input.lines_painted(), input.shape_calls())
        });
        assert_eq!(hit_after, hit);
        assert_eq!(calls_after, calls, "移动光标与选区不得重新 shaping");
        let painted = painted_after - painted_before;
        assert!(painted > 0, "可见行必须绘制");
        assert!(
            painted < line_count as u64,
            "视口外的行不得逐行 paint：painted={painted} lines={line_count}"
        );

        input.update(cx, |input, cx| input.set_text("only\n", cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert!(input.shape_calls() > calls_after);
            assert_eq!(input.last_line_starts.len(), 2);
            assert_ne!(input.last_line_starts.as_ref(), starts.as_ref());
        });
    }

    #[gpui::test]
    fn composer_paints_only_visible_lines_and_keeps_full_layout(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        let text = (0..160)
            .map(|i| format!("cull-{i:03}"))
            .collect::<Vec<_>>()
            .join("\n");
        input.update(cx, |input, cx| input.reset_text(text, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (lines, painted_before) = input.read_with(cx, |input, _| {
            assert!(input.scroll.max_offset().height > px(0.));
            (input.last_line_starts.len(), input.lines_painted())
        });
        assert!(lines >= 160);
        input.update(cx, |input, cx| input.move_to(0, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (painted, kept) = input.read_with(cx, |input, _| {
            (
                input.lines_painted() - painted_before,
                input.last_line_starts.len(),
            )
        });
        assert_eq!(kept, lines, "裁剪绘制不得缩短全文行边界");
        assert!(painted > 0);
        assert!(
            painted < lines as u64,
            "Composer 内部滚动后仍只绘制可见行：painted={painted} lines={lines}"
        );
    }

    #[gpui::test]
    fn unchanged_ime_composition_reuses_layout(cx: &mut TestAppContext) {
        let (input, cx) = mount_input(cx);
        focus_input(&input, cx);
        input.update(cx, |input, cx| input.reset_text("已有", cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (before_calls, before_undo) =
            input.read_with(cx, |i, _| (i.shape_calls(), i.undo_len()));

        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            });
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (mid_calls, mid_starts, mid_text) = input.read_with(cx, |input, _| {
            assert!(input.is_composing());
            assert_eq!(input.undo_len(), before_undo, "组合中间态不得入撤销栈");
            assert!(input.shape_calls() > before_calls);
            (
                input.shape_calls(),
                input.last_line_starts.clone(),
                input
                    .last_layout
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect::<String>(),
            )
        });
        assert_eq!(mid_text, "已有ni");

        cx.refresh().unwrap();
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert_eq!(
                input.shape_calls(),
                mid_calls,
                "组合文本未变时测高与 prepaint 都应命中"
            );
            assert_eq!(input.last_line_starts.as_ref(), mid_starts.as_ref());
            assert!(input.is_composing());
        });

        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, "你", window, cx);
            });
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert_eq!(input.text(), "已有你");
            assert!(!input.is_composing());
            assert_eq!(input.undo_len(), before_undo + 1, "commit 恰好入栈一次");
            assert!(input.shape_calls() > mid_calls);
            let shown = input
                .last_layout
                .as_ref()
                .unwrap()
                .iter()
                .map(|line| line.text.as_ref())
                .collect::<String>();
            assert_eq!(shown, "已有你");
        });
        cx.dispatch_action(super::Undo);
        cx.run_until_parked();
        assert_eq!(input.read_with(cx, |i, _| i.text().to_string()), "已有");
    }
}

pub fn install_code_editor_keybindings(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("enter", NewLine, Some("CodeEditor")),
        KeyBinding::new("tab", EditorIndent, Some("CodeEditor")),
        KeyBinding::new("up", EditorUp, Some("CodeEditor")),
        KeyBinding::new("down", EditorDown, Some("CodeEditor")),
        KeyBinding::new("shift-up", EditorSelectUp, Some("CodeEditor")),
        KeyBinding::new("shift-down", EditorSelectDown, Some("CodeEditor")),
    ]);
}
