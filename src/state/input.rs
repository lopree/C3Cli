use crate::sessions::{
    collect_workspace_files_for_picker, format_uploaded_file_token, pick_local_files_via_os_dialog,
};
use crate::state::{
    App, ComposerMenuAction, ComposerSelection, ModalState, PopupMenuKind, PopupMenuState,
    read_text_from_clipboard,
};
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// A single rendered character cell span inside a wrapped composer visual line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputChar {
    pub char_idx: usize,
    pub ch: char,
    pub col_start: usize,
    pub width: usize,
}

/// One wrapped visual row of the multi-line composer buffer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VisualInputRow {
    pub chars: Vec<VisualInputChar>,
    pub width: usize,
    pub end_char_idx: usize,
    pub soft_wrapped: bool,
}

impl VisualInputRow {
    pub fn char_idx_for_col(&self, target_col: usize) -> usize {
        if target_col >= self.width {
            return self.end_char_idx;
        }
        self.chars
            .iter()
            .find(|vc| target_col < vc.col_start + vc.width)
            .map(|vc| vc.char_idx)
            .unwrap_or(self.end_char_idx)
    }

    pub fn char_idx_for_mouse_col(&self, rel_col: usize, overwrite_mode: bool) -> usize {
        if rel_col >= self.width {
            return self.end_char_idx;
        }
        if let Some((pos, vc)) = self
            .chars
            .iter()
            .enumerate()
            .find(|(_, vc)| rel_col < vc.col_start + vc.width)
        {
            if overwrite_mode || vc.width <= 1 || rel_col == vc.col_start {
                vc.char_idx
            } else {
                self.chars
                    .get(pos + 1)
                    .map(|next| next.char_idx)
                    .unwrap_or(self.end_char_idx)
            }
        } else {
            self.end_char_idx
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

/// Shared deterministic visual layout for the composer editor, used by rendering,
/// 4-way arrow movement, and mouse click positioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputLayout {
    pub rows: Vec<VisualInputRow>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

impl VisualInputLayout {
    pub fn compute(buf: &InputBuffer, wrap_w: usize) -> Self {
        let wrap_w = wrap_w.max(1);
        let total_chars = buf.char_len();
        let clamped_cursor = buf.char_cursor.min(total_chars);

        let mut rows = vec![VisualInputRow::default()];
        let mut row = 0usize;
        let mut col = 0usize;
        let mut cursor_pos: Option<(usize, usize)> = None;

        for (idx, ch) in buf.text.chars().enumerate() {
            if ch == '\n' {
                if idx == clamped_cursor {
                    cursor_pos = Some((row, col));
                }
                rows[row].end_char_idx = idx;
                rows[row].soft_wrapped = false;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
                continue;
            }

            let cw = ch.width().unwrap_or(0);
            if col + cw > wrap_w && col > 0 {
                rows[row].end_char_idx = rows[row].chars.last().map(|c| c.char_idx).unwrap_or(idx);
                rows[row].soft_wrapped = true;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
            }

            if idx == clamped_cursor {
                cursor_pos = Some((row, col));
            }
            rows[row].chars.push(VisualInputChar {
                char_idx: idx,
                ch,
                col_start: col,
                width: cw,
            });
            col += cw;
            rows[row].width = col;
        }

        rows[row].end_char_idx = total_chars;
        rows[row].soft_wrapped = false;

        let (cursor_row, cursor_col) = cursor_pos.unwrap_or((row, col));
        Self {
            rows,
            cursor_row,
            cursor_col,
        }
    }
}

/// UTF-8 safe input buffer with character-index cursor (supports multi-line `\n`).
#[derive(Debug, Default, Clone)]
pub struct InputBuffer {
    pub text: String,
    /// Cursor position measured in Unicode scalar values (`char` count), not bytes.
    pub char_cursor: usize,
    /// Preserved display column during consecutive Up/Down cursor navigation.
    pub preferred_visual_col: Option<usize>,
}

impl InputBuffer {
    pub fn from_text(initial: &str) -> Self {
        let char_cursor = initial.chars().count();
        Self {
            text: initial.to_string(),
            char_cursor,
            preferred_visual_col: None,
        }
    }

    pub fn insert_char(&mut self, c: char) {
        let byte_idx = self.byte_index_at(self.char_cursor);
        self.text.insert(byte_idx, c);
        self.char_cursor += 1;
        self.preferred_visual_col = None;
    }

    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let byte_idx = self.byte_index_at(self.char_cursor);
        self.text.insert_str(byte_idx, text);
        self.char_cursor += text.chars().count();
        self.preferred_visual_col = None;
    }

    pub fn slice_chars(&self, start: usize, end: usize) -> String {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return String::new();
        }
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text[bs..be].to_string()
    }

    pub fn delete_char_range(&mut self, start: usize, end: usize) {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return;
        }
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text.replace_range(bs..be, "");
        self.char_cursor = s;
        self.preferred_visual_col = None;
    }

