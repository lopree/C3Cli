# Phase 1 详细需求与技术规格说明书：安全护栏、漏洞清零、原子泛型存储与规则代码化

- **所属蓝图**：[2026-12-06_master_refactoring_blueprint.md](./2026-12-06_master_refactoring_blueprint.md)（五阶段重构 · **阶段 1 / 5**）
- **文档日期**：2026-12-06
- **目标读者**：全新启动、无本会话历史上下文的独立开发会话
- **目标仓库**：`/mnt/mydata/RustProjects/RatatuiAntiCli`

---

## 一、阶段定位与严格红线（先读！）

### 1.1 本阶段目标
在不改变任何既有 UI 外观、快捷键、鼠标交互和 102 项现有测试行为的前提下，完成 **6 项高优先级工程加固**：
1. 修复 `~/.gemini/config/hooks.json` 静默覆盖数据丢失与路径转义漏洞；
2. 修复 `ChatRenderCache` 下标碰撞导致跨会话串台漏洞；
3. 落地全仓唯一原子文件写入原语 `atomic_write_bytes` 与表驱动泛型 `JsonStore`，消灭 10 处非原子写盘、固定 `.tmp` 竞态与大量重复读写样板；
4. 将同会话并发 `ask_question` 从「覆盖取消」升级为 `VecDeque` FIFO 队列；
5. 加固子进程生命周期（Linux `PR_SET_PDEATHSIG` + POSIX 信号优雅退出 + 外部命令超时保护）；
6. 将 4 类散文规范转化为每次 `cargo test` 必跑的自动化架构 Lint 守卫测试，补齐 CI 门禁，清理过期死文档并修正腐化文档。

### 1.2 严禁越界红线（留给 Phase 2~5）
为了保证本阶段 Diff 聚焦、风险可控、零行为回归，**严禁在本阶段执行以下改动**：
- **不要**改造 `src/main.rs` 的事件循环为 Dirty-Flag 或改动渲染帧率逻辑（留给 Phase 2）；
- **不要**改动 `Paragraph` 视口虚拟化或 `aged_paper` LUT（留给 Phase 2）；
- **不要**合并 `ModalState` 23 个变体或重写 `HitZones`（留给 Phase 3）；
- **不要**拆分 `src/ui.rs`、`src/app.rs`、`src/sessions.rs` 为多子目录模块（留给 Phase 3~4）；
- **不要**在 `Cargo.toml` 中随意引入大型第三方依赖（尤其 `PR_SET_PDEATHSIG` 与信号标志可通过极简 `extern "C"` 实现，保持零新增外部 crate）。

---

## 二、6 项具体开发任务与精确规格

### 任务 1.1：修复 `hooks.json` 静默清空漏洞与路径安全（`src/sessions.rs:5281-5327`）

- **现状问题**：
  - `ensure_ask_question_hook_in_path` 中 `serde_json::from_str(...).unwrap_or_default()` 在原文件存在格式错误/注释/尾逗号或非 Object 根节点时，会返回空 `Map` 并直接覆盖写盘，**永久抹掉用户原有的全部全局 Hooks**。
  - `format!("{} --ask-hook-bridge", exe_path.display())` 未对含空格路径做 Shell 安全转义。
  - `ensure_ask_question_hook_registered` 在测试或开发态构建路径下若写入临时 `target/debug/...`，清理 `target` 后会导致全局 `agy` 每次触发钩子报错。
