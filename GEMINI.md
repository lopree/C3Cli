# RatatuiAntiCli 开发规范与架构速查

> 本项目是 AntiGravity (`agy`) 的桌面端 Ratatui TUI 客户端，运行于 Linux Wayland GTK3/VTE 圆角宿主壳中。

## 1. 核心目录与模块职责
- `src/main.rs`：CLI 入口、Wayland 宿主壳拉起、信号守卫、Dirty-Flag 按需重绘事件循环与集成 UI 测试套件（含 `UiTestRig` 与架构 Lint 守卫）。
- `src/domain/`：纯领域模型与确定性计算（`session.rs`、`tokens.rs`、`models.rs`），零磁盘与外部进程 I/O。
- `src/state/`：客户端状态机与交互控制器（`mod.rs`、`types.rs`、`input.rs`、`hit_registry.rs`、`sidebar.rs`、`modals.rs`、`turns.rs`、`controller.rs`），包含 `App` 全局状态、统一弹窗/菜单状态机、声明式 Z-order `HitZones`、斜杠命令与 `on_tick` 事件总线。
- `src/runtime/`：副作用与外部运行时层（`mod.rs`、`port.rs` `RuntimePort` 副作用边界抽象、`json_store.rs` 表驱动泛型原子 `JsonStore<T>`、`sqlite_repo.rs`、`agy_pool.rs` 常驻进程池与 `/btw` 执行器、`transcript_tail.rs` 增量 Tailer 与 Token 账本、`ask_bridge.rs`、`host_ipc.rs` 双向 Unix Socket、`workspace_scan.rs`），在 `#[cfg(test)]` 下编译期 Hermetic 隔离 `~/.gemini`（禁止构造 `LiveRuntime`）。
- `src/ui/`：三栏布局渲染与磨砂弹窗层（`mod.rs`、`sidebar.rs`、`chat.rs` 视口虚拟化、`inspector.rs`、`modals.rs`、`aged_paper.rs` LUT 宣纸纹理）。
- `src/text/`：Extended Grapheme Cluster 安全的宽字符导航、截断与对齐工具。
- `src/markdown.rs`：CommonMark/GFM + CJK 友好排版与纯文本提取。
- `src/theme.rs`：8 套纯名主题配色（4×2 色块网格）与字体配置（默认跟随系统等宽字体 `"system"`，本机已安装且与系统字体不重复时可选 `霞鹜文楷等宽` / `LXGW WenKai Mono`）。
- `src/avatars.rs`：半块像素头像（`▀▄█`）渲染。
- `src/macos_shell.py`：Wayland GTK3/VTE 无边框圆角宿主壳与 Unix Socket IPC 弹窗圆角底板（同步发布至 `~/.gemini/antigravity-cli/ratatui_macos_shell.py`）。
- `publish.sh`：编译 release 并安装到 `~/.local/share/ratatui-anticli/ratatui-anticli`（入口 `~/.local/bin/antigravity`）。

