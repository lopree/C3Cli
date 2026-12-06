use super::*;

pub(super) fn render_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
    let blink_on = app.cursor_blink_visible();
    match &app.modal {
        ModalState::None => {}
        ModalState::PopupMenu(menu) => {
            let menu = menu.clone();
            render_popup_menu(frame, app, full_area, &menu);
        }
        ModalState::Prompt(prompt) => {
            let prompt = prompt.clone();
            render_prompt_modal(frame, app, full_area, &prompt, blink_on);
        }
        ModalState::Confirm(kind) => {
            let kind = kind.clone();
            render_confirm_modal(frame, app, full_area, &kind);
        }
        ModalState::Settings {
            tab,
            font_cursor,
            theme_cursor,
            help_scroll,
            catalog,
            family_idx,
            tier_indices,
        } => {
            render_settings_modal(
                frame,
                app,
                full_area,
                *tab,
                *font_cursor,
                *theme_cursor,
                *help_scroll,
                &catalog.clone(),
                *family_idx,
                &tier_indices.clone(),
            );
        }
        ModalState::FilePicker {
            all_files,
            filter,
            filtered,
            selected,
            list_scroll,
            ..
        } => {
            let filter = filter.clone();
            let filtered = filtered.clone();
            let all_count = all_files.len();
            let selected = *selected;
            let list_scroll = *list_scroll;

            let area = centered_rect(72, 16, full_area);
            begin_frosted_modal_box(
                frame.buffer_mut(),
                &mut app.hits,
                full_area,
                area,
                app.theme,
            );

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_accent))
                .title(Span::styled(
                    " 引用工作区文件 (@) ",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            app.hits.file_picker_area = Some(area);

            if inner.height < 3 || inner.width == 0 {
                return;
            }

            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ])
                .split(inner);

            let count_lbl = format!(" {}/{} ", filtered.len(), all_count);
            let count_w = count_lbl.width();
            let filter_max = (rows[0].width as usize).saturating_sub(8 + count_w);
            let filter_disp = truncate_str(&filter.text, filter_max);
            let filter_disp_w = filter_disp.width();
            let mut f_spans = vec![
                Span::styled(
                    "过滤: ",
                    Style::default()
                        .fg(app.theme.accent_soft)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(filter_disp, Style::default().fg(app.theme.fg_primary)),
            ];
            if blink_on {
                f_spans.push(Span::styled(
                    "▁",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            let used_w: usize = f_spans.iter().map(|s| s.content.width()).sum();
            let pad = (rows[0].width as usize).saturating_sub(used_w + count_w);
            if pad > 0 {
                f_spans.push(Span::raw(" ".repeat(pad)));
            }
            f_spans.push(Span::styled(
                count_lbl,
                Style::default().fg(app.theme.fg_muted),
            ));
            frame.render_widget(Paragraph::new(Line::from(f_spans)), rows[0]);
            if rows[0].width > 6 && rows[0].height >= 1 {
                let cx = rows[0]
                    .x
                    .saturating_add(
                        ("过滤: ".width() + filter.cursor_display_width().min(filter_disp_w))
                            as u16,
                    )
                    .min(rows[0].right().saturating_sub(1));
                frame.set_cursor_position((cx, rows[0].y));
            }

            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(rows[1].width as usize),
                    Style::default().fg(app.theme.border_dim),
                )),
                rows[1],
            );

            let list_area = rows[2];
            app.hits.file_picker_list_inner = Some(Rect {
                x: area.x.saturating_add(1),
                y: list_area.y,
                width: area.width.saturating_sub(2),
                height: list_area.height,
            });

            if filtered.is_empty() {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "未找到匹配的工作区文件",
                        Style::default().fg(app.theme.fg_muted),
                    ))),
                    list_area,
                );
            } else {
                let win = list_area.height as usize;
                let end = (list_scroll + win).min(filtered.len());
                let file_lines: Vec<Line<'static>> = filtered[list_scroll..end]
                    .iter()
                    .enumerate()
                    .map(|(offset, rel)| {
                        let idx = list_scroll + offset;
                        let is_sel = idx == selected;
                        let pfx = if is_sel { "▸ @" } else { "  @" };
                        let st = if is_sel {
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .bg(app.theme.bg_highlight)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(app.theme.fg_primary)
                        };
                        Line::from(Span::styled(
                            pad_or_truncate(&format!("{pfx}{rel}"), list_area.width as usize),
                            st,
                        ))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(file_lines), list_area);
            }
        }
        ModalState::McpPlaceholder => {
            let w = 58u16.min(full_area.width.saturating_sub(4)).max(32);
            let h = 9u16.min(full_area.height.saturating_sub(4)).max(7);
            let (area, inner) = render_centered_dialog_box(
                frame,
                app,
                full_area,
                w,
                h,
                " MCP 服务管理 (功能布局预留) ",
            );
            app.hits.center_modal_area = Some(area);

            if inner.width < 10 || inner.height < 3 {
                return;
            }
            let body_h = inner.height.saturating_sub(2);
            let body_rect = Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: body_h,
            };
            let bw = body_rect.width as usize;
            let info_lines = vec![
                Line::from(Span::styled(
                    truncate_str("· MCP 按钮与弹窗入口已就位，具体管理功能待后续实现", bw),
                    Style::default().fg(app.theme.fg_primary),
                )),
                Line::from(Span::styled(
                    truncate_str("· 后续将支持查看服务状态、启用/禁用与增删配置", bw),
                    Style::default().fg(app.theme.fg_secondary),
                )),
            ];
            frame.render_widget(Paragraph::new(info_lines), body_rect);

            let sep_rect = Rect {
                x: inner.x,
                y: inner.y + body_h,
                width: inner.width,
                height: 1,
            };
            let foot_rect = Rect {
                x: inner.x,
                y: inner.y + body_h + 1,
                width: inner.width,
                height: 1,
            };
            render_centered_dialog_footer(frame, app, sep_rect, foot_rect, "当前：仅界面占位");
        }
        ModalState::Btw => {
            let Some(drawer) = app.btw_drawer.clone() else {
                return;
            };
            let q = drawer.question;
            let model_badge = drawer.model_label;
            let ans_opt = drawer.answer;
            let has_ans = ans_opt.is_some();
            let err_opt = drawer.error;
            let cur_scroll = drawer.scroll as usize;

            let w = 82u16.min(full_area.width.saturating_sub(4)).max(36);
            let h = 24u16.min(full_area.height.saturating_sub(4)).max(12);
            let (area, inner) =
                render_centered_dialog_box(frame, app, full_area, w, h, " 顺便问一下 (/btw) ");
            app.hits.center_modal_area = Some(area);

            if inner.width < 12 || inner.height < 6 {
                return;
            }

            // Row 0: Question + active model badge
            let q_rect = Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            };
            let badge_txt = format!("[{model_badge}]");
            let badge_w = badge_txt.width();
            let q_prefix = "Q: ";
            let max_q_w = (inner.width as usize)
                .saturating_sub(q_prefix.width() + badge_w + 2)
                .max(6);
            let q_disp = truncate_str(&q, max_q_w);
            let q_gap = (inner.width as usize)
                .saturating_sub(q_prefix.width() + q_disp.width() + badge_w)
                .max(1);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        q_prefix,
                        Style::default()
                            .fg(app.theme.accent_brand)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        q_disp,
                        Style::default()
                            .fg(app.theme.fg_primary)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(q_gap), Style::default().bg(app.theme.bg_panel)),
                    Span::styled(
                        badge_txt,
                        Style::default()
                            .fg(app.theme.accent_amber)
                            .bg(app.theme.bg_panel),
                    ),
                ])),
                q_rect,
            );

            // Row 1: top divider
            let top_sep = Rect {
                x: inner.x,
                y: inner.y + 1,
                width: inner.width,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(top_sep.width as usize),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                )),
                top_sep,
            );

            // Middle body (Markdown answer / error / live spinner)
            let body_h = inner.height.saturating_sub(4);
            let body_rect = Rect {
                x: inner.x,
                y: inner.y + 2,
                width: inner.width,
                height: body_h,
            };

            let mut max_s_out = 0usize;
            let mut clamped_scroll_out = 0usize;

            if let Some(err) = err_opt {
                let err_lines: Vec<Line<'static>> = wrap_plain_width(&err, inner.width as usize)
                    .into_iter()
                    .take(body_h as usize)
                    .map(|l| {
                        Line::from(Span::styled(
                            l,
                            Style::default()
                                .fg(app.theme.accent_red)
                                .bg(app.theme.bg_panel),
                        ))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(err_lines), body_rect);
            } else if let Some(ans) = ans_opt {
                let mut md_lines = crate::markdown::render_markdown_with_meta(
                    &ans,
                    inner.width.max(12),
                    app.theme,
                )
                .0;
                let has_sb = md_lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
                let content_w = if has_sb {
                    inner.width.saturating_sub(1).max(12)
                } else {
                    inner.width
                };
                if has_sb {
                    md_lines =
                        crate::markdown::render_markdown_with_meta(&ans, content_w, app.theme).0;
                }
                max_s_out = md_lines.len().saturating_sub(body_h as usize);
                clamped_scroll_out = cur_scroll.min(max_s_out);
                let end = (clamped_scroll_out + body_h as usize).min(md_lines.len());
                let slice_rect = Rect {
                    x: body_rect.x,
                    y: body_rect.y,
                    width: content_w,
                    height: body_rect.height,
                };
                frame.render_widget(
                    Paragraph::new(md_lines[clamped_scroll_out..end].to_vec())
                        .style(Style::default().bg(app.theme.bg_panel)),
                    slice_rect,
                );
                if has_sb {
                    let _ = render_panel_scrollbar(
                        frame,
                        app,
                        area,
                        body_rect,
                        max_s_out,
                        clamped_scroll_out,
                    );
                }
            } else {
                const BTW_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let spin = BTW_SPINNER[app.global_spinner_frame() % BTW_SPINNER.len()];
                let elapsed = app.btw_elapsed_secs();
                let wait_lines = vec![
                    Line::default(),
                    Line::from(vec![
                        Span::styled(
                            format!("  {spin} "),
                            Style::default()
                                .fg(app.theme.accent_green)
                                .bg(app.theme.bg_panel)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(
                                "正在基于当前会话上下文独立思考（不打断主任务）… {elapsed:.1}s"
                            ),
                            Style::default()
                                .fg(app.theme.fg_primary)
                                .bg(app.theme.bg_panel),
                        ),
                    ]),
                    Line::from(Span::styled(
                        "    答案仅显示在此浮窗，不会写入主对话记录；按 Esc 或 Ctrl+X 可取消",
                        Style::default()
                            .fg(app.theme.fg_muted)
                            .bg(app.theme.bg_panel),
                    )),
                ];
                frame.render_widget(
                    Paragraph::new(wait_lines).style(Style::default().bg(app.theme.bg_panel)),
                    body_rect,
                );
            }

            if let Some(d_mut) = &mut app.btw_drawer {
                d_mut.scroll = clamped_scroll_out.min(u16::MAX as usize) as u16;
                d_mut.max_scroll = max_s_out.min(u16::MAX as usize) as u16;
            }

            // Bottom separator & footer action row
            let sep_rect = Rect {
                x: inner.x,
                y: inner.y + 2 + body_h,
                width: inner.width,
                height: 1,
            };
            let foot_rect = Rect {
                x: inner.x,
                y: inner.y + 3 + body_h,
                width: inner.width,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(sep_rect.width as usize),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                )),
                sep_rect,
            );

            let copy_lbl = "[ 复制回答 ]";
            let close_lbl = "[ 收回 Esc ]";
            let copy_w = if has_ans { copy_lbl.width() as u16 } else { 0 };
            let close_w = close_lbl.width() as u16;
            let btns_w = if has_ans {
                copy_w + 1 + close_w
            } else {
                close_w
            };
            let left_hint = "独立侧问 · 不写入主对话";
            let max_left_w = (foot_rect.width.saturating_sub(btns_w + 2)) as usize;
            let left_shown = truncate_str(left_hint, max_left_w);
            let gap = (foot_rect.width as usize)
                .saturating_sub(left_shown.width() + btns_w as usize)
                .max(1);

            let mut foot_spans = vec![
                Span::styled(
                    left_shown,
                    Style::default()
                        .fg(app.theme.fg_muted)
                        .bg(app.theme.bg_panel),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(app.theme.bg_panel)),
            ];
            if has_ans {
                foot_spans.push(Span::styled(
                    copy_lbl,
                    Style::default()
                        .fg(app.theme.accent_green)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ));
                foot_spans.push(Span::styled(" ", Style::default().bg(app.theme.bg_panel)));
            }
            foot_spans.push(Span::styled(
                close_lbl,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            frame.render_widget(Paragraph::new(Line::from(foot_spans)), foot_rect);

            let close_x = foot_rect.right().saturating_sub(close_w);
            app.hits.modal_cancel_btn = Some(Rect {
                x: close_x,
                y: foot_rect.y,
                width: close_w,
                height: 1,
            });
            if has_ans {
                app.hits.btw_copy_btn = Some(Rect {
                    x: close_x.saturating_sub(1 + copy_w),
                    y: foot_rect.y,
                    width: copy_w,
                    height: 1,
                });
            }
        }
        ModalState::AgentQuestion { session_key } => {
            let sk = session_key.clone();
            render_agent_question_modal(frame, app, full_area, &sk, blink_on);
        }
        ModalState::GlobalConfigDoc { .. } => {
            render_global_config_doc_modal(frame, app, full_area);
        }
        ModalState::SkillsCatalog { .. } => {
            render_skills_catalog_modal(frame, app, full_area);
        }
    }
}