- **修改规格**：
  1. 读取 `hooks_path` 时显式区分错误类型：
     - `Err(e) if e.kind() == io::ErrorKind::NotFound` → 初始化空 `serde_json::Map::new()`；
     - 其他 I/O 错误 → 直接返回 `Err(e)`，绝不覆写；
     - `Ok(raw)` → 去除可选 UTF-8 BOM（`raw.trim_start_matches('\u{FEFF}')`）；若剩余为空白则初始化空 `Map`；否则调用 `serde_json::from_str::<serde_json::Value>(trimmed)`，若解析失败或非 `Value::Object(map)`，**立即返回 `Err(io::Error::new(io::ErrorKind::InvalidData, ...))`，绝不触碰原文件**。
  2. 新增 POSIX 单引号路径转义辅助函数（例如 `shell_quote_posix_path(path: &Path) -> String`）：若路径含空白或 Shell 元字符（如空格、`'`、`"`、`$`、`(`、`)`、`\` 等），用单引号包裹并将内部 `'` 替换为 `'\''`；纯安全字符路径可保持无引号或统一安全格式（确保兼容既有 `command` 检查或同步更新相关单测）。
  3. 在 `ensure_ask_question_hook_registered()` 中：
     - 若当前进程可执行路径处于 `target/debug/deps` 或 `cfg!(test)`，直接 `return Ok(())` 不写入全局 `hooks.json`；
     - 若处于开发态路径（如包含 `/target/debug/` 或 `/target/release/`）且正式安装路径 `~/.local/share/ratatui-anticli/ratatui-anticli` 存在可执行文件，优先注册正式安装路径（避免 `cargo clean` 破坏全局 `agy`）。
  4. 写入 `hooks_path` 改用任务 1.3 的 `atomic_write_bytes`（消灭固定 `hooks.json.tmp` 竞态）。

---

### 任务 1.2：修复对话渲染缓存 `ChatRenderCache` 下标碰撞漏洞（`src/app.rs:1737`、`src/ui.rs:2296-2312`）

- **现状问题**：
  - `ChatRenderCache.key` 当前绑定 `(app.selected_session, app.messages.len(), app.show_thinking, inner.width, theme_idx, truecolor)`。
  - 使用数组下标 `selected_session: usize` 而非真实 `session_id`，且不包含消息内容长度/大纲自定义标签/私密模式状态，高度依赖散落在 `app.rs` 20 多处的手工 `self.chat_cache.key = None`，漏写即串台。
- **修改规格**：
  1. 在 `src/app.rs` 定义强类型结构 `ChatCacheKey`（`#[derive(Debug, Clone, PartialEq, Eq)]`）：
     ```rust
     #[derive(Debug, Clone, PartialEq, Eq)]
     pub struct ChatCacheKey {
         pub session_id: String,
         pub chat_revision: u64,
         pub message_count: usize,
         pub last_msg_len: usize,
         pub last_thinking_len: usize,
         pub outline_override_count: usize,
         pub is_private: bool,
         pub show_thinking: bool,
         pub width: u16,
         pub theme_index: usize,
         pub truecolor: bool,
     }
     ```
  2. `ChatRenderCache.key` 类型改为 `Option<ChatCacheKey>`。
  3. 在 `App` 新增字段 `pub chat_revision: u64`（初始 `0`）及辅助方法：
     ```rust
     pub fn invalidate_chat_cache(&mut self) {
         self.chat_revision = self.chat_revision.wrapping_add(1);
         self.chat_cache.key = None;
     }
     ```
     将 `src/app.rs` 中原有 `self.chat_cache.key = None;` 统一替换为 `self.invalidate_chat_cache();`（或在变更消息、自定义大纲标签、私密模式处调用）。
  4. 在 `src/ui.rs` `render_chat` 中构造 `ChatCacheKey` 时，从 `app.active_session()` 提取真实 `session_id`、`is_private`、当前会话自定义大纲条数（或哈希）、`app.messages.last()` 的 `content.len()` 与 `thinking.as_deref().map_or(0, str::len)`。即使外部未手动调用失效函数，跨会话切换、增删重排、流式追加或私密切换也会自动失效重建，彻底根除串台。

---

### 任务 1.3：全仓唯一原子写入原语 + 泛型 `JsonStore` 收口（`src/sessions.rs`、`src/ui.rs`、`src/app.rs`）

- **现状问题**：
  - `src/sessions.rs` 有 **10 处非原子 `fs::write(path, ...)`**（断电/强杀直接留下 0 字节损坏配置），另有 **10 处共享固定 `.with_extension("json.tmp")`** 存在并发竞态。
  - 14 套配置文件（`ui_settings.json`、`ratatui_*.json`、`settings.json` 等）重复手写大量 `load_*` / `save_*` / `_in_dir` 样板代码。
