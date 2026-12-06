# Phase 4.5 详细需求与技术规格说明书：真·代码去重瘦身、消除双轨并存与 `RuntimePort` 编译期隔离

- **所属蓝图**：[2026-12-06_master_refactoring_blueprint.md](./2026-12-06_master_refactoring_blueprint.md)（路线 A 补课阶段 · 承接 Phase 1~4，位于 Phase 5 双盲消融之前）
- **文档日期**：2026-12-06
- **目标读者**：全新启动、无本会话历史上下文的独立开发会话
- **目标仓库**：`/mnt/mydata/RustProjects/RatatuiAntiCli`
- **当前基线（实测）**：
  - 全仓 Rust 代码 **47,690 行**（生产代码 **34,532 行** + 单测 **13,158 行**，共 **118 项**测试通过），相比重构前（生产 33,102 / 单测 11,450）反而净增了 `+3,138` 行。
  - 核心问题：Phase 3/4 完成了目录物理拆分，但大量保留了「新旧两套并存」与重复样板代码，尚未兑现蓝图的「去重瘦身」与「编译期 Hermetic 隔离」目标。

---

## 一、本阶段硬性量化出口门槛（验收硬指标，缺一不可）

本阶段**禁止「只搬家不删重」**，交付前必须同时满足以下 **6 条可机械核验的硬性指标**：

1. **生产代码净削减 ≥ 10,000 行**：全仓 Rust 生产代码从 `34,532` 行**净减至 ≤ 24,500 行**（鼓励进一步压至 `≤ 21,000` 行），且**功能、UI 外观、快捷键、鼠标交互 100% 无损保留**。
2. **测试样板净削减 ≥ 3,500 行且零丢用例**：通过全面迁用 `UiTestRig` DSL，将全仓测试代码从 `13,158` 行压薄至 **≤ 9,600 行**，同时 `cargo test` 通过用例数 **≥ 118 项**（不得通过删测试场景凑数，只能消除重复搭台样板）。
3. **`HitZones` 彻底消灭新旧双轨并存**：删除 `HitZones::rebuild_registry()` 与全部已被 `UiHitAction` 覆盖的 32+ 冗余按钮 `Option<Rect>` 字段；渲染层直接 `app.hits.register(layer, rect, action)` 一步到位，`HitZones` 剩余结构体字段数 **≤ 18 个**（仅保留 `registry: Vec<HitEntry>` 及非点击按钮类几何容器，如滚动区/选区/光标定位）。
4. **彻底消灭 `persist: bool` 参数穿透与 `live_backend` 散弹枪分支**：
   - 在 `src/state/` 中 **`persist: bool` 函数参数清零（0 处）**；
   - `App` 内部所有磁盘持久化与外部进程副作用统一经由 `RuntimePort`（生产实现 `LiveRuntime` vs 测试实现 `HermeticRuntime`）执行，且在 `#[cfg(test)]` 下编译期禁止构造 `LiveRuntime`（从类型系统根绝单测污染 `~/.gemini` 或拉起真实 `agy`）；
   - 新增自动化静态守卫单测 `lint_no_persist_bool_threading_in_state`，确保后续开发无法回退。
5. **弹窗/模态渲染与配置存储真正去重**：
   - `src/ui/modals.rs` 从 `3,855` 行**净减至 ≤ 2,000 行**；
   - `src/runtime/json_store.rs` 从 `822` 行（85 个薄包装函数）**净减至 ≤ 320 行**；
   - `src/state/controller.rs` 从 `1,446` 行**净减至 ≤ 850 行**。
6. **严禁越界触碰 Phase 5**：本阶段**不要**提前跑 A/B/C 双盲消融实验，也不要在未消融前大删 `GEMINI.md`（仅按需更新变动到的结构与测试数）。

---

## 二、5 项核心瘦身与重构手术（精确到文件与符号）

### 手术 1：彻底清理 `HitZones` 双轨并存，重构 `controller.rs` 鼠标分发（预计净减 ~1,500~2,000 行）