    pub fn replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        let (s, e) = if s <= e { (s, e) } else { (e, s) };
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text.replace_range(bs..be, replacement);
        self.char_cursor = s + replacement.chars().count();
        self.preferred_visual_col = None;
    }

    pub fn type_char(&mut self, c: char, overwrite: bool) {
        if !overwrite || c == '\n' {
            self.insert_char(c);
            return;
        }
        if let Some(existing) = self.text.chars().nth(self.char_cursor)
            && existing != '\n'
        {
            let start = self.byte_index_at(self.char_cursor);
            let end = self.byte_index_at(self.char_cursor + 1);
            let mut utf8_buf = [0u8; 4];
            let encoded = c.encode_utf8(&mut utf8_buf);
            self.text.replace_range(start..end, encoded);
            self.char_cursor += 1;
            self.preferred_visual_col = None;
        } else {
            self.insert_char(c);
        }
    }

    pub fn backspace(&mut self) {
        if self.char_cursor == 0 {
            self.preferred_visual_col = None;
            return;
        }
        let prev_char = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
        let start = self.byte_index_at(prev_char);
        let end = self.byte_index_at(self.char_cursor);
        self.text.replace_range(start..end, "");
        self.char_cursor = prev_char;
        self.preferred_visual_col = None;
    }

    pub fn delete(&mut self) {
        let len = self.char_len();
        if self.char_cursor >= len {
            self.preferred_visual_col = None;
            return;
        }
        let next_char = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
        let start = self.byte_index_at(self.char_cursor);
        let end = self.byte_index_at(next_char);
        self.text.replace_range(start..end, "");
        self.preferred_visual_col = None;
    }

    pub fn move_left(&mut self) {
        self.char_cursor = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
        self.preferred_visual_col = None;
    }

    pub fn move_right(&mut self) {
        let len = self.char_len();
        if self.char_cursor < len {
            self.char_cursor = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
        }
        self.preferred_visual_col = None;
    }

    pub fn visual_layout(&self, wrap_w: usize) -> VisualInputLayout {
        VisualInputLayout::compute(self, wrap_w)
    }

    pub fn move_up(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        let target_col = *self.preferred_visual_col.get_or_insert(layout.cursor_col);
        if layout.cursor_row > 0 {
            self.char_cursor = layout.rows[layout.cursor_row - 1].char_idx_for_col(target_col);
        }
    }

    pub fn move_down(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        let target_col = *self.preferred_visual_col.get_or_insert(layout.cursor_col);
        if layout.cursor_row + 1 < layout.rows.len() {
            self.char_cursor = layout.rows[layout.cursor_row + 1].char_idx_for_col(target_col);
        }
    }

    pub fn move_line_home(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        if let Some(vrow) = layout.rows.get(layout.cursor_row) {
            self.char_cursor = vrow
                .chars
                .first()
                .map(|c| c.char_idx)
                .unwrap_or(vrow.end_char_idx);
        }
        self.preferred_visual_col = None;
    }

    pub fn move_line_end(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        if let Some(vrow) = layout.rows.get(layout.cursor_row) {
            self.char_cursor = vrow.end_char_idx;
        }
        self.preferred_visual_col = None;
    }

    pub fn home(&mut self) {
        self.char_cursor = 0;
        self.preferred_visual_col = None;
    }

    pub fn end(&mut self) {
        self.char_cursor = self.char_len();
        self.preferred_visual_col = None;
    }

    pub fn take(&mut self) -> String {
        self.char_cursor = 0;
        self.preferred_visual_col = None;
        std::mem::take(&mut self.text)
    }

    /// Display width (terminal columns) of characters before the cursor (single-line helper).
    pub fn cursor_display_width(&self) -> usize {
        self.text
            .chars()
            .take(self.char_cursor)
            .map(|c| c.width().unwrap_or(0))
            .sum()
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_index_at(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }
}

impl App {
    /// Resets the blink phase so the underline cursor stays solid while actively typing.
    pub fn note_user_input(&mut self) {
        self.last_input_at = Instant::now();
    }

