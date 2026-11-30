# RatatuiAntiCli 开发规范与架构速查

> 本项目是 AntiGravity (`agy`) 的桌面端 Ratatui TUI 客户端，运行于 Linux Wayland GTK3/VTE 圆角宿主壳中。

## 1. 核心目录与模块职责
- `src/main.rs`：事件循环、鼠标/滚轮/键盘分发与全部集成 UI 单测。
- `src/app.rs`：`App` 全局状态、弹窗/抽屉状态机、斜杠命令注册与处理、`on_tick` 后台轮询。
- `src/ui.rs`：三栏布局渲染、磨砂弹窗、热力图、右下角 `/btw` 拉出卡片、宿主圆角遮罩同步（子模块 `src/ui/aged_paper.rs`）。
- `src/sessions.rs`：SQLite (`conversation_summaries.db`) 读写、常驻 `agy` stream-json 进程池、Token 统计、汇率、配额刷新、`/btw` 隔离侧问执行器与持久化 JSON 存取。
- `src/markdown.rs`：CommonMark/GFM + CJK 友好排版与纯文本提取。
- `src/theme.rs`：主题配色与字体配置（仅保留 `霞鹜文楷等宽` / `LXGW WenKai Mono`）。
- `src/avatars.rs`：半块像素头像（`▀▄█`）渲染。
- `src/macos_shell.py`：Wayland GTK3/VTE 无边框圆角宿主壳与弹窗圆角底板（同步发布至 `~/.gemini/antigravity-cli/ratatui_macos_shell.py`）。
- `publish.sh`：编译 release 并安装到 `~/.local/share/ratatui-anticli/ratatui-anticli`（入口 `~/.local/bin/antigravity`）。

## 2. 当前界面布局约定（160×42 基准）
- **顶部栏**：左侧 `AntiGravity` 品牌；右侧 `[ CLI ]  [ MCP ]  [ 设置 ]  [ 关闭 ]`（前三者前景色一致，`macos_shell.py` 拖拽避让区为右侧 `42 * cw`）。
- **左栏（固定宽 38）**：
  1. 顶部 5 行「全局配置」：`规则` (`GEMINI.md`)、`技能`、`About Me` (`~/.gemini/config/HUMAN.md`)；点击「规则」/「About Me」弹出左大纲右正文双栏 Markdown 弹窗（左侧大纲点击直达对应章节，底部 `[ 编辑 ]` 打开源文件），点击「技能」弹出双栏技能列表弹窗（第三方技能按安装来源 GitHub 仓库/本地分组，底部 `[ 打开文件夹 ]` 打开目录）。
  2. 中部「会话(N)」：工作区分组树；顶栏图标 `[🔍]` `[+]` `[󰈲]`（静态上长下短三横杠，不转向）；底部固定停靠「归档 (M)」虚拟文件夹（默认折叠，所有会话右键均可归档/取消归档）。
  3. 底部标签页：`TODO │ 汇率 │ 定时任务`（`汇率` 页内部严禁出现中文字符）。
- **中栏（自适应宽）**：主对话流 + 底部输入框（与左栏底部高度对齐）；状态栏严禁出现大写 `"Token"` 字样。
- **右栏（固定宽 40）**：
  1. 顶部 12 行「Token统计」4 标签页：`热力`（单月 7 列日历 + 底部 `[ ◀ ] YYYY年MM月 [ ▶ ]`，无图例/峰值/累计）、`当前`、`今日`、`总计`（中文计数 `千/万/亿`）。
  2. 中部「对话大纲 │ 改动与产物(N)」（大纲点击跳转到对应轮次，支持右键菜单/双击/行内 `[编辑]` 自定义大纲标题）。
  3. 底部按需拉出「顺便问一下」非阻塞 `/btw` 圆角卡片（右上角 `[⧉ ]` `[□ ]` `[×]`，点 `[□ ]` 可临时展开宽屏，点 `[×]` 收起）。
- **底部状态栏**：左侧日期/农历 + CPU/内存；右侧当前登录账号邮箱。

## 3. 持久化文件（均位于 `~/.gemini/antigravity-cli/`）
- `ui_settings.json`（主题/字号）、`ratatui_window_size.json`、`ratatui_last_session.json`
- `ratatui_pinned_sessions.json`、`ratatui_archived_sessions.json`、`ratatui_private_mode.json`、`ratatui_collapsed_workspaces.json`
- `ratatui_session_models.json`（按 `session_id` 独立绑定模型，切换会话或重启优先还原）
- `ratatui_session_titles.json`、`ratatui_outline_labels.json`、`ratatui_created_sessions.json`、`ratatui_todos.json`、`ratatui_quota_cache.json`、`ratatui_fx_cache.json`、`ratatui_models_cache.json`
- `settings.json`（由 `agy` 与客户端共享，Orchestrator 配置写入 `"orchestrator": {"planner", "executor"}`）

## 4. 关键技术约束与避坑铁律
1. **底层协议**：严禁使用 `agy acp`；主对话走常驻 `agy --input-format stream-json --output-format stream-json` 进程池，`/btw` 走隔离只读 `--dangerously-skip-permissions --mode plan -p=<prompt>`（`-p=` 必须紧贴参数值；必须传 `--dangerously-skip-permissions` 避免无头模式工具审批触发 `soft-denying` 中止，且不得与 `--disable-slash-commands` 混用以免 `--mode plan` 失效）并在结束后清理临时会话。
2. **字体与宽字符防重叠**：全局字体固定 `LXGW WenKai Mono`（`/usr/local/share/fonts/l/LXGWWenKaiMono_Regular.ttf`）。凡是字形宽度为 `1000/1000 em` 的东亚歧义宽度符号（如 `□`、`⧉`、`⇄`、`↗`、`▼`、`▶`），放入中括号时**必须在符号后补一个空格**（如 `[□ ]`、`[⧉ ]`、`[⇄ ]`），否则会与右侧 `]` 重叠；新增图标前务必先用 `fontTools` 核查字形覆盖与 `adv`/`xMax`。
3. **单测必须 100% Hermetic**：测试中始终使用 `persist = false`、`live_backend = false` 与 `std::env::temp_dir()`，严禁读写用户真实的 `~/.gemini/antigravity-cli/` 配置或拉起真实 `agy`/外部进程。
4. **内部临时工作区过滤**：伴随子 Agent（`ratatui-anticli-companion`）与 `/btw`（`ratatui-anticli-btw`）会话必须在侧边栏列表加载时过滤掉，严禁污染左侧会话树。

## 5. 每次改动后的标准验证与发布命令
改动完成后一次性执行全套检查并发布正式版：
```bash
cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```

## 6. 后续待办方向
- `/swarm` 蜂群显示模式：读取 `~/.gemini/antigravity-cli/brain/<coordinator_id>/.system_generated/swarm/` 下的 `members.json`、`board.jsonl`、`plan.json`、`view.json` 及各成员 `transcript.jsonl`，在中间区提供蜂群视图与像素蜜蜂状态展示。