fn render_popup_menu(frame: &mut Frame, app: &mut App, full_area: Rect, menu: &PopupMenuState) {
    let anchor = (menu.anchor_x, menu.anchor_y);
    match &menu.kind {
        PopupMenuKind::Workspace {
            workspace_label,
            items,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(workspace_label, 22),
                app.theme.accent_amber,
                anchor,
                (22, 38),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::SidebarFilter => {
            let working_cnt = app.working_sessions_count();
            let resident_cnt = app.resident_sessions_count();
            let recent_cnt = app.unarchived_sessions_count();
            let owned = [
                format!(
                    "{}全部",
                    if app.sidebar_filter == SidebarSessionFilter::All {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}正在工作 ({working_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::Working {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}内存常驻 ({resident_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::Resident {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}最近活跃 ({recent_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::RecentlyActive {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
            ];
            let entries: Vec<(&str, bool)> = owned.iter().map(|s| (s.as_str(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "会话筛选",
                app.theme.accent_brand,
                anchor,
                (20, 26),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::Session {
            session_title,
            items,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, SessionMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(session_title, 20),
                app.theme.accent_soft,
                anchor,
                (20, 34),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::ArchiveHeader { items } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "归档",
                app.theme.accent_soft,
                anchor,
                (20, 32),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::ArchiveFolder { folder_name, items } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, ArchiveFolderMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(folder_name, 20),
                app.theme.accent_amber,
                anchor,
                (20, 32),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::MoveArchiveSession { session_id, items } => {
            let cur_folder = app.archived_session_folders.get(session_id).cloned();
            let owned_labels: Vec<String> = items
                .iter()
                .map(|t| match t {
                    ArchiveMoveTarget::ArchiveRoot => "归档根目录".to_string(),
                    ArchiveMoveTarget::ExistingFolder(name) => {
                        if cur_folder.as_deref() == Some(name.as_str()) {
                            format!("✓ {name}")
                        } else {
                            name.clone()
                        }
                    }
                    ArchiveMoveTarget::CreateNewFolder => "+ 新建虚拟文件夹...".to_string(),
                })
                .collect();
            let entries: Vec<(&str, bool)> =
                owned_labels.iter().map(|s| (s.as_str(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "移动到...",
                app.theme.accent_brand,
                anchor,
                (22, 36),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::RightFile { title, items, .. } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(title, 20),
                app.theme.accent_soft,
                anchor,
                (20, 34),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::Todo {
            todo_title, items, ..
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, TodoMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(todo_title, 20),
                app.theme.accent_soft,
                anchor,
                (18, 30),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::Composer { items } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "输入框",
                app.theme.accent_brand,
                anchor,
                (14, 24),
                &entries,
                menu.selected,
            );
        }
        PopupMenuKind::Outline { title, items, .. } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, OutlineMenuAction::Reset)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(title, 18),
                app.theme.accent_brand,
                anchor,
                (18, 28),
                &entries,
                menu.selected,
            );
        }
    }
}

fn render_prompt_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    prompt: &PromptModalState,
    blink_on: bool,
) {
    let spec = match &prompt.kind {
        PromptKind::RenameSession { .. } => TextInputModalSpec {
            width: 58,
            title: " 编辑会话名称 ",
            title_color: app.theme.accent_brand,
            hint: "输入新的会话标题，按 Enter 确认保存",
            confirm_label: " [Enter 保存] ",
            confirm_color: app.theme.accent_green,
        },
        PromptKind::AddWorkspace => TextInputModalSpec {
            width: 64,
            title: " 添加工作区（挂载本地文件夹） ",
            title_color: app.theme.accent_green,
            hint: "输入绝对路径或 ~/ 路径，确认后将自动新建首条会话",
            confirm_label: " [Enter 添加] ",
            confirm_color: app.theme.accent_green,
        },
        PromptKind::CreateArchiveFolder { move_session_id } => TextInputModalSpec {
            width: 60,
            title: " 新建归档虚拟文件夹 ",
            title_color: app.theme.accent_green,
            hint: if move_session_id.is_some() {
                "输入虚拟文件夹名称，创建后将立即移入当前会话"
            } else {
                "输入新建归档虚拟文件夹名称，按 Enter 确认创建"
            },
            confirm_label: " [Enter 创建] ",
            confirm_color: app.theme.accent_green,
        },
        PromptKind::RenameArchiveFolder { .. } => TextInputModalSpec {
            width: 60,
            title: " 重命名归档文件夹 ",
            title_color: app.theme.accent_brand,
            hint: "输入新的虚拟文件夹名称，按 Enter 确认保存",
            confirm_label: " [Enter 保存] ",
            confirm_color: app.theme.accent_brand,
        },
        PromptKind::RenameArtifact { .. } => TextInputModalSpec {
            width: 60,
            title: " 重命名产物 ",
            title_color: app.theme.accent_brand,
            hint: "直接修改文件名（含扩展名），按 Enter 确认保存",
            confirm_label: " [Enter 重命名] ",
            confirm_color: app.theme.accent_brand,
        },
        PromptKind::EditOutlineItem { .. } => TextInputModalSpec {
            width: 60,
            title: " 编辑大纲内容 ",
            title_color: app.theme.accent_brand,
            hint: "输入自定义大纲标题（留空保存可恢复默认自动摘要）",
            confirm_label: " [Enter 保存] ",
            confirm_color: app.theme.accent_green,
        },
    };
    render_text_input_modal(
        frame,
        app,
        full_area,
        blink_on,
        spec,
        &prompt.input,
        prompt.error.as_deref(),
    );
}

fn render_confirm_modal(frame: &mut Frame, app: &mut App, full_area: Rect, kind: &ConfirmKind) {
    let (w, title_text, show_top_close, confirm_label, msg) = match kind {
        ConfirmKind::DeleteSession { title, .. } => (
            60,
            " 确认删除会话 ",
            false,
            " [Enter 确认删除] ",
            vec![
                Line::from(vec![
                    Span::styled(
                        "确认永久删除会话：",
                        Style::default().fg(app.theme.fg_primary),
                    ),
                    Span::styled(
                        format!("「{title}」"),
                        Style::default()
                            .fg(app.theme.accent_amber)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("？", Style::default().fg(app.theme.fg_primary)),
                ]),
                Line::from(Span::styled(
                    "将同步清理本地对话记录与数据库索引，删除后不可恢复。",
                    Style::default().fg(app.theme.fg_muted),
                )),
            ],
        ),
        ConfirmKind::Quit => (
            52,
            " 确认退出 ",
            true,
            " [Enter 确认退出] ",
            vec![
                Line::from(Span::styled(
                    "确认退出 AntiGravity 吗？",
                    Style::default()
                        .fg(app.theme.fg_primary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "当前窗口尺寸与会话状态已自动保存。",
                    Style::default()
                        .fg(app.theme.fg_muted)
                        .bg(app.theme.bg_panel),
                )),
            ],
        ),
    };
    let area = centered_rect(w, 7, full_area);
    begin_frosted_modal_box(
        frame.buffer_mut(),
        &mut app.hits,
        full_area,
        area,
        app.theme,
    );
    app.hits.center_modal_area = Some(area);

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.accent_red))
        .title(Span::styled(
            title_text,
            Style::default()
                .fg(app.theme.accent_red)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    if show_top_close && area.width >= 36 {
        block = block.title_top(
            Line::from(Span::styled(
                " [×] ",
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height < 3 {
        return;
    }
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: true }), rows[0]);
    if rows.len() > 2 && rows[2].height >= 1 {
        render_modal_buttons(
            frame,
            app,
            rows[2],
            confirm_label,
            app.theme.accent_red,
            " [Esc 取消] ",
        );
    }
}

fn render_centered_dialog_box(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    w: u16,
    h: u16,
    title: &str,
) -> (Rect, Rect) {
    let area = centered_rect(w, h, full_area);
    begin_frosted_modal_box(
        frame.buffer_mut(),
        &mut app.hits,
        full_area,
        area,
        app.theme,
    );

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            truncate_str(title, area.width.saturating_sub(10) as usize),
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    if area.width >= 36 {
        block = block.title_top(
            Line::from(Span::styled(
                " [×] ",
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    (area, inner)
}

fn render_agent_question_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    session_key: &str,
    blink_on: bool,
) {
    let Some(pq) = app
        .pending_agent_questions
        .get(session_key)
        .and_then(|q| q.front())
        .cloned()
    else {
        return;
    };
    if pq.questions.is_empty() {
        return;
    }
    let extra_queued = app
        .pending_question_count_for_session(session_key)
        .saturating_sub(1);
    let total_q = pq.questions.len();
    let q_idx = pq.current_q.min(total_q - 1);
    let q_item = &pq.questions[q_idx];
    let opt_count = q_item.options.len();
    let cur_row = pq.cursors.get(q_idx).copied().unwrap_or(0).min(opt_count);
    let selected_set = pq.selected_options.get(q_idx).cloned().unwrap_or_default();
    let custom_buf = pq.custom_inputs.get(q_idx).cloned().unwrap_or_default();

    let w = 76u16.min(full_area.width.saturating_sub(4)).max(46);
    let inner_w = w.saturating_sub(4).max(20) as usize;
    let q_wrapped = wrap_plain_width(&q_item.question, inner_w.saturating_sub(8).max(16));
    let tab_rows = if total_q > 1 { 2u16 } else { 0u16 };
    let desired_h = (5 + tab_rows + q_wrapped.len() as u16 + (opt_count as u16 + 1) + 2)
        .clamp(15, 24)
        .min(full_area.height.saturating_sub(4))
        .max(10);

    let title = match (total_q > 1, extra_queued > 0) {
        (true, true) => format!(
            " 请选择 · 问题 {}/{} (+{} 待答) ",
            q_idx + 1,
            total_q,
            extra_queued
        ),
        (true, false) => format!(" 请选择 · 问题 {}/{} ", q_idx + 1, total_q),
        (false, true) => format!(" 请选择 · 交互提问 (+{} 待答) ", extra_queued),
        (false, false) => " 请选择 · 交互提问 ".to_string(),
    };
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, desired_h, &title);
    app.hits.center_modal_area = Some(area);
    app.hits.agent_question_tab_btns.clear();
    app.hits.agent_question_option_rows.clear();

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let mut y = inner.y;
    if total_q > 1 && y + 2 < inner.bottom() {
        let mut tab_spans: Vec<Span<'static>> = Vec::new();
        let mut tab_rects: Vec<(Rect, usize)> = Vec::new();
        let mut cx = inner.x;
        for idx in 0..total_q {
            let lbl = format!(" 问题 {} ", idx + 1);
            let lw = lbl.width() as u16;
            if cx + lw > inner.right() {
                break;
            }
            let is_cur = idx == q_idx;
            let st = if is_cur {
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            tab_spans.push(Span::styled(lbl, st));
            tab_rects.push((
                Rect {
                    x: cx,
                    y,
                    width: lw,
                    height: 1,
                },
                idx,
            ));
            cx += lw + 1;
            if idx + 1 < total_q && cx <= inner.right() {
                tab_spans.push(Span::styled(" ", Style::default().bg(app.theme.bg_panel)));
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(tab_spans)),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        app.hits.agent_question_tab_btns = tab_rects;
        y += 1;
        frame.render_widget(
            Paragraph::new(Span::styled(
                "─".repeat(inner.width as usize),
                Style::default().fg(app.theme.border_dim),
            )),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        y += 1;
    }

    let footer_start_y = inner.bottom().saturating_sub(2);
    let mode_badge = if q_item.is_multi_select {
        "（多选）"
    } else {
        "（单选）"
    };
    for (line_i, line_txt) in q_wrapped.iter().enumerate() {
        if y >= footer_start_y.saturating_sub(2) {
            break;
        }
        let mut spans = vec![Span::styled(
            line_txt.clone(),
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )];
        if line_i == 0 {
            spans.push(Span::styled(
                format!(" {mode_badge}"),
                Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_panel),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        y += 1;
    }
    if y < footer_start_y.saturating_sub(1) {
        y += 1;
    }

    let options_avail_h = footer_start_y.saturating_sub(y) as usize;
    let total_rows = opt_count + 1;
    let scroll_start = if total_rows <= options_avail_h || cur_row < options_avail_h {
        0
    } else {
        (cur_row + 1).saturating_sub(options_avail_h)
    };
    let visible_end = (scroll_start + options_avail_h).min(total_rows);

    for row_idx in scroll_start..visible_end {
        if y >= footer_start_y {
            break;
        }
        let is_cur = row_idx == cur_row;
        let row_rect = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: 1,
        };
        let row_bg = if is_cur {
            app.theme.bg_highlight
        } else {
            app.theme.bg_panel
        };
        let pfx = if is_cur { "▸ " } else { "  " };
        let pfx_st = Style::default()
            .fg(if is_cur {
                app.theme.accent_brand
            } else {
                app.theme.fg_muted
            })
            .bg(row_bg)
            .add_modifier(Modifier::BOLD);

        if row_idx < opt_count {
            let is_checked = selected_set.contains(&row_idx);
            let marker = if q_item.is_multi_select {
                if is_checked { "☑ " } else { "☐ " }
            } else if is_checked {
                "● "
            } else {
                "○ "
            };
            let marker_fg = if is_checked {
                app.theme.accent_green
            } else {
                app.theme.fg_muted
            };
            let num_hint = if row_idx < 9 {
                format!("{}. ", row_idx + 1)
            } else {
                "   ".to_string()
            };
            let label_max = (inner.width as usize).saturating_sub(8);
            let label_disp = truncate_str(&q_item.options[row_idx], label_max);
            let text_fg = if is_cur || is_checked {
                app.theme.fg_primary
            } else {
                app.theme.fg_secondary
            };
            let used = 2 + marker.width() + num_hint.width() + label_disp.width();
            let pad = (inner.width as usize).saturating_sub(used);
            let line = Line::from(vec![
                Span::styled(pfx, pfx_st),
                Span::styled(marker, Style::default().fg(marker_fg).bg(row_bg)),
                Span::styled(num_hint, Style::default().fg(app.theme.fg_muted).bg(row_bg)),
                Span::styled(label_disp, Style::default().fg(text_fg).bg(row_bg)),
                Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
            ]);
            frame.render_widget(Paragraph::new(line), row_rect);
        } else {
            let has_custom = !custom_buf.text.trim().is_empty();
            let marker = if q_item.is_multi_select {
                if has_custom { "☑ " } else { "☐ " }
            } else if is_cur && (pq.editing_custom || has_custom) {
                "● "
            } else {
                "○ "
            };
            let marker_fg = if has_custom || (is_cur && pq.editing_custom) {
                app.theme.accent_green
            } else {
                app.theme.fg_muted
            };
            let prefix_txt = "其他: ";
            let input_max = (inner.width as usize).saturating_sub(12);
            let disp_input = if pq.editing_custom || has_custom {
                truncate_str(&custom_buf.text, input_max)
            } else {
                "点击或按 Enter 自定义输入".to_string()
            };
            let input_fg = if pq.editing_custom || has_custom {
                app.theme.fg_primary
            } else {
                app.theme.fg_muted
            };
            let mut spans = vec![
                Span::styled(pfx, pfx_st),
                Span::styled(marker, Style::default().fg(marker_fg).bg(row_bg)),
                Span::styled(
                    prefix_txt,
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(disp_input.clone(), Style::default().fg(input_fg).bg(row_bg)),
            ];
            let mut extra_blink = 0usize;
            if pq.editing_custom && blink_on {
                spans.push(Span::styled(
                    "▁",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                extra_blink = 1;
            }
            let used = 2 + marker.width() + prefix_txt.width() + disp_input.width() + extra_blink;
            let pad = (inner.width as usize).saturating_sub(used);
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), row_rect);
            if pq.editing_custom && row_rect.width > 12 {
                let caret_x = row_rect
                    .x
                    .saturating_add(
                        (2 + marker.width()
                            + prefix_txt.width()
                            + custom_buf.cursor_display_width().min(input_max))
                            as u16,
                    )
                    .min(row_rect.right().saturating_sub(1));
                frame.set_cursor_position((caret_x, row_rect.y));
            }
        }
        app.hits
            .agent_question_option_rows
            .push((row_rect, row_idx));
        y += 1;
    }

    let sep_rect = Rect {
        x: inner.x,
        y: footer_start_y,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: footer_start_y.saturating_add(1),
        width: inner.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default().fg(app.theme.border_dim),
        )),
        sep_rect,
    );

    let confirm_lbl = if q_idx + 1 < total_q {
        " [Enter 下一题] "
    } else {
        " [Enter 提交] "
    };
    let cancel_lbl = " [Esc 跳过] ";
    let confirm_w = confirm_lbl.width() as u16;
    let cancel_w = cancel_lbl.width() as u16;
    let hint_txt = if q_item.is_multi_select {
        "↑↓/1-9 移动 · Space 勾选 · Enter 确认"
    } else {
        "↑↓/1-9 选择 · Enter 确认"
    };
    let max_hint_w = (foot_rect.width as usize).saturating_sub((confirm_w + cancel_w + 2) as usize);
    let shown_hint = truncate_str(hint_txt, max_hint_w);
    let gap = (foot_rect.width as usize)
        .saturating_sub(shown_hint.width() + confirm_w as usize + cancel_w as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                shown_hint,
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(" ".repeat(gap), Style::default().bg(app.theme.bg_panel)),
            Span::styled(
                confirm_lbl,
                Style::default()
                    .fg(app.theme.accent_green)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                cancel_lbl,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
        ])),
        foot_rect,
    );
    app.hits.modal_confirm_btn = Some(Rect {
        x: foot_rect.right().saturating_sub(confirm_w + cancel_w),
        y: foot_rect.y,
        width: confirm_w,
        height: 1,
    });
    app.hits.modal_cancel_btn = Some(Rect {
        x: foot_rect.right().saturating_sub(cancel_w),
        y: foot_rect.y,
        width: cancel_w,
        height: 1,
    });
}

fn render_centered_dialog_footer(
    frame: &mut Frame,
    app: &mut App,
    sep_rect: Rect,
    foot_rect: Rect,
    left_label: &str,
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        sep_rect,
    );

    let close_lbl = "[Esc 关闭]";
    let close_w = close_lbl.width() as u16;
    let max_left_w = (foot_rect.width.saturating_sub(close_w + 2)) as usize;
    let bracket_st = Style::default()
        .fg(app.theme.border_dim)
        .bg(app.theme.bg_panel);
    let close_text_st = Style::default()
        .fg(app.theme.fg_secondary)
        .bg(app.theme.bg_panel);
    let foot_line = Line::from(vec![
        Span::styled(
            pad_or_truncate(left_label, max_left_w),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ", row_bg),
        Span::styled("[", bracket_st),
        Span::styled("Esc 关闭", close_text_st),
        Span::styled("]", bracket_st),
    ]);
    frame.render_widget(Paragraph::new(foot_line), foot_rect);
    if foot_rect.width > close_w {
        app.hits.modal_cancel_btn = Some(Rect {
            x: foot_rect.right().saturating_sub(close_w),
            y: foot_rect.y,
            width: close_w,
            height: 1,
        });
    }
}

fn shorten_home_display_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(home) = std::env::var_os("HOME") {
        let h = home.to_string_lossy();
        if !h.is_empty() && raw.starts_with(h.as_ref()) {
            return format!("~{}", &raw[h.len()..]);
        }
    }
    raw.to_string()
}

fn render_action_dialog_footer(
    frame: &mut Frame,
    app: &mut App,
    sep_rect: Rect,
    foot_rect: Rect,
    left_hint: &str,
    primary_label: &str,
    secondary_label: &str,
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        sep_rect,
    );

    let close_lbl = "[ 关闭 ]";
    let prim_w = primary_label.width() as u16;
    let sec_w = secondary_label.width() as u16;
    let close_w = close_lbl.width() as u16;
    let btns_w = prim_w + 1 + sec_w + 1 + close_w;

    let max_left_w = foot_rect.width.saturating_sub(btns_w + 2) as usize;
    let left_shown = truncate_str(left_hint, max_left_w);
    let gap = (foot_rect.width as usize)
        .saturating_sub(left_shown.width() + btns_w as usize)
        .max(1);

    let foot_line = Line::from(vec![
        Span::styled(
            left_shown,
            Style::default()
                .fg(app.theme.fg_muted)
                .bg(app.theme.bg_panel),
        ),
        Span::styled(" ".repeat(gap), row_bg),
        Span::styled(
            primary_label.to_string(),
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", row_bg),
        Span::styled(
            secondary_label.to_string(),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel),
        ),
        Span::styled(" ", row_bg),
        Span::styled(
            close_lbl,
            Style::default()
                .fg(app.theme.fg_secondary)
                .bg(app.theme.bg_panel),
        ),
    ]);
    frame.render_widget(Paragraph::new(foot_line), foot_rect);

    if foot_rect.width >= btns_w {
        let close_x = foot_rect.right().saturating_sub(close_w);
        let sec_x = close_x.saturating_sub(1 + sec_w);
        let prim_x = sec_x.saturating_sub(1 + prim_w);
        app.hits.modal_cancel_btn = Some(Rect {
            x: close_x,
            y: foot_rect.y,
            width: close_w,
            height: 1,
        });
        app.hits.modal_secondary_btn = Some(Rect {
            x: sec_x,
            y: foot_rect.y,
            width: sec_w,
            height: 1,
        });
        app.hits.modal_primary_btn = Some(Rect {
            x: prim_x,
            y: foot_rect.y,
            width: prim_w,
            height: 1,
        });
    }
}

fn render_global_config_doc_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
    let ModalState::GlobalConfigDoc {
        item,
        title,
        file_path,
        content,
        sections,
        selected_section,
        outline_scroll,
        scroll,
        ..
    } = app.modal.clone()
    else {
        return;
    };

    let w = 108u16.min(full_area.width.saturating_sub(4)).max(50);
    let h = 30u16.min(full_area.height.saturating_sub(4)).max(14);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, &title);
    app.hits.center_modal_area = Some(area);

    if inner.width < 16 || inner.height < 6 {
        return;
    }

    let header_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let bot_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    let clamped_sec = if sections.is_empty() {
        0
    } else {
        selected_section.min(sections.len() - 1)
    };
    let count_badge = if sections.is_empty() {
        "空文件".to_string()
    } else {
        format!("第 {}/{} 节", clamped_sec + 1, sections.len())
    };
    let path_disp = shorten_home_display_path(&file_path);
    let prefix_lbl = match item {
        TopConfigItem::Rules => "规则文件: ",
        TopConfigItem::AboutMe => "个人档案: ",
        TopConfigItem::Skills | TopConfigItem::Mcp => "路径: ",
    };
    let max_path_w = (inner.width as usize)
        .saturating_sub(prefix_lbl.width() + count_badge.width() + 2)
        .max(6);
    let shown_path = truncate_str(&path_disp, max_path_w);
    let header_gap = (inner.width as usize)
        .saturating_sub(prefix_lbl.width() + shown_path.width() + count_badge.width())
        .max(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                prefix_lbl,
                Style::default()
                    .fg(app.theme.accent_soft)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                shown_path,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(
                " ".repeat(header_gap),
                Style::default().bg(app.theme.bg_panel),
            ),
            Span::styled(
                count_badge,
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ),
        ])),
        header_rect,
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_sep_rect,
    );

    let two_pane = !sections.is_empty() && body_rect.width >= 50 && body_rect.height >= 4;
    let (next_outline_scroll, max_s_out, clamped_scroll_out) = if content.trim().is_empty() {
        frame.render_widget(
            Paragraph::new(vec![Line::from(Span::styled(
                "（文件内容为空，点击右下角「编辑」按钮开始编写）",
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ))])
            .style(Style::default().bg(app.theme.bg_panel)),
            body_rect,
        );
        (0u16, 0usize, 0usize)
    } else if two_pane {
        let left_w = (body_rect.width / 3).clamp(22, 32);
        let left_pane = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: left_w,
            height: body_rect.height,
        };
        let sep_pane = Rect {
            x: body_rect.x + left_w + 1,
            y: body_rect.y,
            width: 1,
            height: body_rect.height,
        };
        let right_pane = Rect {
            x: sep_pane.x + 2,
            y: body_rect.y,
            width: body_rect.width.saturating_sub(left_w + 3),
            height: body_rect.height,
        };
        app.hits.modal_left_pane_rect = Some(left_pane);
        app.hits.modal_right_pane_rect = Some(right_pane);

        // Vertical divider
        let sep_lines: Vec<Line<'static>> = (0..sep_pane.height)
            .map(|_| {
                Line::from(Span::styled(
                    "│",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(sep_lines), sep_pane);

        // Left outline pane (row 0 = header, rows 1.. = clickable section list)
        let list_h = left_pane.height.saturating_sub(1) as usize;
        let mut ol_scroll = outline_scroll as usize;
        if clamped_sec < ol_scroll {
            ol_scroll = clamped_sec;
        } else if list_h > 0 && clamped_sec >= ol_scroll + list_h {
            ol_scroll = clamped_sec + 1 - list_h;
        }
        ol_scroll = ol_scroll.min(sections.len().saturating_sub(list_h.max(1)));

        let mut left_lines: Vec<Line<'static>> = Vec::with_capacity(left_pane.height as usize);
        left_lines.push(Line::from(Span::styled(
            pad_or_truncate("大纲目录", left_w as usize),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )));
        let end_sec = (ol_scroll + list_h).min(sections.len());
        for (offset, sec) in sections[ol_scroll..end_sec].iter().enumerate() {
            let sec_idx = ol_scroll + offset;
            let is_sel = sec_idx == clamped_sec;
            let marker = if is_sel { "· " } else { "  " };
            let txt = pad_or_truncate(&format!("{marker}{}", sec.title), left_w as usize);
            let st = if is_sel {
                Style::default()
                    .fg(app.theme.accent_brand)
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            left_lines.push(Line::from(Span::styled(txt, st)));
            app.hits.modal_left_rows.push((
                Rect {
                    x: left_pane.x,
                    y: left_pane.y + 1 + offset as u16,
                    width: left_pane.width,
                    height: 1,
                },
                sec_idx,
            ));
        }
        frame.render_widget(
            Paragraph::new(left_lines).style(Style::default().bg(app.theme.bg_panel)),
            left_pane,
        );

        // Right Markdown content pane for selected section
        let sec_md = &sections[clamped_sec].markdown;
        let mut md_lines =
            crate::markdown::render_markdown_with_meta(sec_md, right_pane.width.max(12), app.theme)
                .0;
        let has_sb = md_lines.len() > right_pane.height as usize
            && right_pane.height > 0
            && right_pane.width > 16;
        let content_w = if has_sb {
            right_pane.width.saturating_sub(1).max(12)
        } else {
            right_pane.width
        };
        if has_sb {
            md_lines = crate::markdown::render_markdown_with_meta(sec_md, content_w, app.theme).0;
        }
        let max_s = md_lines.len().saturating_sub(right_pane.height as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + right_pane.height as usize).min(md_lines.len());
        let slice_rect = Rect {
            x: right_pane.x,
            y: right_pane.y,
            width: content_w,
            height: right_pane.height,
        };
        frame.render_widget(
            Paragraph::new(md_lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, right_pane, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (ol_scroll.min(u16::MAX as usize) as u16, max_s, clamped)
    } else {
        app.hits.modal_right_pane_rect = Some(body_rect);
        let mut md_lines =
            crate::markdown::render_markdown_with_meta(&content, inner.width.max(12), app.theme).0;
        let has_sb = md_lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
        let content_w = if has_sb {
            inner.width.saturating_sub(1).max(12)
        } else {
            inner.width
        };
        if has_sb {
            md_lines = crate::markdown::render_markdown_with_meta(&content, content_w, app.theme).0;
        }
        let max_s = md_lines.len().saturating_sub(body_h as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + body_h as usize).min(md_lines.len());
        let slice_rect = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: content_w,
            height: body_rect.height,
        };
        frame.render_widget(
            Paragraph::new(md_lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, body_rect, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (0u16, max_s, clamped)
    };

    if let ModalState::GlobalConfigDoc {
        selected_section: ss_mut,
        outline_scroll: os_mut,
        scroll: s_mut,
        max_scroll: ms_mut,
        ..
    } = &mut app.modal
    {
        *ss_mut = clamped_sec;
        *os_mut = next_outline_scroll;
        *s_mut = clamped_scroll_out.min(u16::MAX as usize) as u16;
        *ms_mut = max_s_out.min(u16::MAX as usize) as u16;
    }

    render_action_dialog_footer(
        frame,
        app,
        bot_sep_rect,
        foot_rect,
        "点击左侧大纲直达 · ←/→ 切章节 · E 编辑",
        "[ 编辑 ]",
        "[ 刷新 ]",
    );
}

fn skill_category_accent(cat: SkillCategory, theme: Theme) -> Color {
    match cat {
        SkillCategory::Builtin => theme.accent_brand,
        SkillCategory::ThirdParty => theme.accent_green,
        SkillCategory::Workspace => theme.accent_amber,
    }
}

fn skill_category_location_hint(cat: SkillCategory, skills_dir: &std::path::Path) -> String {
    match cat {
        SkillCategory::Builtin => "~/.gemini/antigravity-cli/builtin/skills".to_string(),
        SkillCategory::ThirdParty => shorten_home_display_path(skills_dir),
        SkillCategory::Workspace => "当前工作区 .agents/skills".to_string(),
    }
}

fn append_skill_entry_lines(
    sk: &CategorizedSkillEntry,
    cat_color: Color,
    content_w: usize,
    desc_w: usize,
    theme: Theme,
    lines: &mut Vec<Line<'static>>,
) {
    let bg = Style::default().bg(theme.bg_panel);
    let mut badge = String::new();
    if sk.is_symlink {
        if let Some(hint) = &sk.source_hint {
            badge = format!("  [链接: {hint}]");
        } else {
            badge = "  [软链]".to_string();
        }
    }
    let max_name_w = content_w.saturating_sub(4 + badge.width()).max(8);
    let name_disp = truncate_str(&sk.name, max_name_w);
    let mut title_spans = vec![
        Span::styled(
            "  · ",
            Style::default()
                .fg(cat_color)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            name_disp,
            Style::default()
                .fg(theme.fg_primary)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !badge.is_empty() {
        title_spans.push(Span::styled(
            badge,
            Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
        ));
    }
    lines.push(Line::from(title_spans));

    for dline in wrap_plain_width(&sk.description, desc_w)
        .into_iter()
        .take(2)
    {
        lines.push(Line::from(vec![
            Span::styled("    ", bg),
            Span::styled(
                dline,
                Style::default().fg(theme.fg_secondary).bg(theme.bg_panel),
            ),
        ]));
    }
}

fn build_skills_group_lines(
    entries: &[CategorizedSkillEntry],
    group: &SkillRepoGroup,
    skills_dir: &std::path::Path,
    content_w: usize,
    theme: Theme,
) -> Vec<Line<'static>> {
    let cat_color = skill_category_accent(group.category, theme);
    let matching: Vec<&CategorizedSkillEntry> = entries
        .iter()
        .filter(|e| {
            e.category == group.category
                && group.repo_key.as_ref().is_none_or(|rk| &e.repo_group == rk)
        })
        .collect();

    let head_title = format!("── {} ({} 项) ", group.label, matching.len());
    let loc_hint = skill_category_location_hint(group.category, skills_dir);
    let remain_w = content_w.saturating_sub(head_title.width() + 1);
    let shown_loc = truncate_str(&loc_hint, remain_w);
    let mut lines = vec![Line::from(vec![
        Span::styled(
            head_title,
            Style::default()
                .fg(cat_color)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            shown_loc,
            Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
        ),
    ])];

    let desc_w = content_w.saturating_sub(4).max(12);
    for sk in matching {
        append_skill_entry_lines(sk, cat_color, content_w, desc_w, theme, &mut lines);
    }
    lines
}

fn build_skills_catalog_lines(
    entries: &[CategorizedSkillEntry],
    active_tab: SkillsFilterTab,
    skills_dir: &std::path::Path,
    content_w: usize,
    theme: Theme,
) -> Vec<Line<'static>> {
    let bg = Style::default().bg(theme.bg_panel);
    let categories: Vec<SkillCategory> = match active_tab {
        SkillsFilterTab::All => {
            let has_ws = entries
                .iter()
                .any(|e| e.category == SkillCategory::Workspace);
            if has_ws {
                vec![
                    SkillCategory::Builtin,
                    SkillCategory::ThirdParty,
                    SkillCategory::Workspace,
                ]
            } else {
                vec![SkillCategory::Builtin, SkillCategory::ThirdParty]
            }
        }
        SkillsFilterTab::Builtin => vec![SkillCategory::Builtin],
        SkillsFilterTab::ThirdParty => vec![SkillCategory::ThirdParty],
        SkillsFilterTab::Workspace => vec![SkillCategory::Workspace],
    };

    if active_tab == SkillsFilterTab::All && entries.is_empty() {
        return vec![
            Line::default(),
            Line::from(Span::styled(
                "  暂未发现已安装技能",
                Style::default()
                    .fg(theme.fg_primary)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(
                    "  可将技能目录放入 {}，点击右下角「打开文件夹」即可直达。",
                    shorten_home_display_path(skills_dir)
                ),
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            )),
        ];
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let desc_w = content_w.saturating_sub(4).max(12);

    for (sec_idx, cat) in categories.iter().copied().enumerate() {
        let group: Vec<&CategorizedSkillEntry> =
            entries.iter().filter(|e| e.category == cat).collect();
        if active_tab == SkillsFilterTab::All && group.is_empty() {
            continue;
        }
        if sec_idx > 0 && !lines.is_empty() {
            lines.push(Line::from(Span::styled("", bg)));
        }

        let cat_color = skill_category_accent(cat, theme);
        let head_title = format!("── {} ({} 项) ", cat.title(), group.len());
        let loc_hint = skill_category_location_hint(cat, skills_dir);
        let remain_w = content_w.saturating_sub(head_title.width() + 1);
        let shown_loc = truncate_str(&loc_hint, remain_w);
        lines.push(Line::from(vec![
            Span::styled(
                head_title,
                Style::default()
                    .fg(cat_color)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                shown_loc,
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            ),
        ]));

        if group.is_empty() {
            lines.push(Line::from(Span::styled(
                truncate_str(
                    &format!("  当前分类暂无技能（目录：{}）", loc_hint),
                    content_w,
                ),
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            )));
            continue;
        }

        for sk in group {
            append_skill_entry_lines(sk, cat_color, content_w, desc_w, theme, &mut lines);
        }
    }

    lines
}

fn render_skills_filter_tab_bar(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    active_tab: SkillsFilterTab,
    counts: [usize; 4],
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = area.x;
    for (idx, tab) in SkillsFilterTab::ALL.iter().copied().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" ", row_bg));
            cur_x = cur_x.saturating_add(1);
        }
        let is_active = tab == active_tab;
        let label = format!("{} {}({})", idx + 1, tab.title(), counts[idx]);
        let lw = (label.width() + 2) as u16;
        if cur_x + lw <= area.right() {
            app.hits.skills_tab_btns.push((
                Rect {
                    x: cur_x,
                    y: area.y,
                    width: lw,
                    height: 1,
                },
                tab,
            ));
        }
        cur_x = cur_x.saturating_add(lw);
        if is_active {
            spans.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "[",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                label,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                "]",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
        }
    }
    let used_w: usize = spans.iter().map(|s| s.content.width()).sum();
    let pad = (area.width as usize).saturating_sub(used_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), row_bg));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_skills_catalog_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
    let ModalState::SkillsCatalog {
        skills_dir,
        entries,
        active_tab,
        selected_group,
        group_scroll,
        scroll,
        ..
    } = app.modal.clone()
    else {
        return;
    };

    let w = 108u16.min(full_area.width.saturating_sub(4)).max(50);
    let h = 30u16.min(full_area.height.saturating_sub(4)).max(14);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, " 技能列表 ");
    app.hits.center_modal_area = Some(area);

    if inner.width < 16 || inner.height < 6 {
        return;
    }

    let tab_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let bot_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    let builtin_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Builtin)
        .count();
    let third_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::ThirdParty)
        .count();
    let ws_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Workspace)
        .count();
    render_skills_filter_tab_bar(
        frame,
        app,
        tab_rect,
        active_tab,
        [entries.len(), builtin_n, third_n, ws_n],
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_sep_rect,
    );

    let groups = compute_skill_repo_groups(&entries, active_tab);
    let clamped_group = if groups.is_empty() {
        0
    } else {
        selected_group.min(groups.len() - 1)
    };
    let two_pane = matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::ThirdParty
    ) && !groups.is_empty()
        && body_rect.width >= 54
        && body_rect.height >= 4;

    let (next_group_scroll, max_s_out, clamped_scroll_out) = if two_pane {
        let left_w = (body_rect.width / 3).clamp(26, 36);
        let left_pane = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: left_w,
            height: body_rect.height,
        };
        let sep_pane = Rect {
            x: body_rect.x + left_w + 1,
            y: body_rect.y,
            width: 1,
            height: body_rect.height,
        };
        let right_pane = Rect {
            x: sep_pane.x + 2,
            y: body_rect.y,
            width: body_rect.width.saturating_sub(left_w + 3),
            height: body_rect.height,
        };
        app.hits.modal_left_pane_rect = Some(left_pane);
        app.hits.modal_right_pane_rect = Some(right_pane);

        let sep_lines: Vec<Line<'static>> = (0..sep_pane.height)
            .map(|_| {
                Line::from(Span::styled(
                    "│",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(sep_lines), sep_pane);

        let list_h = left_pane.height.saturating_sub(1) as usize;
        let mut g_scroll = group_scroll as usize;
        if clamped_group < g_scroll {
            g_scroll = clamped_group;
        } else if list_h > 0 && clamped_group >= g_scroll + list_h {
            g_scroll = clamped_group + 1 - list_h;
        }
        g_scroll = g_scroll.min(groups.len().saturating_sub(list_h.max(1)));

        let mut left_lines: Vec<Line<'static>> = Vec::with_capacity(left_pane.height as usize);
        left_lines.push(Line::from(Span::styled(
            pad_or_truncate("来源仓库 / 分类", left_w as usize),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )));
        let end_g = (g_scroll + list_h).min(groups.len());
        for (offset, grp) in groups[g_scroll..end_g].iter().enumerate() {
            let g_idx = g_scroll + offset;
            let is_sel = g_idx == clamped_group;
            let cnt_str = format!(" ({})", grp.count);
            let marker = if is_sel { "· " } else { "  " };
            let name_budget = (left_w as usize)
                .saturating_sub(marker.width() + cnt_str.width())
                .max(6);
            let label_shown = truncate_str(&grp.label, name_budget);
            let gap = (left_w as usize)
                .saturating_sub(marker.width() + label_shown.width() + cnt_str.width());
            let row_txt = format!("{marker}{label_shown}{}{cnt_str}", " ".repeat(gap));
            let cat_color = skill_category_accent(grp.category, app.theme);
            let st = if is_sel {
                Style::default()
                    .fg(cat_color)
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            left_lines.push(Line::from(Span::styled(row_txt, st)));
            app.hits.modal_left_rows.push((
                Rect {
                    x: left_pane.x,
                    y: left_pane.y + 1 + offset as u16,
                    width: left_pane.width,
                    height: 1,
                },
                g_idx,
            ));
        }
        frame.render_widget(
            Paragraph::new(left_lines).style(Style::default().bg(app.theme.bg_panel)),
            left_pane,
        );

        let sel_group = &groups[clamped_group];
        let mut lines = build_skills_group_lines(
            &entries,
            sel_group,
            &skills_dir,
            right_pane.width.max(16) as usize,
            app.theme,
        );
        let has_sb = lines.len() > right_pane.height as usize
            && right_pane.height > 0
            && right_pane.width > 16;
        let content_w = if has_sb {
            right_pane.width.saturating_sub(1).max(16)
        } else {
            right_pane.width
        };
        if has_sb {
            lines = build_skills_group_lines(
                &entries,
                sel_group,
                &skills_dir,
                content_w as usize,
                app.theme,
            );
        }
        let max_s = lines.len().saturating_sub(right_pane.height as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + right_pane.height as usize).min(lines.len());
        let slice_rect = Rect {
            x: right_pane.x,
            y: right_pane.y,
            width: content_w,
            height: right_pane.height,
        };
        frame.render_widget(
            Paragraph::new(lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, right_pane, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (g_scroll.min(u16::MAX as usize) as u16, max_s, clamped)
    } else {
        app.hits.modal_right_pane_rect = Some(body_rect);
        let mut lines = build_skills_catalog_lines(
            &entries,
            active_tab,
            &skills_dir,
            inner.width.max(16) as usize,
            app.theme,
        );
        let has_sb = lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
        let content_w = if has_sb {
            inner.width.saturating_sub(1).max(16)
        } else {
            inner.width
        };
        if has_sb {
            lines = build_skills_catalog_lines(
                &entries,
                active_tab,
                &skills_dir,
                content_w as usize,
                app.theme,
            );
        }

        let max_s = lines.len().saturating_sub(body_h as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + body_h as usize).min(lines.len());
        let slice_rect = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: content_w,
            height: body_rect.height,
        };
        frame.render_widget(
            Paragraph::new(lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, body_rect, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (0u16, max_s, clamped)
    };

    if let ModalState::SkillsCatalog {
        selected_group: sg_mut,
        group_scroll: gs_mut,
        scroll: s_mut,
        max_scroll: ms_mut,
        ..
    } = &mut app.modal
    {
        *sg_mut = clamped_group;
        *gs_mut = next_group_scroll;
        *s_mut = clamped_scroll_out.min(u16::MAX as usize) as u16;
        *ms_mut = max_s_out.min(u16::MAX as usize) as u16;
    }

    render_action_dialog_footer(
        frame,
        app,
        bot_sep_rect,
        foot_rect,
        "点击左侧仓库筛选 · 1-4 切分类 · O 打开目录",
        "[ 打开文件夹 ]",
        "[ 刷新 ]",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_settings_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    tab: SettingsTab,
    font_cursor: usize,
    theme_cursor: usize,
    help_scroll: u16,
    catalog: &[crate::sessions::ModelFamilySpec],
    family_idx: usize,
    tier_indices: &[usize],
) {
    let w = 82u16.min(full_area.width.saturating_sub(4)).max(36);
    let desired_h = (catalog.len() as u16 + 12).max(18);
    let h = desired_h.min(full_area.height.saturating_sub(4)).max(10);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, " 设置 ");
    app.hits.center_modal_area = Some(area);

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let tab_bar_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_div_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    render_settings_tab_bar(frame, app, tab_bar_rect, tab);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_div_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_div_rect,
    );

    let foot_summary = match tab {
        SettingsTab::Font => {
            render_settings_font_tab(frame, app, body_rect, font_cursor);
            let font_label = FONT_OPTIONS
                .get(app.font_option_index())
                .map(|o| o.label)
                .unwrap_or("霞鹜文楷等宽");
            format!(
                "当前：{font_label} · {}pt · ←/→ 或拖动滑块调字号",
                app.ui_settings.font_size
            )
        }
        SettingsTab::Theme => {
            render_settings_theme_tab(frame, app, body_rect, theme_cursor);
            let preset = app.ui_settings.theme_preset;
            format!("当前：{} · ↑/↓ 或点击切换", preset.name())
        }
        SettingsTab::Help => {
            render_settings_help_tab(frame, app, body_rect, help_scroll);
            format!(
                "窗口: {}×{} · ↑/↓/滚轮 翻页 · Space 开关 Tip",
                app.window_dims.columns, app.window_dims.lines
            )
        }
        SettingsTab::Model => {
            render_settings_model_tab(frame, app, body_rect, catalog, family_idx, tier_indices);
            if let Some(sel_spec) = catalog.get(family_idx) {
                if sel_spec.family.eq_ignore_ascii_case("Orchestrator") {
                    format!(
                        "规划：{} ｜ 执行：{}",
                        app.orchestrator_config.planner, app.orchestrator_config.executor
                    )
                } else {
                    let sel_t_idx = tier_indices.get(family_idx).copied().unwrap_or(0);
                    let composed = sel_spec.compose_name(sel_t_idx);
                    let desc = crate::sessions::tier_description(sel_spec.tier_label(sel_t_idx));
                    format!("当前：{composed} · {desc}")
                }
            } else {
                "↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认".to_string()
            }
        }
    };

    render_centered_dialog_footer(frame, app, sep_rect, foot_rect, &foot_summary);
}

fn render_settings_tab_bar(frame: &mut Frame, app: &mut App, area: Rect, active_tab: SettingsTab) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = area.x;
    for (idx, tab) in SettingsTab::ALL.iter().copied().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" ", row_bg));
            cur_x = cur_x.saturating_add(1);
        }
        let is_active = tab == active_tab;
        let label = format!("{} {}", idx + 1, tab.title());
        let lw = (label.width() + 2) as u16;
        if cur_x + lw <= area.right() {
            app.hits.settings_tab_btns.push((
                Rect {
                    x: cur_x,
                    y: area.y,
                    width: lw,
                    height: 1,
                },
                tab,
            ));
        }
        cur_x = cur_x.saturating_add(lw);
        if is_active {
            spans.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "[",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                label,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                "]",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
        }
    }

    let ver_str = app
        .agy_version
        .as_deref()
        .map(|v| format!("agy v{v} "))
        .unwrap_or_else(|| "agy ".to_string());
    let btn_str = if app.agy_update_in_flight {
        "[↻ 更新中]"
    } else {
        "[↻ 更新]"
    };
    let ver_w = ver_str.width();
    let btn_w = btn_str.width();
    let rem = area.right().saturating_sub(cur_x) as usize;
    let btn_style = Style::default()
        .fg(if app.agy_update_in_flight {
            app.theme.accent_amber
        } else {
            app.theme.accent_green
        })
        .bg(app.theme.bg_surface)
        .add_modifier(Modifier::BOLD);

    if rem > ver_w + btn_w {
        let gap = rem - ver_w - btn_w;
        spans.push(Span::styled(" ".repeat(gap), row_bg));
        spans.push(Span::styled(
            ver_str,
            Style::default()
                .fg(app.theme.fg_muted)
                .bg(app.theme.bg_panel),
        ));
        let btn_x = area.right().saturating_sub(btn_w as u16);
        app.hits.settings_update_agy_btn = Some(Rect {
            x: btn_x,
            y: area.y,
            width: btn_w as u16,
            height: 1,
        });
        spans.push(Span::styled(btn_str, btn_style));
    } else if rem > btn_w {
        let gap = rem - btn_w;
        spans.push(Span::styled(" ".repeat(gap), row_bg));
        let btn_x = area.right().saturating_sub(btn_w as u16);
        app.hits.settings_update_agy_btn = Some(Rect {
            x: btn_x,
            y: area.y,
            width: btn_w as u16,
            height: 1,
        });
        spans.push(Span::styled(btn_str, btn_style));
    } else if cur_x < area.right() {
        spans.push(Span::styled(" ".repeat(rem), row_bg));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_settings_font_tab(frame: &mut Frame, app: &mut App, body: Rect, font_cursor: usize) {
    if body.height == 0 || body.width < 12 {
        return;
    }
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(body.height as usize);
    let active_font_idx = app.font_option_index();

    // Row 0..: Single active font row (only Chinese name, no English family or description)
    let name_col = (body.width as usize).saturating_sub(2);
    for (idx, opt) in FONT_OPTIONS.iter().enumerate() {
        if lines.len() >= body.height as usize {
            break;
        }
        let row_y = body.y + lines.len() as u16;
        let is_cursor = idx == font_cursor;
        let is_active = idx == active_font_idx;
        let marker = if is_cursor {
            "▸ "
        } else if is_active {
            "* "
        } else {
            "  "
        };
        let row_st = if is_cursor {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(app.theme.bg_highlight)
                .add_modifier(Modifier::BOLD)
        } else if is_active {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
        };
        app.hits.settings_font_rows.push((
            Rect {
                x: body.x,
                y: row_y,
                width: body.width,
                height: 1,
            },
            idx,
        ));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(marker, row_st),
                Span::styled(pad_or_truncate(opt.label, name_col), row_st),
            ]),
            body.width as usize,
        ));
    }

    let cur_idx = FONT_SIZE_OPTIONS
        .iter()
        .position(|&s| s == app.ui_settings.font_size)
        .unwrap_or(1);
    let cur_sz = FONT_SIZE_OPTIONS[cur_idx];
    let min_sz = FONT_SIZE_OPTIONS.first().copied().unwrap_or(9);
    let max_sz = FONT_SIZE_OPTIONS.last().copied().unwrap_or(14);

    if body.height >= lines.len() as u16 + 3 {
        lines.push(Line::from(Span::styled("", row_bg)));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(
                    "字号大小：",
                    Style::default()
                        .fg(app.theme.fg_secondary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{cur_sz}pt"),
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            body.width as usize,
        ));
    }

    let left_lbl = format!(" {:>2}pt ", min_sz);
    let right_lbl = format!(" {:>2}pt ", max_sz);
    let left_w = left_lbl.width() as u16;
    let right_w = right_lbl.width() as u16;
    let thumb_w = 6usize;
    let track_x = body.x.saturating_add(left_w);
    let track_w = body
        .width
        .saturating_sub(left_w + right_w)
        .clamp(thumb_w as u16 + 4, 56);
    let stops = FONT_SIZE_OPTIONS.len();
    let max_travel = (track_w as usize).saturating_sub(thumb_w);
    let left_pad = if stops > 1 {
        (cur_idx * max_travel + (stops - 1) / 2) / (stops - 1)
    } else {
        0
    };
    let right_pad = max_travel.saturating_sub(left_pad);

    let thumb_text_st = Style::default()
        .fg(app.theme.fg_bold)
        .bg(app.theme.bg_highlight)
        .add_modifier(Modifier::BOLD);
    let bound_st = Style::default()
        .fg(app.theme.fg_secondary)
        .bg(app.theme.bg_panel);
    let filled_rail_st = Style::default()
        .fg(app.theme.accent_brand)
        .bg(app.theme.bg_panel)
        .add_modifier(Modifier::BOLD);
    let unfilled_rail_st = Style::default()
        .fg(app.theme.border_dim)
        .bg(app.theme.bg_panel);

    let slider_y = body.y.saturating_add(lines.len() as u16);
    if body.bottom() > slider_y && body.width >= left_w + right_w + thumb_w as u16 {
        let filled = "━".repeat(left_pad);
        let unfilled = "─".repeat(right_pad);
        let thumb_lbl = format!("{:^6}", format!("{cur_sz}pt"));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(left_lbl, bound_st),
                Span::styled(filled, filled_rail_st),
                Span::styled(thumb_lbl, thumb_text_st),
                Span::styled(unfilled, unfilled_rail_st),
                Span::styled(right_lbl, bound_st),
            ]),
            body.width as usize,
        ));
        app.hits.settings_font_slider_track = Some(Rect {
            x: track_x,
            y: slider_y,
            width: track_w,
            height: 1,
        });
        for (i, &sz) in FONT_SIZE_OPTIONS.iter().enumerate() {
            let x0 = track_x + ((i as u16) * track_w) / (stops as u16);
            let x1 = track_x + (((i + 1) as u16) * track_w) / (stops as u16);
            if x1 > x0 {
                app.hits.settings_font_size_pills.push((
                    Rect {
                        x: x0,
                        y: slider_y,
                        width: x1 - x0,
                        height: 1,
                    },
                    sz,
                ));
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), body);
}

fn render_settings_theme_tab(frame: &mut Frame, app: &mut App, body: Rect, theme_cursor: usize) {
    if body.height == 0 || body.width < 12 {
        return;
    }
    let active_idx = app.ui_settings.theme_preset.index();
    let max_rows = (body.height as usize).min(ThemePreset::ALL.len());
    let scroll_start = if max_rows > 0 && theme_cursor >= max_rows {
        theme_cursor + 1 - max_rows
    } else {
        0
    };
    let name_col = (body.width as usize).saturating_sub(2);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(max_rows);

    for (vis_idx, (idx, preset)) in ThemePreset::ALL
        .iter()
        .copied()
        .enumerate()
        .skip(scroll_start)
        .take(max_rows)
        .enumerate()
    {
        let row_y = body.y + vis_idx as u16;
        let is_cursor = idx == theme_cursor;
        let is_active = idx == active_idx;
        let marker = if is_cursor {
            "▸ "
        } else if is_active {
            "* "
        } else {
            "  "
        };
        let row_bg_cur = if is_cursor {
            app.theme.bg_highlight
        } else {
            app.theme.bg_panel
        };
        let name_st = if is_cursor {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(row_bg_cur)
                .add_modifier(Modifier::BOLD)
        } else if is_active {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(row_bg_cur)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(app.theme.fg_primary).bg(row_bg_cur)
        };

        app.hits.settings_theme_rows.push((
            Rect {
                x: body.x,
                y: row_y,
                width: body.width,
                height: 1,
            },
            idx,
        ));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(marker, name_st),
                Span::styled(pad_or_truncate(preset.name(), name_col), name_st),
            ]),
            body.width as usize,
        ));
    }

    frame.render_widget(Paragraph::new(lines), body);
}