## 2. 当前界面布局约定（160×42 基准）
- **顶部栏**：左侧 `AntiGravity` 品牌；右侧 `[ CLI ]  [ 󰖰 ] [ 󰖯 ]/[ 󰖲 ] [ 󰖭 ]`（三枚窗口控制按钮统一图标高度与配色；`macos_shell.py` 拖拽避让区为右侧 `32 * cw`，支持 Wayland 宿主壳最小化/最大化/还原及状态同步）。
- **左栏（固定宽 38）**：
  1. 顶部 6 行「全局配置」：`规则` (`GEMINI.md`)、`技能`、`MCP`、`About Me` (`~/.gemini/config/HUMAN.md`)；点击「规则」/「About Me」弹出左大纲右正文双栏 Markdown 弹窗（左侧大纲点击直达对应章节，底部 `[ 编辑 ]` 打开源文件），点击「技能」弹出双栏技能列表弹窗（第三方技能按安装来源 GitHub 仓库/本地分组，底部 `[ 打开文件夹 ]` 打开目录），点击「MCP」打开 MCP 服务管理弹窗。
  2. 独立「置顶(N)」区（仅当存在有效置顶项时显示在「全局配置」与「会话(N)」之间，空态自动隐藏不占高度）：支持「置顶会话 / 取消置顶会话」与「置顶所在文件夹 / 取消置顶所在文件夹」（工作区标题右键同步提供「置顶文件夹 / 取消置顶文件夹」），持久化至 `ratatui_pinned_sessions.json`（`PinnedStore` 向后兼容旧版数组）；上方展示单独置顶会话（扁平单行 + 右对齐短工作区名），下方展示置顶文件夹（默认折叠，点击展开该工作区内未单独置顶的未归档会话，严格零重复），顶边右侧提供半宽 `[▾]`/`[▸]` 面板折叠按钮并支持独立滚轮；`All` 且无搜索词时独占迁出（全迁出时下方显示 `所有会话均已置顶`），但在筛选或搜索模式下下方仍全量匹配。
  3. 中部「会话(N)」：工作区分组树；空闲驻留在常驻进程池的会话行前显示内存芯片图标 `󰍛 `（`U+F035B`，`accent_soft`，不与运行中 `⠋ ` 或待答 `[?] ` 叠加，且 `on_tick` 每 30 秒主动巡检回收超过 10 分钟的空闲 worker）；顶栏 4 图标 `[🔍]` `[+]`（添加工作区弹窗输入框右侧内嵌 `[ + ]` 唤起系统文件夹选择，识别全部已挂载磁盘并自动过滤已添加与已归档工作区，回填路径后 `Enter` 确认） `[󰈲]`（会话筛选：`全部` / `正在工作` / `内存常驻` / `最近活跃`，其中后 3 项为扁平视图且带实时计数，筛选态不持久化并支持与搜索叠加） `[󰈶]`（静态上长下短三横杠，一键折叠/展开全部工作区，扁平模式下置灰禁用）；工作区标题右键新增「归档文件夹」（自动并入底部「归档 (M)」同名虚拟文件夹并收拢该工作区原有已归档会话）；池中空闲会话右键菜单提供「释放内存进程」（归档会话时同步释放）；底部固定停靠「归档 (M)」虚拟文件夹（默认折叠，右侧 `[+]` 与右键菜单支持新建虚拟文件夹，支持文件夹「取消归档文件夹」/重命名/删除与折叠；已归档会话右键新增「移动到...」可移入已有文件夹、归档根目录或直接新建虚拟文件夹）。
  4. 底部标签页：`TODO │ 汇率 │ 定时任务`（`汇率` 页内部严禁出现中文字符）。
- **中栏（自适应宽）**：主对话流（顶边会话名称后展示英文状态标签，按优先级 `● Waiting` > `⠋ Working` > `· Idle`，超长标题或复制 Toast 时仅截断标题以保全状态标签与 Toast；等待态实时展示纯本地 `transcript.jsonl` 解析的「执行步骤」，含 `update_steps` 检查清单、工具调用、子智能体与思考状态；已移除 `progress-companion` 后台模型吐槽/Tip）+ 底部输入框（与左栏底部高度对齐，支持鼠标拖拽多选、右键菜单复制/剪切/粘贴/全选、`Ctrl+A/C/X/V`、`Shift+方向键` 与粘贴替换）；状态栏严禁出现大写 `"Token"` 字样。
- **右栏（固定宽 40）**：
  1. 顶部 12 行「Token统计」4 标签页：`热力`（单月 7 列日历 + 底部 `[ ◀ ] YYYY年MM月 [ ▶ ]`，`■` 方块与星期表头 `一..日` 逐列像素对齐，无图例/峰值/累计）、`当前`、`今日`、`总计`（中文计数 `千/万/亿`）。
  2. 中部「对话大纲 │ 改动与产物(N)」（大纲点击跳转到对应轮次，支持右键菜单/双击/行内 `[编辑]` 自定义大纲标题）。
  3. 底部按需拉出「顺便问一下」非阻塞 `/btw` 圆角卡片（右上角 `[⧉ ]` `[□ ]` `[×]`，点 `[□ ]` 可临时展开宽屏，点 `[×]` 收起）。
- **底部状态栏**：左侧日期/农历 + CPU/内存；右侧依次排列当前登录账号邮箱、无中括号一键隐私眼睛按钮（`  ` 睁眼 / `  ` 闭眼斜线，3 列宽无反白背景高亮，纯内存态重启默认睁眼，亦可由 `/privacy [on|off]` 切换，与右键单会话/单工作区私密正交叠加）与 `  ` 设置齿轮按钮（3 列宽，打开设置弹窗时 3 列整体反白高亮；未登录或窄屏下仍保留右侧眼睛与齿轮两个入口）。