    pub fn effective_composer_wrap_width(&self) -> usize {
        self.composer_wrap_width.max(1)
    }

    pub fn toggle_overwrite_mode(&mut self) {
        self.overwrite_mode = !self.overwrite_mode;
        self.note_user_input();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(1800),
            if self.overwrite_mode {
                " ⌨ 光标模式：改写/覆盖 (OVR) ".into()
            } else {
                " ⌨ 光标模式：插入 (INS) ".into()
            },
        ));
    }

    pub(crate) fn composer_char_idx_at(
        &self,
        target_visual_row: usize,
        rel_col: usize,
        for_drag: bool,
    ) -> usize {
        let layout = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        if target_visual_row >= layout.rows.len() {
            self.input.char_len()
        } else {
            let vrow = &layout.rows[target_visual_row];
            if for_drag && rel_col >= vrow.width && vrow.soft_wrapped {
                vrow.chars
                    .last()
                    .map(|c| c.char_idx + 1)
                    .unwrap_or(vrow.end_char_idx)
            } else {
                vrow.char_idx_for_mouse_col(
                    rel_col,
                    if for_drag { false } else { self.overwrite_mode },
                )
            }
        }
    }

    pub fn clear_composer_selection(&mut self) {
        self.composer_selection = None;
    }

    pub fn composer_selected_range(&self) -> Option<(usize, usize)> {
        let sel = self.composer_selection?;
        let len = self.input.char_len();
        let (s, e) = sel.ordered();
        let s = s.min(len);
        let e = e.min(len);
        (s < e).then_some((s, e))
    }

    pub fn composer_selected_text(&self) -> Option<String> {
        let (s, e) = self.composer_selected_range()?;
        let txt = self.input.slice_chars(s, e);
        (!txt.is_empty()).then_some(txt)
    }

    pub fn select_all_composer(&mut self) {
        let len = self.input.char_len();
        if len == 0 {
            self.composer_selection = None;
            return;
        }
        self.chat_selection = None;
        self.input.char_cursor = len;
        self.input.preferred_visual_col = None;
        self.composer_selection = Some(ComposerSelection {
            anchor: 0,
            focus: len,
            dragging: false,
        });
    }

    pub fn delete_composer_selection(&mut self) -> bool {
        let Some((s, e)) = self.composer_selected_range() else {
            self.composer_selection = None;
            return false;
        };
        self.input.delete_char_range(s, e);
        self.composer_selection = None;
        self.on_composer_text_edited();
        true
    }

    pub fn paste_into_composer(&mut self, pasted: &str) {
        let normalized = pasted.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        if let Some((s, e)) = self.composer_selected_range() {
            self.input.replace_char_range(s, e, &normalized);
        } else {
            self.input.insert_str(&normalized);
        }
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
    }

    pub fn paste_from_clipboard(&mut self, use_os_clipboard: bool) -> bool {
        let content = if use_os_clipboard {
            read_text_from_clipboard().or_else(|| self.last_copied_text.clone())
        } else {
            self.last_copied_text.clone()
        };
        let Some(txt) = content.filter(|t| !t.is_empty()) else {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(1800),
                " ℹ 剪贴板为空 ".into(),
            ));
            return false;
        };
        self.paste_into_composer(&txt);
        true
    }

    pub fn copy_composer_selection_or_all(&mut self, copy_to_os: bool) -> bool {
        if let Some(selected) = self.composer_selected_text() {
            self.copy_snippet(&selected, "已复制选中输入", copy_to_os);
            return true;
        }
        if !self.input.text.is_empty() {
            let full = self.input.text.clone();
            self.copy_snippet(&full, "已复制输入框内容", copy_to_os);
            return true;
        }
        false
    }

    pub fn cut_composer_selection(&mut self, copy_to_os: bool) -> bool {
        let Some((s, e)) = self.composer_selected_range() else {
            return false;
        };
        let selected = self.input.slice_chars(s, e);
        if selected.is_empty() {
            return false;
        }
        self.copy_snippet(&selected, "已剪切选中输入", copy_to_os);
        self.input.delete_char_range(s, e);
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
        true
    }

    pub fn start_composer_selection_at(&mut self, target_visual_row: usize, rel_col: usize) {
        self.chat_selection = None;
        let idx = self.composer_char_idx_at(target_visual_row, rel_col, false);
        self.input.char_cursor = idx;
        self.input.preferred_visual_col = None;
        self.composer_selection = Some(ComposerSelection {
            anchor: idx,
            focus: idx,
            dragging: true,
        });
        self.note_user_input();
    }

    pub fn update_composer_selection_at(&mut self, ed_rect: Rect, x: u16, y: u16) {
        if !self.composer_selection.is_some_and(|s| s.dragging) {
            return;
        }
        let visible_h = ed_rect.height.max(1) as usize;
        let layout = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        let max_scroll = layout.rows.len().saturating_sub(visible_h);
        if y < ed_rect.y {
            self.composer_scroll_y = self.composer_scroll_y.saturating_sub(1);
        } else if y >= ed_rect.bottom() {
            self.composer_scroll_y = (self.composer_scroll_y + 1).min(max_scroll);
        }
        let clamped_y = y.clamp(ed_rect.y, ed_rect.bottom().saturating_sub(1));
        let target_row = self.composer_scroll_y + (clamped_y - ed_rect.y) as usize;
        let rel_col = x.saturating_sub(ed_rect.x.saturating_add(2)) as usize;
        let idx = self.composer_char_idx_at(target_row, rel_col, true);
        if let Some(sel) = &mut self.composer_selection {
            sel.focus = idx;
        }
        self.input.char_cursor = idx;
        self.input.preferred_visual_col = None;
        self.note_user_input();
    }

    pub fn finish_composer_selection(&mut self) {
        if let Some(mut sel) = self.composer_selection {
            sel.dragging = false;
            self.composer_selection = sel.is_non_empty().then_some(sel);
        }
    }

    pub fn extend_composer_selection_with<F: FnOnce(&mut InputBuffer)>(&mut self, mover: F) {
        let anchor = self
            .composer_selection
            .map(|s| s.anchor)
            .unwrap_or(self.input.char_cursor);
        mover(&mut self.input);
        let focus = self.input.char_cursor;
        self.composer_selection = (anchor != focus).then_some(ComposerSelection {
            anchor,
            focus,
            dragging: false,
        });
        self.note_user_input();
    }

    pub fn open_composer_context_menu(&mut self, anchor_x: u16, anchor_y: u16) {
        self.chat_selection = None;
        let items = if self.input.text.is_empty() {
            vec![ComposerMenuAction::Paste]
        } else {
            vec![
                ComposerMenuAction::Copy,
                ComposerMenuAction::Cut,
                ComposerMenuAction::Paste,
                ComposerMenuAction::SelectAll,
            ]
        };
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::Composer { items },
        ));
    }

    pub fn execute_composer_menu_action(&mut self, action: ComposerMenuAction, persist: bool) {
        match action {
            ComposerMenuAction::Copy => {
                let _ = self.copy_composer_selection_or_all(persist);
            }
            ComposerMenuAction::Cut => {
                if !self.cut_composer_selection(persist) && !self.input.text.is_empty() {
                    let full = self.input.text.clone();
                    self.copy_snippet(&full, "已剪切输入框内容", persist);
                    self.input = InputBuffer::default();
                    self.composer_selection = None;
                    self.on_composer_text_edited();
                    self.note_user_input();
                }
            }
            ComposerMenuAction::Paste => {
                let _ = self.paste_from_clipboard(persist);
            }
            ComposerMenuAction::SelectAll => {
                self.select_all_composer();
                self.note_user_input();
            }
        }
    }

    pub fn should_trigger_at_file_picker(&self) -> bool {
        if !matches!(self.modal, ModalState::None) || self.sidebar_search_active {
            return false;
        }
        if self.input.char_cursor == 0 {
            return true;
        }
        let prev = self.input.text.chars().take(self.input.char_cursor).last();
        match prev {
            None => true,
            Some(ch) if ch.is_whitespace() => true,
            Some(ch) if !ch.is_ascii() => true,
            Some('(' | '[' | '{' | '"' | '\'' | ':' | ',' | ';') => true,
            _ => false,
        }
    }

    pub fn open_file_picker(&mut self) {
        let ws = self
            .active_session()
            .map(|s| s.workspace.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        let all_files = collect_workspace_files_for_picker(&ws, 500);
        let filtered = all_files.clone();
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::FilePicker {
            all_files,
            filter: InputBuffer::default(),
            filtered,
            selected: 0,
            list_scroll: 0,
        };
    }

    pub fn update_file_picker_filter(&mut self) {
        if let ModalState::FilePicker {
            all_files,
            filter,
            filtered,
            selected,
            list_scroll,
            ..
        } = &mut self.modal
        {
            let needle = filter.text.trim().to_ascii_lowercase();
            if needle.is_empty() {
                *filtered = all_files.clone();
            } else {
                *filtered = all_files
                    .iter()
                    .filter(|p| p.to_ascii_lowercase().contains(&needle))
                    .cloned()
                    .collect();
            }
            *selected = 0;
            *list_scroll = 0;
        }
    }

    pub fn step_file_picker(&mut self, delta: isize, visible_rows: usize) {
        if let ModalState::FilePicker {
            filtered,
            selected,
            list_scroll,
            ..
        } = &mut self.modal
        {
            if filtered.is_empty() {
                *selected = 0;
                *list_scroll = 0;
                return;
            }
            let max_idx = filtered.len() - 1;
            let next = (*selected as isize + delta).clamp(0, max_idx as isize) as usize;
            *selected = next;
            let win = visible_rows.max(1);
            if next < *list_scroll {
                *list_scroll = next;
            } else if next >= *list_scroll + win {
                *list_scroll = next + 1 - win;
            }
        }
    }

    pub fn confirm_file_picker_selected(&mut self) -> bool {
        let chosen = if let ModalState::FilePicker {
            filtered, selected, ..
        } = &self.modal
        {
            filtered.get(*selected).cloned()
        } else {
            None
        };
        if let Some(rel_path) = chosen {
            self.modal = ModalState::None;
            for ch in format!("@{rel_path} ").chars() {
                self.input.insert_char(ch);
            }
            self.note_user_input();
            true
        } else {
            false
        }
    }

    pub fn confirm_file_picker_visual_row(&mut self, visual_row: usize) -> bool {
        let idx = if let ModalState::FilePicker { list_scroll, .. } = &self.modal {
            *list_scroll + visual_row
        } else {
            return false;
        };
        if let ModalState::FilePicker {
            filtered, selected, ..
        } = &mut self.modal
        {
            if idx >= filtered.len() {
                return false;
            }
            *selected = idx;
        }
        self.confirm_file_picker_selected()
    }

    pub fn cancel_file_picker(&mut self) {
        if matches!(self.modal, ModalState::FilePicker { .. }) {
            self.modal = ModalState::None;
            self.input.insert_char('@');
            self.note_user_input();
        }
    }

    pub fn is_file_dialog_open(&self) -> bool {
        self.file_dialog_rx.is_some()
    }

    /// Inserts selected local file references into the input buffer without invoking any OS dialog.
    pub fn attach_uploaded_files(&mut self, paths: &[PathBuf]) -> usize {
        let ws = self
            .active_session()
            .map(|s| s.workspace.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        let mut attached = 0usize;
        let mut last_name = String::new();

        for path in paths {
            if path.as_os_str().is_empty() {
                continue;
            }
            let token = format_uploaded_file_token(path, &ws);
            if self.input.char_cursor > 0
                && let Some(prev) = self.input.text.chars().nth(self.input.char_cursor - 1)
                && !prev.is_whitespace()
            {
                self.input.insert_char(' ');
            }
            for ch in token.chars() {
                self.input.insert_char(ch);
            }
            self.input.insert_char(' ');
            attached += 1;
            last_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
        }

        if attached > 0 {
            self.sidebar_search_active = false;
            self.note_user_input();
            let toast_msg = if attached == 1 {
                format!(" ✓ 已添加文件：{last_name} ")
            } else {
                format!(" ✓ 已添加 {attached} 个本地文件 ")
            };
            self.copy_toast = Some((Instant::now() + Duration::from_millis(2600), toast_msg));
        }
        attached
    }

    /// Opens the desktop local file upload chooser on a background thread (or built-in picker in test mode).
    pub fn open_local_file_upload(&mut self, spawn_os_dialog: bool) {
        self.sidebar_search_active = false;
        self.chat_selection = None;
        self.note_user_input();

        if !spawn_os_dialog {
            self.open_file_picker();
            return;
        }
        if self.file_dialog_rx.is_some() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                " ⏳ 文件选择窗口已打开，请在弹窗中选择文件 ".into(),
            ));
            return;
        }

        let start_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(&self.workspace_path));
        let (tx, rx) = mpsc::channel();
        self.file_dialog_rx = Some(rx);
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2600),
            " 📂 正在打开本地文件选择窗口… ".into(),
        ));
        std::thread::spawn(move || {
            let outcome = pick_local_files_via_os_dialog(&start_dir);
            let _ = tx.send(outcome);
        });
    }
}
