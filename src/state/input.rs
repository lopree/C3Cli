use crate::runtime::RuntimePort;
use crate::sessions::{
    collect_workspace_files_for_picker, format_uploaded_file_token, pick_local_files_via_os_dialog,
};
use crate::state::{
    App, ComposerMenuAction, ComposerSelection, ModalState, PopupMenuKind,
    read_text_from_clipboard, step_u,
};
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputChar {
    pub char_idx: usize,
    pub ch: char,
    pub col_start: usize,
    pub width: usize,
}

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
            .map_or(self.end_char_idx, |vc| vc.char_idx)
    }

    pub fn char_idx_for_mouse_col(&self, rel_col: usize, overwrite_mode: bool) -> usize {
        if rel_col >= self.width {
            return self.end_char_idx;
        }
        match self
            .chars
            .iter()
            .enumerate()
            .find(|(_, vc)| rel_col < vc.col_start + vc.width)
        {
            Some((_, vc)) if overwrite_mode || vc.width <= 1 || rel_col == vc.col_start => {
                vc.char_idx
            }
            Some((pos, _)) => self
                .chars
                .get(pos + 1)
                .map_or(self.end_char_idx, |n| n.char_idx),
            None => self.end_char_idx,
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputLayout {
    pub rows: Vec<VisualInputRow>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

impl VisualInputLayout {
    pub fn compute(buf: &InputBuffer, wrap_w: usize) -> Self {
        let (wrap_w, total_chars) = (wrap_w.max(1), buf.char_len());
        let clamped_cursor = buf.char_cursor.min(total_chars);
        let (mut rows, mut row, mut col, mut cur_pos) =
            (vec![VisualInputRow::default()], 0usize, 0usize, None);

        for (idx, ch) in buf.text.chars().enumerate() {
            if ch == '\n' {
                if idx == clamped_cursor {
                    cur_pos = Some((row, col));
                }
                rows[row].end_char_idx = idx;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
                continue;
            }
            let cw = ch.width().unwrap_or(0);
            if col + cw > wrap_w && col > 0 {
                rows[row].end_char_idx = rows[row].chars.last().map_or(idx, |c| c.char_idx);
                rows[row].soft_wrapped = true;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
            }
            if idx == clamped_cursor {
                cur_pos = Some((row, col));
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
        let (cursor_row, cursor_col) = cur_pos.unwrap_or((row, col));
        Self {
            rows,
            cursor_row,
            cursor_col,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct InputBuffer {
    pub text: String,
    pub char_cursor: usize,
    pub preferred_visual_col: Option<usize>,
}

impl InputBuffer {
    pub fn from_text(initial: &str) -> Self {
        Self {
            text: initial.into(),
            char_cursor: initial.chars().count(),
            preferred_visual_col: None,
        }
    }
    pub fn insert_char(&mut self, c: char) {
        let bi = self.byte_index_at(self.char_cursor);
        self.text.insert(bi, c);
        self.char_cursor += 1;
        self.preferred_visual_col = None;
    }
    pub fn insert_str(&mut self, text: &str) {
        if !text.is_empty() {
            let bi = self.byte_index_at(self.char_cursor);
            self.text.insert_str(bi, text);
            self.char_cursor += text.chars().count();
            self.preferred_visual_col = None;
        }
    }
    pub fn slice_chars(&self, start: usize, end: usize) -> String {
        let len = self.char_len();
        let (s, e) = (start.min(len), end.min(len));
        if s >= e {
            String::new()
        } else {
            self.text[self.byte_index_at(s)..self.byte_index_at(e)].into()
        }
    }
    pub fn delete_char_range(&mut self, start: usize, end: usize) {
        let len = self.char_len();
        let (s, e) = (start.min(len), end.min(len));
        if s < e {
            self.replace_char_range(s, e, "");
        }
    }
    pub fn replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let len = self.char_len();
        let (a, b) = (start.min(len), end.min(len));
        let (s, e) = if a <= b { (a, b) } else { (b, a) };
        let (bs, be) = (self.byte_index_at(s), self.byte_index_at(e));
        self.text.replace_range(bs..be, replacement);
        self.char_cursor = s + replacement.chars().count();
        self.preferred_visual_col = None;
    }
    pub fn type_char(&mut self, c: char, overwrite: bool) {
        if overwrite
            && c != '\n'
            && self
                .text
                .chars()
                .nth(self.char_cursor)
                .is_some_and(|e| e != '\n')
        {
            self.replace_char_range(
                self.char_cursor,
                self.char_cursor + 1,
                c.encode_utf8(&mut [0u8; 4]),
            );
        } else {
            self.insert_char(c);
        }
    }
    pub fn backspace(&mut self) {
        self.preferred_visual_col = None;
        if self.char_cursor > 0 {
            let prev = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
            self.replace_char_range(prev, self.char_cursor, "");
        }
    }
    pub fn delete(&mut self) {
        self.preferred_visual_col = None;
        if self.char_cursor < self.char_len() {
            let next = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
            self.replace_char_range(self.char_cursor, next, "");
        }
    }
    pub fn move_left(&mut self) {
        self.char_cursor = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
        self.preferred_visual_col = None;
    }
    pub fn move_right(&mut self) {
        if self.char_cursor < self.char_len() {
            self.char_cursor = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
        }
        self.preferred_visual_col = None;
    }
    pub fn visual_layout(&self, wrap_w: usize) -> VisualInputLayout {
        VisualInputLayout::compute(self, wrap_w)
    }
    pub fn move_up(&mut self, wrap_w: usize) {
        let l = self.visual_layout(wrap_w);
        let col = *self.preferred_visual_col.get_or_insert(l.cursor_col);
        if l.cursor_row > 0 {
            self.char_cursor = l.rows[l.cursor_row - 1].char_idx_for_col(col);
        }
    }
    pub fn move_down(&mut self, wrap_w: usize) {
        let l = self.visual_layout(wrap_w);
        let col = *self.preferred_visual_col.get_or_insert(l.cursor_col);
        if l.cursor_row + 1 < l.rows.len() {
            self.char_cursor = l.rows[l.cursor_row + 1].char_idx_for_col(col);
        }
    }
    pub fn move_line_home(&mut self, wrap_w: usize) {
        let l = self.visual_layout(wrap_w);
        if let Some(r) = l.rows.get(l.cursor_row) {
            self.char_cursor = r.chars.first().map_or(r.end_char_idx, |c| c.char_idx);
        }
        self.preferred_visual_col = None;
    }
    pub fn move_line_end(&mut self, wrap_w: usize) {
        let l = self.visual_layout(wrap_w);
        if let Some(r) = l.rows.get(l.cursor_row) {
            self.char_cursor = r.end_char_idx;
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
            .map_or(self.text.len(), |(i, _)| i)
    }
}

impl App {
    pub fn note_user_input(&mut self) {
        self.last_input_at = Instant::now();
    }
    pub fn effective_composer_wrap_width(&self) -> usize {
        self.composer_wrap_width.max(1)
    }
    pub fn toggle_overwrite_mode(&mut self) {
        self.overwrite_mode = !self.overwrite_mode;
        self.note_user_input();
        self.set_toast(
            1800,
            if self.overwrite_mode {
                " ⌨ 光标模式：改写/覆盖 (OVR) "
            } else {
                " ⌨ 光标模式：插入 (INS) "
            },
        );
    }

    pub(crate) fn composer_char_idx_at(
        &self,
        target_row: usize,
        rel_col: usize,
        for_drag: bool,
    ) -> usize {
        let l = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        let Some(vrow) = l.rows.get(target_row) else {
            return self.input.char_len();
        };
        if for_drag && rel_col >= vrow.width && vrow.soft_wrapped {
            vrow.chars
                .last()
                .map_or(vrow.end_char_idx, |c| c.char_idx + 1)
        } else {
            vrow.char_idx_for_mouse_col(rel_col, !for_drag && self.overwrite_mode)
        }
    }

    pub fn clear_composer_selection(&mut self) {
        self.composer_selection = None;
    }
    pub fn composer_selected_range(&self) -> Option<(usize, usize)> {
        let (s, e) = self.composer_selection?.ordered();
        let len = self.input.char_len();
        let (s, e) = (s.min(len), e.min(len));
        (s < e).then_some((s, e))
    }
    pub fn composer_selected_text(&self) -> Option<String> {
        let (s, e) = self.composer_selected_range()?;
        let t = self.input.slice_chars(s, e);
        (!t.is_empty()).then_some(t)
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
        let norm = pasted.replace("\r\n", "\n").replace('\r', "\n");
        if norm.is_empty() {
            return;
        }
        if let Some((s, e)) = self.composer_selected_range() {
            self.input.replace_char_range(s, e, &norm);
        } else {
            self.input.insert_str(&norm);
        }
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
    }
    pub fn paste_from_clipboard(&mut self) -> bool {
        let content = if self.runtime.is_live() {
            read_text_from_clipboard().or_else(|| self.last_copied_text.clone())
        } else {
            self.last_copied_text.clone()
        };
        let Some(txt) = content.filter(|t| !t.is_empty()) else {
            self.set_toast(1800, " ℹ 剪贴板为空 ");
            return false;
        };
        self.paste_into_composer(&txt);
        true
    }
    pub fn copy_composer_selection_or_all(&mut self) -> bool {
        if let Some(sel) = self.composer_selected_text() {
            self.copy_snippet(&sel, "已复制选中输入");
            return true;
        }
        if !self.input.text.is_empty() {
            let full = self.input.text.clone();
            self.copy_snippet(&full, "已复制输入框内容");
            return true;
        }
        false
    }
    pub fn cut_composer_selection(&mut self) -> bool {
        let Some((s, e)) = self.composer_selected_range() else {
            return false;
        };
        let sel = self.input.slice_chars(s, e);
        if sel.is_empty() {
            return false;
        }
        self.copy_snippet(&sel, "已剪切选中输入");
        self.input.delete_char_range(s, e);
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
        true
    }
    pub fn start_composer_selection_at(&mut self, row: usize, rel_col: usize) {
        self.chat_selection = None;
        let idx = self.composer_char_idx_at(row, rel_col, false);
        self.input.char_cursor = idx;
        self.input.preferred_visual_col = None;
        self.composer_selection = Some(ComposerSelection {
            anchor: idx,
            focus: idx,
            dragging: true,
        });
        self.note_user_input();
    }
    pub fn update_composer_selection_at(&mut self, ed: Rect, x: u16, y: u16) {
        if !self.composer_selection.is_some_and(|s| s.dragging) {
            return;
        }
        let l = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        let max_s = l.rows.len().saturating_sub(ed.height.max(1) as usize);
        if y < ed.y {
            self.composer_scroll_y = self.composer_scroll_y.saturating_sub(1);
        } else if y >= ed.bottom() {
            self.composer_scroll_y = (self.composer_scroll_y + 1).min(max_s);
        }
        let target_row =
            self.composer_scroll_y + (y.clamp(ed.y, ed.bottom().saturating_sub(1)) - ed.y) as usize;
        let idx = self.composer_char_idx_at(target_row, x.saturating_sub(ed.x + 2) as usize, true);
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
            .map_or(self.input.char_cursor, |s| s.anchor);
        mover(&mut self.input);
        let focus = self.input.char_cursor;
        self.composer_selection = (anchor != focus).then_some(ComposerSelection {
            anchor,
            focus,
            dragging: false,
        });
        self.note_user_input();
    }
    pub fn open_composer_context_menu(&mut self, x: u16, y: u16) {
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
        self.open_popup(x, y, 0, PopupMenuKind::Composer { items });
    }
    #[rustfmt::skip]
    pub fn execute_composer_menu_action(&mut self, action: ComposerMenuAction) {
        match action {
            ComposerMenuAction::Copy => { let _ = self.copy_composer_selection_or_all(); }
            ComposerMenuAction::Cut => if !self.cut_composer_selection() && !self.input.text.is_empty() {
                let full = self.input.take();
                self.copy_snippet(&full, "已剪切输入框内容");
                self.composer_selection = None;
                self.on_composer_text_edited();
                self.note_user_input();
            },
            ComposerMenuAction::Paste => { let _ = self.paste_from_clipboard(); }
            ComposerMenuAction::SelectAll => { self.select_all_composer(); self.note_user_input(); }
        }
    }

    pub fn should_trigger_at_file_picker(&self) -> bool {
        matches!(self.modal, ModalState::None)
            && !self.sidebar_search_active
            && self
                .input
                .text
                .chars()
                .take(self.input.char_cursor)
                .last()
                .is_none_or(|c| {
                    c.is_whitespace()
                        || !c.is_ascii()
                        || matches!(c, '(' | '[' | '{' | '"' | '\'' | ':' | ',' | ';')
                })
    }

    pub fn open_file_picker(&mut self) {
        let ws = self
            .active_session()
            .map_or_else(|| self.workspace_path.clone(), |s| s.workspace.clone());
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
            *filtered = if needle.is_empty() {
                all_files.clone()
            } else {
                all_files
                    .iter()
                    .filter(|p| p.to_ascii_lowercase().contains(&needle))
                    .cloned()
                    .collect()
            };
            (*selected, *list_scroll) = (0, 0);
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
                (*selected, *list_scroll) = (0, 0);
                return;
            }
            let next = step_u(*selected, delta, filtered.len() - 1);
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
        let chosen = match &self.modal {
            ModalState::FilePicker {
                filtered, selected, ..
            } => filtered.get(*selected).cloned(),
            _ => None,
        };
        let Some(rel) = chosen else { return false };
        self.modal = ModalState::None;
        self.input.insert_str(&format!("@{rel} "));
        self.note_user_input();
        true
    }

    pub fn confirm_file_picker_visual_row(&mut self, visual_row: usize) -> bool {
        let ModalState::FilePicker {
            filtered,
            selected,
            list_scroll,
            ..
        } = &mut self.modal
        else {
            return false;
        };
        let idx = *list_scroll + visual_row;
        if idx >= filtered.len() {
            return false;
        }
        *selected = idx;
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

    pub fn attach_uploaded_files(&mut self, paths: &[PathBuf]) -> usize {
        let ws = self
            .active_session()
            .map_or_else(|| self.workspace_path.clone(), |s| s.workspace.clone());
        let (mut attached, mut last_name) = (0usize, String::new());
        for path in paths.iter().filter(|p| !p.as_os_str().is_empty()) {
            let token = format_uploaded_file_token(path, &ws);
            if self.input.char_cursor > 0
                && self
                    .input
                    .text
                    .chars()
                    .nth(self.input.char_cursor - 1)
                    .is_some_and(|c| !c.is_whitespace())
            {
                self.input.insert_char(' ');
            }
            self.input.insert_str(&token);
            self.input.insert_char(' ');
            attached += 1;
            last_name = path.file_name().map_or_else(
                || path.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            );
        }
        if attached > 0 {
            self.sidebar_search_active = false;
            self.note_user_input();
            let msg = if attached == 1 {
                format!(" ✓ 已添加文件：{last_name} ")
            } else {
                format!(" ✓ 已添加 {attached} 个本地文件 ")
            };
            self.set_toast(2600, msg);
        }
        attached
    }

    pub fn open_local_file_upload(&mut self) {
        self.sidebar_search_active = false;
        self.chat_selection = None;
        self.note_user_input();
        if !self.runtime.is_live() {
            return self.open_file_picker();
        }
        if self.file_dialog_rx.is_some() {
            return self.set_toast(2400, " ⏳ 文件选择窗口已打开，请在弹窗中选择文件 ");
        }
        let start = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(&self.workspace_path));
        let (tx, rx) = mpsc::channel();
        self.file_dialog_rx = Some(rx);
        self.set_toast(2600, " 📂 正在打开本地文件选择窗口… ");
        std::thread::spawn(move || {
            let _ = tx.send(pick_local_files_via_os_dialog(&start));
        });
    }
}