fn render_settings_help_tab(frame: &mut Frame, app: &mut App, body: Rect, help_scroll: u16) {
    if body.height < 3 || body.width < 12 {
        return;
    }
    let tip_row = Rect {
        x: body.x,
        y: body.y,
        width: body.width,
        height: 1,
    };
    let div_row = Rect {
        x: body.x,
        y: body.y + 1,
        width: body.width,
        height: 1,
    };
    let help_rect = Rect {
        x: body.x,
        y: body.y + 2,
        width: body.width,
        height: body.height.saturating_sub(2),
    };

    let enabled = app.ui_settings.show_help_tips;
    let toggle_pill = if enabled {
        "[✓ 已开启]"
    } else {
        "[  已关闭]"
    };
    let tip_line = clip_line_to_width(
        &Line::from(vec![
            Span::styled(
                "等待生成时显示思考摘要（点此处或按 Space 切换）： ",
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(
                toggle_pill,
                Style::default()
                    .fg(if enabled {
                        app.theme.bg_base
                    } else {
                        app.theme.fg_muted
                    })
                    .bg(if enabled {
                        app.theme.accent_green
                    } else {
                        app.theme.bg_surface
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        tip_row.width as usize,
    );
    frame.render_widget(Paragraph::new(tip_line), tip_row);
    app.hits.settings_help_tips_toggle = Some(tip_row);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(div_row.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        div_row,
    );

    let all_lines = help_modal_lines(app.theme);
    let total = all_lines.len();
    let vis = help_rect.height as usize;
    let max_s = total.saturating_sub(vis.max(1)) as u16;
    let clamped_scroll = help_scroll.min(max_s);
    if let ModalState::Settings {
        help_scroll: st, ..
    } = &mut app.modal
    {
        *st = clamped_scroll;
    }

    let has_sb = total > vis && vis > 0 && help_rect.width > 12;
    let text_w = if has_sb {
        help_rect.width.saturating_sub(1)
    } else {
        help_rect.width
    } as usize;

    let start = clamped_scroll as usize;
    let end = (start + vis).min(total);
    let visible_lines: Vec<Line<'static>> = all_lines[start..end]
        .iter()
        .map(|line| clip_line_to_width(line, text_w))
        .collect();
    let text_rect = Rect {
        x: help_rect.x,
        y: help_rect.y,
        width: text_w as u16,
        height: help_rect.height,
    };
    frame.render_widget(Paragraph::new(visible_lines), text_rect);

    if has_sb {
        let sb_area = Rect {
            x: help_rect.right().saturating_sub(1),
            y: help_rect.y,
            width: 1,
            height: help_rect.height,
        };
        let mut sb_state = ScrollbarState::new(max_s as usize + 1).position(start);
        let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(Style::default().fg(app.theme.border_dim))
            .thumb_symbol("┃")
            .thumb_style(Style::default().fg(app.theme.accent_brand));
        frame.render_stateful_widget(sb, sb_area, &mut sb_state);
    }
}

fn render_settings_model_tab(
    frame: &mut Frame,
    app: &mut App,
    body: Rect,
    catalog: &[crate::sessions::ModelFamilySpec],
    family_idx: usize,
    tier_indices: &[usize],
) {
    if body.height < 2 || body.width < 12 {
        return;
    }
    let hint_rect = Rect {
        x: body.x,
        y: body.y,
        width: body.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_str(
                "▸ 切换模型与挡位 ( ↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认 )",
                body.width as usize,
            ),
            Style::default()
                .fg(app.theme.accent_amber)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )),
        hint_rect,
    );

    let orch_selected = catalog
        .get(family_idx)
        .is_some_and(|s| s.family.eq_ignore_ascii_case("Orchestrator"));
    let show_orch_panel = orch_selected && body.height >= 6;
    let orch_panel_h: u16 = if show_orch_panel { 3 } else { 0 };
    let list_avail_h = body.height.saturating_sub(1 + orch_panel_h);
    let list_h = (catalog.len() as u16).min(list_avail_h);
    let list_rect = Rect {
        x: body.x,
        y: body.y + 1,
        width: body.width,
        height: list_h,
    };
    app.hits.model_family_rows_inner = Some(Rect {
        x: body.x,
        y: list_rect.y,
        width: body.width,
        height: list_rect.height,
    });
    let vis_count = list_h as usize;
    let scroll_start = if vis_count > 0 && family_idx >= vis_count {
        family_idx + 1 - vis_count
    } else {
        0
    };
    app.hits.model_family_scroll = scroll_start;

    let (active_fam, active_tier_opt) = crate::sessions::split_model_and_tier(&app.model_name);
    let fam_col_w = 26usize
        .min((body.width as usize).saturating_sub(12))
        .max(12);
    let row_bg_default = Style::default().bg(app.theme.bg_panel);

    let mut rendered_rows: Vec<Line<'static>> = Vec::with_capacity(vis_count);
    for (vis_idx, (f_idx, spec)) in catalog
        .iter()
        .enumerate()
        .skip(scroll_start)
        .take(vis_count)
        .enumerate()
    {
        let row_y = list_rect.y + vis_idx as u16;
        let is_selected_row = f_idx == family_idx;
        let is_active_family = spec.family == active_fam;
        let cur_t_idx = tier_indices.get(f_idx).copied().unwrap_or(0);

        let marker = if is_selected_row {
            "▸ "
        } else if is_active_family {
            "* "
        } else {
            "  "
        };

        let fam_display = pad_or_truncate(&spec.family, fam_col_w.saturating_sub(2));
        let fam_style = if is_selected_row {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(app.theme.bg_highlight)
                .add_modifier(Modifier::BOLD)
        } else if is_active_family {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
        };

        let mut spans: Vec<Span<'static>> = vec![
            Span::styled(marker, fam_style),
            Span::styled(fam_display, fam_style),
            Span::styled(" ", row_bg_default),
        ];
        let mut cur_x = list_rect.x + (fam_col_w as u16) + 1;

        if spec.has_multi_tiers {
            for (t_idx, tier) in spec.tiers.iter().enumerate() {
                if t_idx > 0 {
                    spans.push(Span::styled(" ", row_bg_default));
                    cur_x = cur_x.saturating_add(1);
                }
                let is_picked_tier = t_idx == cur_t_idx;
                let is_live_combo = is_active_family && active_tier_opt == Some(tier.as_str());

                let (pill_txt, pill_style) = if is_selected_row && is_picked_tier {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.bg_base)
                            .bg(app.theme.accent_brand)
                            .add_modifier(Modifier::BOLD),
                    )
                } else if is_selected_row {
                    (
                        format!(" {tier} "),
                        Style::default()
                            .fg(app.theme.fg_secondary)
                            .bg(app.theme.bg_surface),
                    )
                } else if is_live_combo {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.accent_green)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    )
                } else if is_picked_tier {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.fg_muted)
                            .bg(app.theme.bg_panel),
                    )
                } else {
                    (
                        format!(" {tier} "),
                        Style::default()
                            .fg(app.theme.border_dim)
                            .bg(app.theme.bg_panel),
                    )
                };

                let pw = pill_txt.width() as u16;
                if cur_x + pw <= list_rect.right() {
                    app.hits.model_tier_pills.push((
                        Rect {
                            x: cur_x,
                            y: row_y,
                            width: pw,
                            height: 1,
                        },
                        f_idx,
                        t_idx,
                    ));
                }
                cur_x = cur_x.saturating_add(pw);
                spans.push(Span::styled(pill_txt, pill_style));
            }
        } else {
            let fixed_label = format!("{} (固定单挡)", spec.tier_label(0));
            let fw = fixed_label.width() as u16;
            let st = if is_selected_row {
                Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel)
            };
            cur_x = cur_x.saturating_add(fw);
            spans.push(Span::styled(fixed_label, st));
        }

        if cur_x < list_rect.right() {
            let rem = (list_rect.right() - cur_x) as usize;
            spans.push(Span::styled(" ".repeat(rem), row_bg_default));
        }

        rendered_rows.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(rendered_rows), list_rect);

    if show_orch_panel {
        let panel_y = list_rect.bottom();
        let panel_rect = Rect {
            x: body.x,
            y: panel_y,
            width: body.width,
            height: body.bottom().saturating_sub(panel_y).min(3),
        };
        if panel_rect.height >= 3 && panel_rect.width >= 30 {
            let mut orch_lines: Vec<Line<'static>> = Vec::with_capacity(3);
            let div_title = " 编排挡位 (点击模型或挡位即刻生效) ";
            let div_w = div_title.width();
            let rem_dashes = (panel_rect.width as usize).saturating_sub(div_w + 2);
            orch_lines.push(Line::from(vec![
                Span::styled(
                    "──",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ),
                Span::styled(
                    truncate_str(div_title, panel_rect.width.saturating_sub(2) as usize),
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "─".repeat(rem_dashes),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ),
            ]));

            let render_role_line = |role_label: &str,
                                    active_full: &str,
                                    row_y: u16,
                                    prev_slot: &mut Option<Rect>,
                                    next_slot: &mut Option<Rect>,
                                    pills_out: &mut Vec<(Rect, String)>|
             -> Line<'static> {
                let (cur_fam, cur_tier_opt) = crate::sessions::split_model_and_tier(active_full);
                let matched_spec = catalog
                    .iter()
                    .find(|s| s.family.eq_ignore_ascii_case(cur_fam));
                let tiers: Vec<String> = matched_spec
                    .map(|s| s.tiers.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| vec!["Low".into(), "Medium".into(), "High".into()]);

                let mut spans: Vec<Span<'static>> = Vec::new();
                let mut cx = panel_rect.x;
                let prefix = format!(" {role_label} ");
                spans.push(Span::styled(
                    prefix.clone(),
                    Style::default()
                        .fg(app.theme.fg_secondary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ));
                cx = cx.saturating_add(prefix.width() as u16);

                let arrow_st = Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_surface)
                    .add_modifier(Modifier::BOLD);
                let prev_lbl = " ◂ ";
                let prev_w = prev_lbl.width() as u16;
                *prev_slot = Some(Rect {
                    x: cx,
                    y: row_y,
                    width: prev_w,
                    height: 1,
                });
                spans.push(Span::styled(prev_lbl, arrow_st));
                cx = cx.saturating_add(prev_w);

                let fam_box_w = 19usize
                    .min((panel_rect.width as usize).saturating_sub(38))
                    .max(12);
                let fam_txt = format!(" {} ", pad_or_truncate(cur_fam, fam_box_w));
                let fam_w = fam_txt.width() as u16;
                spans.push(Span::styled(
                    fam_txt,
                    Style::default()
                        .fg(app.theme.fg_primary)
                        .bg(app.theme.bg_highlight)
                        .add_modifier(Modifier::BOLD),
                ));
                cx = cx.saturating_add(fam_w);

                let next_lbl = " ▸ ";
                let next_w = next_lbl.width() as u16;
                *next_slot = Some(Rect {
                    x: cx,
                    y: row_y,
                    width: next_w,
                    height: 1,
                });
                spans.push(Span::styled(next_lbl, arrow_st));
                cx = cx.saturating_add(next_w);

                spans.push(Span::styled("  ", row_bg_default));
                cx = cx.saturating_add(2);

                for (ti, tier) in tiers.iter().enumerate() {
                    if ti > 0 {
                        spans.push(Span::styled(" ", row_bg_default));
                        cx = cx.saturating_add(1);
                    }
                    let is_active_tier = cur_tier_opt.is_some_and(|t| t.eq_ignore_ascii_case(tier));
                    let (pill_txt, pill_st) = if is_active_tier {
                        (
                            format!("[{tier}]"),
                            Style::default()
                                .fg(app.theme.bg_base)
                                .bg(app.theme.accent_brand)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        (
                            format!(" {tier} "),
                            Style::default()
                                .fg(app.theme.fg_secondary)
                                .bg(app.theme.bg_surface),
                        )
                    };
                    let pw = pill_txt.width() as u16;
                    if cx + pw <= panel_rect.right() {
                        pills_out.push((
                            Rect {
                                x: cx,
                                y: row_y,
                                width: pw,
                                height: 1,
                            },
                            format!("{cur_fam} ({tier})"),
                        ));
                        spans.push(Span::styled(pill_txt, pill_st));
                        cx = cx.saturating_add(pw);
                    }
                }
                if cx < panel_rect.right() {
                    spans.push(Span::styled(
                        " ".repeat((panel_rect.right() - cx) as usize),
                        row_bg_default,
                    ));
                }
                Line::from(spans)
            };

            let planner_full = app.orchestrator_config.planner.clone();
            let executor_full = app.orchestrator_config.executor.clone();
            let mut p_prev = None;
            let mut p_next = None;
            let mut p_pills = Vec::new();
            let mut e_prev = None;
            let mut e_next = None;
            let mut e_pills = Vec::new();

            orch_lines.push(render_role_line(
                "规划",
                &planner_full,
                panel_rect.y + 1,
                &mut p_prev,
                &mut p_next,
                &mut p_pills,
            ));
            orch_lines.push(render_role_line(
                "执行",
                &executor_full,
                panel_rect.y + 2,
                &mut e_prev,
                &mut e_next,
                &mut e_pills,
            ));

            app.hits.orch_planner_prev_btn = p_prev;
            app.hits.orch_planner_next_btn = p_next;
            app.hits.orch_planner_tier_pills = p_pills;
            app.hits.orch_executor_prev_btn = e_prev;
            app.hits.orch_executor_next_btn = e_next;
            app.hits.orch_executor_tier_pills = e_pills;

            frame.render_widget(Paragraph::new(orch_lines), panel_rect);
        }
    }
}