- **修改规格**：
  1. 在 `src/sessions.rs` 实现全仓唯一原子写入函数并导出：
     ```rust
     pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()>
     ```
     - 若 `path.parent()` 存在且非空，先 `fs::create_dir_all(parent)?`；
     - 使用进程 `std::process::id()` + 全局 `AtomicU64` 递增序列生成同目录唯一临时文件名（例如 `.<file_name>.tmp.<pid>.<seq>`），确保永不与并发线程/实例冲突；
     - `OpenOptions::new().write(true).create_new(true).open(&tmp)` → `write_all(bytes)` → `sync_data()` → `fs::rename(&tmp, path)`；
     - 写入/同步/重命名任意步骤失败时执行 `let _ = fs::remove_file(&tmp)`，不残留临时垃圾文件。
  2. 在 `src/sessions.rs` 引入紧凑泛型 JSON 存储辅助层：
     - `pub(crate) fn load_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T`
     - `pub(crate) fn load_json_opt<T: DeserializeOwned>(path: &Path) -> Option<T>`
     - `pub(crate) fn save_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()>`（使用 `serde_json::to_string_pretty` + `\n` 后调 `atomic_write_bytes`）
     - `pub(crate) fn save_json_compact_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()>`（如需紧凑格式如缓存/IPC）
  3. **全仓替换所有生产代码直接 `fs::write`**：
     - 将 `src/sessions.rs` 全部 JSON/文本/pbtxt/脚本持久化函数统一迁至 `save_json_atomic` / `atomic_write_bytes`（包括 `save_pinned_session_ids`、`save_collapsed_workspaces`、`save_archive_store`、`save_session_models`、`save_private_mode`、`save_window_dimensions`、`save_last_session_id`、`save_ui_settings`、`save_today_todos`、`save_fx_rates_cache`、`save_custom_session_titles_in_dir`、`save_custom_outline_labels_to_path`、`save_orchestrator_config_to_path`、`save_default_model`、模板文件、pbtxt 标题、配额/模型缓存等）；
     - 将 `src/ui.rs:8373`（`sync_host_modal_mask`）与 `src/app.rs:9017`（宿主窗口动作写入）同样迁至 `crate::sessions::atomic_write_bytes`，消灭所有非原子写与固定 `.tmp`；
     - 保持全部既有 `pub fn load_*` / `save_*` 对外签名与落盘 JSON Schema 100% 向后兼容；
     - 顺手清理废弃的 `progress-companion` 无效遗留代码（注意：**保留**侧栏对 `ratatui-anticli-companion` 与 `ratatui-anticli-btw` 历史工作区目录的过滤，避免旧本地数据污染侧栏）。

---

### 任务 1.4：同会话多子智能体并发 `ask_question` FIFO 队列化（`src/app.rs:1872, 6990-7275`）

- **现状问题**：
  - `App.pending_agent_questions` 为 `HashMap<String, PendingAgentQuestion>`。当同一会话下的两个并行子智能体同时发起 `ask_question` 时，`src/app.rs:7059-7066` 会强行 `remove` 并发送 `cancelled: true` 顶掉用户正在作答的第一个问题！
- **修改规格**：
  1. 将 `pending_agent_questions` 改为 `HashMap<String, VecDeque<PendingAgentQuestion>>`（在 `src/app.rs` 引入 `std::collections::VecDeque`）。
  2. 收到新的 `AskBridgeRequest` 时：
     - 不再取消已有挂起问题，改为 `entry(matched_sid.clone()).or_default().push_back(pq)`；
     - 若当前查看的是该会话且 `matches!(self.modal, ModalState::None)`，打开 `ModalState::AgentQuestion { session_key: matched_sid }` 展示队首（`front()`）问题；若该弹窗已打开，保持当前正在答的队首问题不被打断（可选在弹窗标题或提示中展示队列余量，如 `(+1 待答)`）。
  3. 队首读取/修改操作（`pending_question_for` / `pending_question_mut` / 选项切换 / 自定义输入）一律操作队列 `front()` / `front_mut()`；`has_pending_question_for_session` 检查队列非空。
  4. 用户提交回答或按 `Esc` 跳过当前问题时：
     - `pop_front()` 并发送响应；
     - 若该会话队列已空，从 Map 中移除该 key 并关闭弹窗（`ModalState::None`）；
     - 若该会话队列**仍有后续挂起问题**，保持 `ModalState::AgentQuestion { session_key }` 立即展示下一条队首问题！
  5. 当 `cancel_pending_question_for_session(session_id)` 被调用（如删除会话、停止整轮回复 `Ctrl+X`）或退出客户端时，取出整个 `VecDeque` 遍历将所有挂起请求回复 `cancelled: true`。
  6. 若某会话 `session_id` 重映射（如临时占位 ID 绑定为真实 `conversation_id`，见 `src/app.rs:3900`），将整个 `VecDeque` 完整迁移合并至目标 `target_id`（不丢失已有队列元素）。

---

### 任务 1.5：子进程生命周期安全（`PR_SET_PDEATHSIG` + 信号优雅退出 + 命令超时保护）