## 3. 持久化文件（均位于 `~/.gemini/antigravity-cli/`）
- `ui_settings.json`（主题/字号）、`ratatui_window_size.json`、`ratatui_last_session.json`
- `ratatui_pinned_sessions.json`、`ratatui_archived_sessions.json`、`ratatui_private_mode.json`、`ratatui_collapsed_workspaces.json`
- `ratatui_session_models.json`（按 `session_id` 独立绑定模型，切换会话或重启优先还原）
- `ratatui_session_titles.json`、`ratatui_outline_labels.json`、`ratatui_created_sessions.json`、`ratatui_session_segments.json`（`/clear` 记忆分段映射，保持同会话历史可见但下文零上下文）、`ratatui_todos.json`、`ratatui_quota_cache.json`、`ratatui_fx_cache.json`、`ratatui_models_cache.json`
- `settings.json`（由 `agy` 与客户端共享，Orchestrator 配置写入 `"orchestrator": {"planner", "executor"}`）

## 4. 关键技术约束与避坑铁律（4 项核心红线已由自动化 Lint 单测与 CI 强制门禁）
1. **底层协议**（`lint_agy_protocol_invariants` 强制校验）：严禁使用 `agy acp`；主对话走常驻 `agy --input-format stream-json --output-format stream-json` 进程池，`/btw` 走隔离只读 `--dangerously-skip-permissions --mode plan -p=<prompt>`（`-p=` 必须紧贴参数值；必须传 `--dangerously-skip-permissions` 避免无头模式工具审批触发 `soft-denying` 中止，且不得与 `--disable-slash-commands` 混用以免 `--mode plan` 失效）并在结束后清理临时会话。
2. **字体与宽字符防重叠**（`lint_no_unpadded_ambiguous_glyphs_in_brackets` 强制校验）：开箱默认跟随系统等宽字体（`"system"`，按 KDE `kdeglobals` → GNOME `gsettings` → `fc-match monospace` → `"monospace"` 顺序解析并缓存，Rust `RuntimePort` 与 `macos_shell.py` 同源），并将 `LXGW WenKai Mono` 作为可选推荐字体（已安装且非系统默认时自动显示，否则自动去重/隐藏）。凡是字形宽度为 `1000/1000 em` 的东亚歧义宽度符号（如 `□`、`⧉`、`⇄`、`↗`、`▼`、`▶`），放入中括号时**必须在符号后补一个空格**（如 `[□ ]`、`[⧉ ]`、`[⇄ ]`），否则会与右侧 `]` 重叠；新增图标前务必先用 `fontTools` 核查字形覆盖与 `adv`/`xMax`。
3. **原子写入与文案不变量**（`lint_no_raw_non_atomic_fs_write_in_prod` / `lint_ui_copy_invariants_across_views` 强制校验）：所有生产落盘统一使用 `atomic_write_bytes` / `save_json_atomic`；`汇率` 页严禁中文字符，状态栏严禁大写 `"Token"`。
4. **单测必须 100% Hermetic**（`RuntimePort` 编译期隔离 + `lint_no_persist_bool_threading_in_state` 强制校验）：测试统一通过 `App::new_hermetic()`（绑定零副作用 `HermeticRuntime`）与 `std::env::temp_dir()` 运行，在 `src/state/` 中禁止 `persist: bool` / `live_backend` 穿透，严禁读写用户真实的 `~/.gemini/antigravity-cli/` 配置或拉起真实 `agy`/外部进程。
5. **内部临时工作区过滤**：已彻底移除 `progress-companion` 后台模型调用，执行步骤完全基于本地只读解析 `transcript.jsonl`；侧边栏仍保留对 `ratatui-anticli-companion` 与 `ratatui-anticli-btw` 工作区的过滤，避免污染左侧会话树。

## 5. AI 高效编码与编译规则
1. **极简注释**：默认不写任何代码注释与文档注释；仅当存在反直觉的底层避坑/协议约束时，允许写不超过 1 行的原因说明（Why，不写 What）。
2. **精简回复**：面向用户汇报时禁止贴大段实现代码，仅简述改动效果、涉及文件及验证结果。
3. **分阶段编译**：修改过程中优先用 `cargo check` 和定向 `cargo test <关键词>` 快速验证；严禁在调试中途反复执行 `cargo build --release` 或 `./publish.sh`，待所有改动完成并全量测试通过后再统一执行发布构建。
4. **克制改动**：严格限定在当前需求范围内修改，不顺手重构无关代码；同一文件多处修改尽量单次合并完成。

## 6. 每次改动后的标准验证与发布命令
改动完成后一次性执行全套检查并发布正式版：
```bash
cargo fmt --all -- --check && cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```

> 后续功能路线图见 [docs/ROADMAP.md](./docs/ROADMAP.md)，五阶段重构蓝图见 [docs/refactoring/2026-12-06_master_refactoring_blueprint.md](./docs/refactoring/2026-12-06_master_refactoring_blueprint.md)。