fn help_modal_lines(theme: Theme) -> Vec<Line<'static>> {
    let sec = |title: &str| {
        Line::from(Span::styled(
            format!("▸ {title}"),
            Style::default()
                .fg(theme.accent_brand)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ))
    };
    let row = |key: &str, desc: &str| {
        Line::from(vec![
            Span::styled(
                format!("  {}", pad_or_truncate(key, 20)),
                Style::default()
                    .fg(theme.accent_amber)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(theme.bg_panel)),
            Span::styled(
                desc.to_string(),
                Style::default().fg(theme.fg_primary).bg(theme.bg_panel),
            ),
        ])
    };
    let blank = || Line::from(Span::styled("", Style::default().bg(theme.bg_panel)));

    vec![
        sec("窗口尺寸与全局控制"),
        row(
            "Ctrl + ← / →",
            "收缩或加宽窗口 (±6 列，同鼠标拖边框实时缩放)",
        ),
        row(
            "Ctrl + ↑ / ↓",
            "减小或增加窗口高度 (±3 行，同鼠标拖边框实时缩放)",
        ),
        row("Ctrl + Alt + 方向键", "整体平移终端窗口位置（松手不越界）"),
        row(
            "鼠标拖拽窗口边缘",
            "系统四边/四角自由拉伸，下次按上次尺寸启动",
        ),
        row(
            "\u{F013} / F1",
            "打开统一设置面板（字体 / Claude 主题 / Help / 模型）",
        ),
        row(
            "/update / [↻ 更新]",
            "在线更新底层 agy CLI 并自动同步新模型（设置内按 u）",
        ),
        row(
            "[ \u{F05AD} ] / Esc",
            "关闭当前弹窗，或在主界面弹出确认退出框",
        ),
        row("F5", "立即刷新工作区会话与产物变更状态"),
        row("Ctrl+C", "复制已选中对话文本或当前输入框内容（不退出程序）"),
        blank(),
        sec("对话输入、模型与查看"),
        row("Enter", "发送消息（支持真实 agy 对话续写）"),
        row("Shift+Enter / ^J", "输入框插入换行（亦支持 Alt+Enter）"),
        row(
            "方向键 / 鼠标左键",
            "输入框内四向移动光标，鼠标点哪光标停哪",
        ),
        row("Insert 键", "切换输入框光标：插入模式(▁) / 改写覆盖模式(█)"),
        row(
            "@ / 输入框 [ + ]",
            "引用工作区文件，或点击 [ + ] 弹窗选择并上传本地文件",
        ),
        row(
            "Ctrl+O / F3 / 点模型",
            "直接定位到设置面板的「模型切换」子页",
        ),
        row("Ctrl+P / 点模式胶囊", "切换 Auto / Plan 执行模式"),
        row("Ctrl+T", "展开或折叠模型思考过程"),
        row("Ctrl+X / [停止 ^X]", "中断当前回答并把原提问放回输入框"),
        row(
            "鼠标拖选 / [⧉ ]",
            "拖选对话自动复制，或点日期旁 [⧉ ] / [复制代码]",
        ),
        row("PageUp / PageDown", "上下滚动对话内容（亦支持鼠标滚轮）"),
        blank(),
        sec("左侧工作区与会话树"),
        row("左键工作区 / F4", "折叠或展开对应工作区下的会话列表"),
        row(
            "右键工作区标题",
            "新增会话 / 打开对应目录 / 打开终端 / 添加工作区",
        ),
        row("Alt + ↑ / ↓ 或左键", "上下或点击切换当前会话与详情"),
        row("Alt + PgUp / PgDn", "快速跳转上一或下一工作区"),
        row("右键会话 / F2 / ^D", "重命名(F2) / 📌 置顶 / 删除(^D)"),
        row(
            "Ctrl+F / [🔍] [+] [\u{F0232}] [\u{F0236}]",
            "搜索 / 新增工作区 / 会话筛选 / 一键折叠展开工作区",
        ),
        row(
            "/todo 内容",
            "切换 TODO / 汇率 标签；添加待办（左键打勾、右键删除）",
        ),
        row(
            "/ 指令与技能补全",
            "输入 / 实时匹配本地指令、AGY 指令与已安装技能",
        ),
        blank(),
        sec("右侧面板与顶部入口"),
        row(
            "右上角 Token统计",
            "4 标签切换：GitHub 热力图 / 当前 / 今日 / 总计与模型消耗",
        ),
        row(
            "点击 对话大纲 / 改动与产物",
            "在右侧下方标签面板间快速切换大纲定位与产物变更列表",
        ),
        row(
            "左键 / 右键 改动产物",
            "左键直接打开，产物右键可重命名或打开所在目录",
        ),
        row(
            "[ MCP ] 按钮",
            "顶部栏右侧入口，打开 MCP 服务管理弹窗（预留）",
        ),
    ]
}