1. **Linux 子进程父死自杀保护（`PR_SET_PDEATHSIG`，零新增 crate）**：
   - 在 `src/sessions.rs` 的 `PersistentAgyWorker::spawn`（`src/sessions.rs:2968-3017`）与 `/btw` 子进程启动处（`src/sessions.rs:4853`），增加 `#[cfg(target_os = "linux")]` 辅助函数 `attach_linux_parent_death_signal(cmd: &mut Command)`：
     - 在 `spawn` 前读取 `parent_pid = std::process::id()`；
     - 通过 `std::os::unix::process::CommandExt::pre_exec` 在子进程中调用 `prctl(PR_SET_PDEATHSIG /* 1 */, SIGTERM /* 15 */, 0, 0, 0)`，并紧接着校验 `getppid() as u32 != parent_pid`（若父进程在 `fork` 到 `prctl` 间隙已死，立即 `raise(SIGTERM)` 或 `_exit(1)` 消除竞态）。
     - 使用标准 `unsafe extern "C"` 声明 `prctl` / `getppid` / `kill`（不需要在 `Cargo.toml` 加依赖）。
2. **POSIX 信号优雅退出（`src/main.rs`）**：
   - 注册轻量全局 `static TERMINATE_REQUESTED: AtomicBool = AtomicBool::new(false);`，在 `#[cfg(unix)]` 的 `run_tui` 入口前为 `SIGHUP (1)`、`SIGINT (2)`、`SIGTERM (15)` 安装极简 async-signal-safe 处理器（仅执行 `TERMINATE_REQUESTED.store(true, Ordering::Relaxed)`）。
   - 在 `run_tui` 主循环每次迭代开头检查 `if TERMINATE_REQUESTED.load(Ordering::Relaxed) { app.should_quit = true; break; }`，确保退出循环后完整执行 `app.cancel_all_active_turns()` / `shutdown_all_persistent_agy_workers()`、`TerminalGuard` Drop 与 `AskQuestionBridgeServer` Drop（清理 Unix Socket 与全部常驻 `agy` 进程和锁文件）。
3. **外部阻塞命令统一超时保护（`src/sessions.rs`）**：
   - 实现 `pub(crate) fn run_command_output_with_timeout(cmd: &mut Command, timeout: Duration) -> io::Result<std::process::Output>`：
     - 配置 `stdin(Stdio::null())`、`stdout(Stdio::piped())`、`stderr(Stdio::piped())`，启动后台线程并发读取 `stdout` 与 `stderr`（防止管道缓冲区满死锁），主调用线程轮询 `child.try_wait()`（步进 10~20ms）直至完成或超过 `timeout`；
     - 超时则立即 `child.kill()` + `child.wait()` 回收僵尸进程并返回 `io::Error::new(ErrorKind::TimedOut, ...)`。
   - 应用到：
     - `detect_agy_version_with_bin`（超时 `5s`）；
     - `fetch_agy_models_with_bin`（超时 `15s`）；
     - `collect_right_panel_files_with_cli_dir` 中的 `git status` 与 `git diff --numstat`（超时 `3s`）。

---

### 任务 1.6：将散文约束代码化为自动化 Lint 单测 + 补齐 CI + 清理死文档

#### 1.6.1 新增 4 项自动化架构守卫单测（随 `cargo test` 每次必跑）
建议集中放在 `src/main.rs`（或专用 `#[cfg(test)]` 区块）中，均 100% Hermetic：
1. **`lint_no_unpadded_ambiguous_glyphs_in_brackets`**：
   - 扫描 `src/` 下所有 `.rs` 文件生产代码段（`#[cfg(test)]` 之前，忽略纯注释行），校验东亚歧义全宽符号 `['□', '⧉', '⇄', '↗', '▼', '▶', '◀', '■', '●', '◆']` 绝不以无尾空格形式紧贴右中括号（例如出现 `"□]"`、`"⧉]"`、`"⇄]"` 等直接 panic 报出精确文件路径与行号）；
   - 同时渲染一帧主界面及弹窗，核验渲染缓冲中不存在未补空格的 `[<歧义符号>]`。
2. **`lint_ui_copy_invariants_across_views`**：
   - 构造 Hermetic `App`，分别在左栏底部切换到 `汇率` 标签页（常规态 + 反转态）并渲染 160×42 帧：
     - 断言 `汇率` 面板内部正文行不包含任何 CJK 汉字（`'\u{4E00}'..='\u{9FFF}'`）；
     - 断言底部状态栏与输入框状态栏不包含大写 `"Token"` 子串。
3. **`lint_agy_protocol_invariants`**：
   - 读取 `src/sessions.rs` 生产代码段（`#[cfg(test)]` 之前，剥离 `//` 注释行）：
     - 断言生产代码不传 `"acp"` 给 `agy`（禁止 `agy acp`）；
     - 断言 `/btw` 命令构建逻辑包含 `"--dangerously-skip-permissions"`、`"plan"`，且不与 `"--disable-slash-commands"` 同时出现。