- **现状诊断**：
  - [src/state/hit_registry.rs](file:///mnt/mydata/RustProjects/RatatuiAntiCli/src/state/hit_registry.rs#L58-L322) 中，`HitZones` 一边保留了旧的 40+ 个 `Option<Rect>` 字段，一边又在 `rebuild_registry()`（152 行）里把 32 个按钮字段复制到 `self.registry: Vec<HitEntry>`。
  - [src/state/controller.rs](file:///mnt/mydata/RustProjects/RatatuiAntiCli/src/state/controller.rs#L55-L810) 的 `handle_mouse_with_persistence` 长达 **756 行**，仍包含大量逐字段 `if rect_contains(...)` 瀑布流。
- **改造规格**：
  1. **渲染期直接注册**：所有 `src/ui/*.rs` 渲染可点击按钮/标签页/图标时，直接调用 `app.hits.register(HitLayer::..., rect, UiHitAction::...)`（将弹窗确认/取消/主次按钮、技能 Tab、设置 Tab、大纲行内编辑、`[×]` 清除、归档文件夹等可枚举点击动作一并纳入 `UiHitAction`）。
  2. **删除冗余字段与 `rebuild_registry()`**：
     - 从 `HitZones` 删除 `settings_btn`、`cli_btn`、`minimize_btn`、`maximize_btn`、`quit_btn`、`sidebar_search_btn`、`add_workspace_btn`、`sidebar_filter_btn`、`sidebar_filter_clear_btn`、`sidebar_filter_show_all_btn`、`toggle_all_workspaces_btn`、`sidebar_archive_add_folder_btn`、`right_outline_tab`、`right_files_tab`、`heatmap_prev_month_btn`、`heatmap_next_month_btn`、`fx_invert_btn`、`fx_refresh_btn`、`upload_file_btn`、`left_bottom_todo_tab`、`left_bottom_fx_tab`、`left_bottom_schedules_tab`、`top_config_rules_row`、`top_config_skills_row`、`top_config_mcp_row`、`top_config_about_me_row`、`model_btn`、`mode_btn`、`stop_turn_btn`、`btw_copy_btn`、`btw_expand_btn`、`btw_close_btn`、`token_stats_tab_btns` 等全部已由 `registry` 承载的字段；
     - 彻底删除 `rebuild_registry()`；
     - 提供紧凑查询方法 `pub fn rect_for(&self, action: UiHitAction) -> Option<Rect>`（供测试与需要反向定位浮层锚点的逻辑使用，如筛选下拉菜单锚定在 `rect_for(UiHitAction::OpenSidebarFilterMenu)`）。
  3. **收缩 `controller.rs`**：将 `handle_mouse`（756 行）和 `handle_key`（582 行）按「模态优先 → 面板滚轮/拖拽 → 统一 `hits.hit_test(x, y)` 派发」拆分成短小清晰的辅助函数，消除所有已被 `dispatch_ui_hit_action` 覆盖的死分支。

---

### 手术 2：引入 `RuntimePort` 抽象，编译期根除 `persist: bool` 与 `live_backend` 散弹枪分支（预计净减 ~1,200~1,800 行）

- **现状诊断**：
  - 当前 `src/state/` 与 `src/main.rs` 遍布 **141 处** `live_backend` / `persist: bool` 分支，`handle_mouse_with_persistence`、`handle_key_with_persistence`、`handle_slash_command(..., persist)`、`toggle_pin(..., persist)`、`delete_session(..., persist)` 等大量方法仅仅为了单测隔离被迫透传 `persist: bool`。
- **改造规格**：
  1. 在 `src/runtime/` 定义清晰的副作用门面 `pub trait RuntimePort`（或零虚分发开销的 `pub enum AppRuntime { Live, Hermetic }`，若需扩展自定义测试桩则用 `Box<dyn RuntimePort>` / `Arc<dyn RuntimePort>`）：
     - 统一收口：`save_json` / `persist_pinned` / `persist_archive` / `persist_private_mode` / `persist_window_dims` / `persist_ui_settings` / `persist_session_models` / `persist_todos` / `persist_outline_labels` / `persist_last_session`、`spawn_agy_turn`、`spawn_btw_turn`、`evict_worker`、`reap_idle_workers`、`sync_host_window`、`open_os_path`、`launch_cli` 等外部 I/O 出口；
     - **关键编译期隔离**：`LiveRuntime` 的构造器（以及 `App::new()`）标记为 `#[cfg(not(test))]`（或在 `#[cfg(test)]` 下 `App::new_live()` 不可见），单测唯一入口 `App::new_hermetic(...)` 强制绑定 `HermeticRuntime`（所有持久化调用为 no-op 或写入测试内存态，所有外部进程调用安全返回 stub，物理上不可能污染 `~/.gemini` 或拉起真实 `agy`）。
  2. **彻底删除全部 `persist: bool` 参数**：
     - `handle_mouse_with_persistence` → `handle_mouse(app, mouse)`
     - `handle_key_with_persistence` → `handle_key(app, key)`
     - `src/state/` 内所有方法的 `persist: bool` 参数全部移除，直接调用 `self.runtime.xxx(...)`。
  3. **新增架构 Lint 守卫**：在 `src/main.rs` 架构 Lint 区块新增 `lint_no_persist_bool_threading_in_state`，扫描 `src/state/**/*.rs` 生产代码，断言不包含 `persist: bool`。

---

### 手术 3：深度瘦身 `src/ui/modals.rs`（3,855 行 → ≤ 2,000 行）与重复 UI 渲染样板（预计净减 ~2,500~3,500 行）

- **现状诊断**：
  - `src/ui/modals.rs` 高达 **3,855 行**，存在大量重复的居中磨砂框计算、双栏分屏骨架、标签栏渲染、滚动条绘制与列表高亮逻辑：
    - `render_popup_menu`（221 行）与 `render_flat_context_menu`（105 行）双份菜单渲染器并存；
    - `render_global_config_doc_modal`（312 行）与 `render_skills_catalog_modal`（306 行）均为完全同构的「左导航/大纲 + 右可滚动正文 + 底部操作栏」双栏弹窗；
    - `render_settings_tab_bar`（110 行）与 `render_skills_filter_tab_bar`（67 行）及右栏/左栏 Tab 栏各自手写一套标签拼接、选中反白与宽度裁剪；
    - `render_modal`（519 行）、`render_settings_model_tab`（389 行）、`render_agent_question_modal`（382 行）内联大量重复样式与布局算术；
    - `src/ui/sidebar.rs`（`render_sidebar` 597 行）、`src/ui/chat.rs`（`build_pending_animation_lines` 368 行、`render_composer_status_line` 268 行）也存在明显可抽离的通用绘制原语。
- **改造规格**：
  1. **合并菜单渲染器**：彻底统一 `render_popup_menu` 与 `render_flat_context_menu` 为单一可复用浮层菜单组件（支持可选计数右对齐与分组分隔线）。
  2. **抽离通用居中磨砂弹窗骨架与双栏分屏组件**：
     - `render_centered_modal_shell(frame, app, full_area, width, height, title)`：统一处理磨砂背板、宿主圆角遮罩同步、边框、标题与内区返回；
     - `render_split_pane_modal(...)`：统一承接 `GlobalConfigDoc`（`规则`/`About Me`）与 `SkillsCatalog`（`技能`）的左列表 + 右滚动区 + 滚动条 + 底部按钮栏；
     - `render_pill_tab_bar(...)`：统一承接设置页、技能页等横向标签栏渲染并直接注册 `HitLayer::Modal` 点击动作；
     - `render_vertical_scrollbar(...)`：统一全仓（侧栏、大纲、TODO、Token 统计、`/btw` 抽屉、弹窗正文）散落的 6 套手写垂直滚动条计算与渲染。
  3. **拆解超长 UI 渲染函数**：消除 `modals.rs`、`sidebar.rs`、`chat.rs` 中重复的 `Span`/`Style` 构造与截断计算，复用 `src/text/mod.rs` 统一工具。

---

### 手术 4：表驱动压缩 `src/runtime/json_store.rs` 与 `src/runtime/` + `src/state/` 重复逻辑（预计净减 ~3,000~4,000 行）

- **现状诊断**：
  - [src/runtime/json_store.rs](file:///mnt/mydata/RustProjects/RatatuiAntiCli/src/runtime/json_store.rs) 包含 **85 个函数、822 行**，几乎每个 JSON 文件都手写了 `*_path` / `load_*_in_dir` / `load_*` / `save_*_in_dir` / `save_*` 五连薄包装；
  - `src/state/sidebar.rs`（2,453 行）、`src/state/turns.rs`（2,165 行）、`src/runtime/agy_pool.rs`（2,337 行）、`src/runtime/transcript_tail.rs`（1,861 行）、`src/runtime/workspace_scan.rs`（1,474 行）中存在大量重复的排序、过滤、路径拼接、JSON 解析字段提取、状态复位与旧兼容桥接代码；
  - `src/state/types.rs`（1,272 行）中斜杠命令元数据与冗余包装方法冗长（仅 `types.rs:759` 附近区域高达 514 行）。
- **改造规格**：
  1. **表驱动 `JsonStoreFile<T>`**（`src/runtime/json_store.rs` `822 行 → ≤ 320 行`）：
     - 定义统一的泛型文件描述符 `pub struct JsonStoreFile<T>`（携带 `filename: &'static str` 与 `compact: bool`），提供统一的 `load_in(&self, dir)`、`save_in(&self, dir, val)`、`load(&self)`、`save(&self, val)`；
     - 删除冗余的中间 `*_path` / `*_in_dir` 重复实现，仅保留上层真正调用的薄导出入口（或直接让调用方使用描述符常量，如 `PINNED_SESSIONS_STORE.save(&ids)`）。
  2. **消除 `state/` 与 `runtime/` 的结构重复**：
     - 合并 `sidebar.rs` 中树形视图与归档视图、以及 `select_prev_workspace` / `select_next_workspace` 等对称重复方法（参数化方向 `dir: isize`）；
     - 合并 `agy_pool.rs` 中重复的 `stream-json` 解析、进程关闭与重试逻辑；
     - 合并 `transcript_tail.rs` 中 `load_session_transcript_in_dir` 与 `extract_live_turn_activity_in_dir` 重复的 JSONL 步骤解析与工具描述逻辑（共享同一 `TranscriptStep` 解析器）；
     - 清理任何在 Phase 1~4 拆分过程中遗留的死函数、未使用 re-export、临时兼容层或重复常量。

---

### 手术 5：全面用 `UiTestRig` 压薄测试样板代码（`13,158` 行 → ≤ `9,600` 行，零删用例！）

- **现状诊断**：
  - `src/main.rs` 的 `#[cfg(test)]` 模块高达 **7,892 行**，`src/runtime/mod.rs` 的测试高达 **3,684 行**；Phase 4 新增了 `UiTestRig`，但旧的 100+ 项测试仍各自手写 30~80 行的 `App` 构造、`SessionItem` 拼装、`TestBackend::new(160, 42)`、`terminal.draw(...)`、`MouseEvent` 结构体、逐行 `read_row` 扫描循环。
- **改造规格**：
  1. 完善 `UiTestRig` 组合式测试固件（支持 `rig.with_sessions(&[("s1", "标题", "/ws/a"), ...])`、`rig.draw()`、`rig.click_action(UiHitAction::...)`、`rig.click_at(x, y)`、`rig.right_click_at(x, y)`、`rig.press_key(...)`、`rig.type_text(...)`、`rig.row_text(y)`、`rig.screen_text()`、`rig.assert_contains(...)`）。
  2. 将 `src/main.rs` 与 `src/runtime/mod.rs` 中的既有测试全面迁移到 `UiTestRig` 与紧凑夹具构造器（例如表驱动批量断言替代 6 份拷贝粘贴测试体）。
  3. **红线**：**绝不删除任何现有业务测试场景、边界断言或架构 Lint 测试**！重构后 `cargo test` 总用例数必须 **≥ 118 项**（含新增的 `lint_no_persist_bool_threading_in_state` 至少 **≥ 119 项**）。

---

## 三、验收清单与汇报格式要求

完成后必须一次性跑通以下命令并全部 0 警告、0 失败：

```bash
cargo fmt --all -- --check && cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```

并在交付汇报中贴出以下 **量化对比表**（实跑命令输出为准）：
1. **代码行数对比**：生产代码行数（目标 `34,532 → ≤ 24,500`）、测试代码行数（目标 `13,158 → ≤ 9,600`）、各关键文件（`ui/modals.rs`、`runtime/json_store.rs`、`state/controller.rs`、`state/hit_registry.rs`）前后行数；
2. **`HitZones` 字段数**（目标 `≤ 18`）与 `rebuild_registry` 删除确认；
3. **`src/state/` 中 `persist: bool` 出现次数**（目标 `0`）与 `lint_no_persist_bool_threading_in_state` 通过证明；
4. **`cargo test` 总通过用例数**（目标 `≥ 119` 项）。