pub(super) fn clip_line_to_width(line: &Line<'static>, max_w: usize) -> Line<'static> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in &line.spans {
        if used >= max_w {
            break;
        }
        let rem = max_w - used;
        let sw = span.content.width();
        if sw <= rem {
            out.push(span.clone());
            used += sw;
        } else {
            let cut = truncate_str(&span.content, rem);
            out.push(Span::styled(cut, span.style));
            break;
        }
    }
    Line::from(out)
}

/// Renders a flat (shadow-free) rounded context menu anchored near `(anchor_x, anchor_y)`.
#[allow(clippy::too_many_arguments)]
fn render_flat_context_menu(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    title: &str,
    title_color: Color,
    anchor: (u16, u16),
    width_bounds: (u16, u16),
    entries: &[(&str, bool)],
    selected: usize,
) {
    let title_w = title.width() + 4;
    let max_item_w = entries
        .iter()
        .map(|(lbl, _)| lbl.width() + 4)
        .max()
        .unwrap_or(16);
    let w = (title_w.max(max_item_w) as u16)
        .clamp(width_bounds.0, width_bounds.1)
        .min(full_area.width.saturating_sub(2));
    let h = (entries.len() as u16 + 2)
        .max(3)
        .min(full_area.height.saturating_sub(2));

    let x = anchor
        .0
        .min(full_area.right().saturating_sub(w))
        .max(full_area.x);
    let y = anchor
        .1
        .min(full_area.bottom().saturating_sub(h))
        .max(full_area.y);
    let area = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    prepare_overlay_area(frame.buffer_mut(), area, app.theme.bg_panel);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(title_color)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    app.hits.context_menu_area = Some(area);
    app.hits.context_menu_items_inner = Some(Rect {
        x: area.x.saturating_add(1),
        y: inner.y,
        width: area.width.saturating_sub(2),
        height: inner.height,
    });

    let rows: Vec<Line<'static>> = entries
        .iter()
        .enumerate()
        .map(|(idx, (lbl, is_danger))| {
            let is_sel = idx == selected;
            let st = if is_sel {
                Style::default()
                    .fg(if *is_danger {
                        app.theme.accent_red
                    } else {
                        app.theme.accent_brand
                    })
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else if *is_danger {
                Style::default()
                    .fg(app.theme.accent_red)
                    .bg(app.theme.bg_panel)
            } else {
                Style::default()
                    .fg(app.theme.fg_primary)
                    .bg(app.theme.bg_panel)
            };
            Line::from(Span::styled(
                pad_or_truncate(&format!(" {lbl}"), inner.width as usize),
                st,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
}

struct TextInputModalSpec<'a> {
    width: u16,
    title: &'a str,
    title_color: Color,
    hint: &'a str,
    confirm_label: &'a str,
    confirm_color: Color,
}

fn render_text_input_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    blink_on: bool,
    spec: TextInputModalSpec<'_>,
    input: &InputBuffer,
    error: Option<&str>,
) {
    let area = centered_rect(spec.width, 8, full_area);
    begin_frosted_modal_box(
        frame.buffer_mut(),
        &mut app.hits,
        full_area,
        area,
        app.theme,
    );

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            spec.title,
            Style::default()
                .fg(spec.title_color)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let field_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_dim))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_base));
    let field_inner = field_block.inner(rows[0]);
    frame.render_widget(field_block, rows[0]);

    let mut spans = vec![Span::styled(
        input.text.clone(),
        Style::default().fg(app.theme.fg_primary),
    )];
    if blink_on && input.char_cursor >= input.text.chars().count() {
        spans.push(Span::styled(
            "▁",
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), field_inner);

    if field_inner.width > 1 && field_inner.height >= 1 {
        let cx = field_inner
            .x
            .saturating_add(input.cursor_display_width() as u16)
            .min(field_inner.right().saturating_sub(1));
        frame.set_cursor_position((cx, field_inner.y));
    }

    if rows.len() > 1 && rows[1].height >= 1 {
        let msg_line = if let Some(err) = error {
            Line::from(Span::styled(
                truncate_str(err, rows[1].width as usize),
                Style::default().fg(app.theme.accent_red),
            ))
        } else {
            Line::from(Span::styled(
                truncate_str(spec.hint, rows[1].width as usize),
                Style::default().fg(app.theme.fg_muted),
            ))
        };
        frame.render_widget(Paragraph::new(msg_line), rows[1]);
    }

    if rows.len() > 2 && rows[2].height >= 1 {
        render_modal_buttons(
            frame,
            app,
            rows[2],
            spec.confirm_label,
            spec.confirm_color,
            " [Esc 取消] ",
        );
    }
}