4. **`lint_no_raw_non_atomic_fs_write_in_prod`**：
   - 读取 `src/` 下所有 `.rs` 生产代码段（`#[cfg(test)]` 之前，忽略注释行）：
     - 断言除 `atomic_write_bytes` 函数实现体内部外，其余任何生产代码不得直接调用 `fs::write(` 或 `std::fs::write(`。

#### 1.6.2 补齐 `.github/workflows/ci.yml`
在现有 `Run Clippy` / `Run unit tests` / `Run smoke test` 基础上补充：
- `Run rustfmt check`: `cargo fmt --all -- --check`（同时对本仓执行一次 `cargo fmt --all` 保证首次即绿）
- `Run macos_shell self-test`: `python3 src/macos_shell.py --self-test`

#### 1.6.3 清理死文档、修正 `README.md` 与过渡期精简 `GEMINI.md`
1. **删除已合入的历史需求死文档**：
   - 删除 `docs/requirements/2026-12-06_sidebar_filter_and_chat_status.md`
   - 删除 `docs/requirements/2026-12-06_warm_pool_indicator_and_eviction.md`
   - 若 `docs/requirements/` 为空则移除空目录（**保留** `docs/refactoring/` 下的蓝图与本规格书）。
2. **修正 `README.md` 腐化描述**：
   - 第 11 行：`[  ]` 更新为无中括号的 `  `，并补充左侧会话筛选（`全部 / 正在工作 / 内存常驻 / 最近活跃`）与内存常驻图标说明；
   - 第 26 行：安装路径修正为与 `publish.sh` 一致的 `~/.local/share/ratatui-anticli/ratatui-anticli`（软链接入口 `~/.local/bin/antigravity`）。
3. **初步精简 `GEMINI.md`**：
   - 删去 `§6 近期已完成功能记录`（~4.5KB 历史流水账，已由 Git 历史和单测承载）；
   - 将 `§7 后续待办方向` 迁出至 `docs/ROADMAP.md`；
   - 在 `§4` 注明以上 4 类规范已由自动化 Lint 单测与 CI 强制门禁，保留过渡期（Phase 2~4）所需的精炼架构指引（极限消融裁剪在 Phase 5 双盲评测后执行）。

---

## 三、阶段 1 单元测试补充清单（100% Hermetic）

除既有 102 项单测须继续全绿外，本阶段必须新增覆盖以下全部场景的 Hermetic 单测（严禁读写 `~/.gemini` 或启动真实 `agy`）：
1. **`hooks.json` 安全测试**：
   - 损坏 JSON（含注释/截断）或非 Object 根节点（如 `[]`）→ `ensure_ask_question_hook_in_path` 返回 `Err`，且磁盘原文件内容**逐字节保持不变**；
   - 带 UTF-8 BOM 的合法 `hooks.json`（已有用户其他自定义 hook）→ 正确保留原有 hook 并追加 `ratatui-anticli-ask-question`；
   - 含空格的 `exe_path`（如 `/tmp/my dir/ratatui-anticli`）→ 生成安全引号转义命令字符串。
2. **`ChatRenderCache` 防串台测试**：
   - 两个不同 `session_id`、相同 `messages.len()`，即便未手动清空 `chat_cache.key`，替换/切换至同下标会话后也能自动命中缓存失效并渲染新会话内容；
   - 同一会话追加/修改最后一条消息文本长度或切换私密模式后，自动失效重建。
3. **原子写入与并发安全测试**：
   - 多线程并发调用 `atomic_write_bytes` 写同一目标文件路径，全部成功、无 `.tmp` 残留、最终文件内容合法完整；
   - 全部 `save_*` / `load_*` 在 `temp_dir()` 下往返一致。
4. **同会话并发 `ask_question` FIFO 测试**：
   - 同一 `session_id` 连续收到问题 Q1、Q2 时，Q1 **不被取消**且持续展示；
   - 提交 Q1 后收到 Q1 回答，弹窗无缝切至 Q2；提交 Q2 后收到 Q2 回答并关闭弹窗；
   - 触发 `cancel_pending_question_for_session` 时，队列中全部剩余问题均收到 `cancelled: true`。
5. **外部命令超时测试**：
   - 使用 mock 脚本模拟挂起进程（如 `sleep 5`）配合短超时（如 `100ms`），验证 `run_command_output_with_timeout` 在超时内返回 `ErrorKind::TimedOut` 并干净回收子进程。
6. **4 项架构 Lint 守卫测试**：全部通过。

---

## 四、最终验收与发布命令

全部实现与单测完成后，必须一次性跑通以下命令并确认零警告、零失败：

```bash
cargo fmt --all -- --check && cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```