pub(super) fn begin_frosted_modal_box(
    buf: &mut Buffer,
    hits: &mut crate::app::HitZones,
    full_area: Rect,
    area: Rect,
    theme: Theme,
) {
    render_frosted_backdrop(buf, full_area, theme);
    prepare_overlay_area(buf, area, theme.bg_panel);
    hits.active_frosted_modal_rect = Some(area);
}

/// Applies a full-screen frosted dark-glass scrim ("模糊面板") over `full_area` so the underlying
/// 3-column UI visibly recedes into a soft, low-contrast muted layer when a centered modal opens.
pub(super) fn render_frosted_backdrop(buf: &mut Buffer, full_area: Rect, theme: Theme) {
    let scrim_bg = theme.scrim_rgb;
    let scrim_fg = theme.scrim_fg_rgb;
    let bg_alpha = if theme.is_light { 70 } else { 82 };
    let fg_alpha = if theme.is_light { 68 } else { 78 };
    let x_start = full_area.x.max(buf.area.x);
    let y_start = full_area.y.max(buf.area.y);
    let x_end = full_area.right().min(buf.area.right());
    let y_end = full_area.bottom().min(buf.area.bottom());

    for y in y_start..y_end {
        for x in x_start..x_end {
            let cell = &mut buf[(x, y)];
            let orig_bg = color_to_rgb(cell.bg, theme.bg_base);
            let orig_fg = color_to_rgb(cell.fg, theme.fg_secondary);
            cell.set_bg(blend_rgb(orig_bg, scrim_bg, bg_alpha));
            cell.set_fg(blend_rgb(orig_fg, scrim_fg, fg_alpha));
            cell.modifier.remove(
                Modifier::BOLD
                    | Modifier::UNDERLINED
                    | Modifier::SLOW_BLINK
                    | Modifier::RAPID_BLINK
                    | Modifier::REVERSED,
            );
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

/// Prepares `area` for an opaque popup/menu (strictly flat, no drop shadow) while preventing
/// 2-column CJK characters on the underlying layer from straddling `area.x` or `area.right()`.
pub(super) fn prepare_overlay_area(buf: &mut Buffer, area: Rect, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let y_start = area.y.max(buf.area.y);
    let y_end = area.bottom().min(buf.area.bottom());
    let x_start = area.x.max(buf.area.x);
    let x_end = area.right().min(buf.area.right());

    for y in y_start..y_end {
        // 1. If a 2-column CJK glyph started at `area.x - 1`, its right half sat at `area.x`.
        //    Neutralize `area.x - 1` to a 1-column space so `Buffer::diff` never skips `area.x`!
        if x_start > buf.area.x {
            let left_x = x_start - 1;
            if buf[(left_x, y)].symbol().width() > 1 {
                let st = buf[(left_x, y)].style();
                buf[(left_x, y)].reset();
                buf[(left_x, y)].set_style(st);
                buf[(left_x, y)].set_symbol(" ");
            }
        }

        // 2. If a 2-column CJK glyph started at `area.right() - 1`, its trailing half sat at `area.right()`.
        //    Clear `area.right()` AND nudge 1 LSB of `fg` on that space cell so Ratatui's `Buffer::diff`
        //    is guaranteed to emit `" "` at `area.right()` and wipe any orphaned half-glyph in the terminal!
        if x_end > buf.area.x && x_end < buf.area.right() {
            let last_in = x_end - 1;
            if buf[(last_in, y)].symbol().width() > 1 {
                let mut st = buf[(x_end, y)].style();
                let (r, g, b) = color_to_rgb(st.fg.unwrap_or(Color::Reset), bg);
                st.fg = Some(Color::Rgb(r ^ 1, g, b));
                buf[(x_end, y)].reset();
                buf[(x_end, y)].set_style(st);
                buf[(x_end, y)].set_symbol(" ");
            }
        }

        // 3. Fill every cell inside `area` with an opaque 1-column space.
        for x in x_start..x_end {
            let cell = &mut buf[(x, y)];
            cell.reset();
            cell.set_symbol(" ");
            cell.set_bg(bg);
        }
    }
}

fn render_modal_buttons(
    frame: &mut Frame,
    app: &mut App,
    row: Rect,
    confirm_label: &str,
    confirm_fg: Color,
    cancel_label: &str,
) {
    let cw = confirm_label.width() as u16;
    let xw = cancel_label.width() as u16;
    let line = Line::from(vec![
        Span::styled(
            confirm_label,
            Style::default()
                .fg(confirm_fg)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   ", Style::default().bg(app.theme.bg_panel)),
        Span::styled(
            cancel_label,
            Style::default()
                .fg(app.theme.fg_secondary)
                .bg(app.theme.bg_panel),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), row);

    if row.width >= cw {
        app.hits.modal_confirm_btn = Some(Rect {
            x: row.x,
            y: row.y,
            width: cw,
            height: 1,
        });
    }
    if row.width >= cw + 3 + xw {
        app.hits.modal_cancel_btn = Some(Rect {
            x: row.x + cw + 3,
            y: row.y,
            width: xw,
            height: 1,
        });
    }
}
