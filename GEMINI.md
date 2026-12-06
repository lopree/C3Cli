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
- **顶部栏**：左侧 `AntiGravity` 品牌；右侧 `[ CLI ]  [ 󰖰 ] [ 󰖯 ]/[ 󰖲 ] [ 󰖭 ]`（三枚窗口控制按钮统一图标高度与配色；`macos_shell.py` 拖拽避让区为右侧 `32 * cw`，支持 Wayland 宿主壳最小化/最大化/还原及状态同步）。
- **左栏（固定宽 38）**：
  1. 顶部 6 行「全局配置」：`规则` (`GEMINI.md`)、`技能`、`MCP`、`About Me` (`~/.gemini/config/HUMAN.md`)；点击「规则」/「About Me」弹出左大纲右正文双栏 Markdown 弹窗（左侧大纲点击直达对应章节，底部 `[ 编辑 ]` 打开源文件），点击「技能」弹出双栏技能列表弹窗（第三方技能按安装来源 GitHub 仓库/本地分组，底部 `[ 打开文件夹 ]` 打开目录），点击「MCP」打开 MCP 服务管理弹窗。
  2. 中部「会话(N)」：工作区分组树；空闲驻留在常驻进程池的会话行前显示内存芯片图标 `󰍛 `（`U+F035B`，`accent_soft`，不与运行中 `⠋ ` 或待答 `[?] ` 叠加，且 `on_tick` 每 30 秒主动巡检回收超过 10 分钟的空闲 worker）；顶栏 4 图标 `[🔍]` `[+]` `[󰈲]`（会话筛选：`全部` / `正在工作` / `内存常驻` / `最近活跃`，其中后 3 项为扁平视图且带实时计数，筛选态不持久化并支持与搜索叠加） `[󰈶]`（静态上长下短三横杠，一键折叠/展开全部工作区，扁平模式下置灰禁用）；池中空闲会话右键菜单提供「释放内存进程」（归档会话时同步释放）；底部固定停靠「归档 (M)」虚拟文件夹（默认折叠，右侧 `[+]` 与右键菜单支持新建虚拟文件夹，支持文件夹重命名/删除与折叠；已归档会话右键新增「移动到...」可移入已有文件夹、归档根目录或直接新建虚拟文件夹）。
  3. 底部标签页：`TODO │ 汇率 │ 定时任务`（`汇率` 页内部严禁出现中文字符）。
- **中栏（自适应宽）**：主对话流（顶边会话名称后展示英文状态标签，按优先级 `● Waiting` > `⠋ Working` > `· Idle`，超长标题或复制 Toast 时仅截断标题以保全状态标签与 Toast；等待态实时展示纯本地 `transcript.jsonl` 解析的「执行步骤」，含 `update_steps` 检查清单、工具调用、子智能体与思考状态；已移除 `progress-companion` 后台模型吐槽/Tip）+ 底部输入框（与左栏底部高度对齐，支持鼠标拖拽多选、右键菜单复制/剪切/粘贴/全选、`Ctrl+A/C/X/V`、`Shift+方向键` 与粘贴替换）；状态栏严禁出现大写 `"Token"` 字样。
- **右栏（固定宽 40）**：
  1. 顶部 12 行「Token统计」4 标签页：`热力`（单月 7 列日历 + 底部 `[ ◀ ] YYYY年MM月 [ ▶ ]`，`■` 方块与星期表头 `一..日` 逐列像素对齐，无图例/峰值/累计）、`当前`、`今日`、`总计`（中文计数 `千/万/亿`）。
  2. 中部「对话大纲 │ 改动与产物(N)」（大纲点击跳转到对应轮次，支持右键菜单/双击/行内 `[编辑]` 自定义大纲标题）。
  3. 底部按需拉出「顺便问一下」非阻塞 `/btw` 圆角卡片（右上角 `[⧉ ]` `[□ ]` `[×]`，点 `[□ ]` 可临时展开宽屏，点 `[×]` 收起）。
- **底部状态栏**：左侧日期/农历 + CPU/内存；右侧当前登录账号邮箱紧跟无中括号的 `  ` 设置齿轮按钮（3 列宽，打开设置弹窗时 3 列整体反白高亮；未登录或窄屏下仍保留右侧 `  ` 入口）。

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
4. **内部临时工作区与零额外风控**：已彻底移除 `progress-companion` 后台模型调用，执行步骤完全基于本地只读解析 `transcript.jsonl`；侧边栏仍保留对 `ratatui-anticli-companion` 与 `ratatui-anticli-btw` 工作区的过滤，避免污染左侧会话树。

## 5. 每次改动后的标准验证与发布命令
改动完成后一次性执行全套检查并发布正式版：
```bash
cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```

## 6. 近期已完成功能记录（102 项单测已全部通过并发布）
- **常驻内存会话图标、筛选「内存常驻」、右键释放进程与 10 分钟空闲主动回收**：`sessions.rs` 新增无锁阻塞关闭的 `alive_persistent_agy_worker_ids` 与 `reap_expired_persistent_agy_workers`，`App` 缓存 `resident_pool_session_ids` 并在 `on_tick` 每 30 秒主动回收超 10 分钟的空闲 worker（同步覆盖回合起止/取消/删除/归档/CLI 打开等生命周期）；侧栏树形与扁平视图对池中空闲会话在状态槽位展示 `󰍛 `（`U+F035B`，`accent_soft`，不与 `⠋ ` / `[?] ` 叠加）；左侧筛选菜单升级为 4 项（新增「内存常驻」，按 `[?]` > 运行中 > 池中空闲 > `updated_at` 倒序扁平展示并含空态 `[显示全部]`）；会话右键菜单对池中空闲会话新增「释放内存进程」一键销毁常驻子进程并保留会话历史。
- **右下角无括号设置按钮、左侧会话筛选与中栏状态标签**：底部状态栏设置按钮精简为无中括号的 3 列 `  `（打开设置弹窗时 3 列反白高亮）；左侧「会话(N)」顶栏升级为 `[🔍]` `[+]` `[󰈲]`（筛选） `[󰈶]`（全部折叠/展开），点击 `[󰈲]` 弹出磨砂下拉菜单支持 `全部` / `正在工作`（仅本端运行中及 `[?]` 待答，空态含 `[显示全部]`） / `最近活跃`（未归档按 `updated_at` 倒序扁平展示并右对齐短工作区名、支持搜索叠加、滚轮、上下键与右键菜单、顶部 `筛选: ... [×]` 清除条、扁平态禁用 `[󰈶]`）；中栏顶边会话名称后展示英文状态标签（`● Waiting` > `⠋ Working` > `· Idle`），超长标题与复制 Toast 共存时仅截断标题保全标签与 Toast。
- **模型 `ask_question` 交互选择弹窗**：通过内置 `--ask-hook-bridge` 子模式注册全局 `~/.gemini/config/hooks.json` 的 `PreToolUse` (`matcher: "ask_question"`) 钩子，经本进程专属 `$XDG_RUNTIME_DIR` Unix Socket 将 `agy` 调用 `ask_question` 桥接至 Ratatui 磨砂弹窗（支持单选/多选/多题分页/「其他」自定义输入/`Esc` 跳过），支持后台并行会话 `[?]` 提醒与切换自动弹出；无 `RATATUI_ANTICLI_ASK_SOCK` 环境变量时原生 `agy` 秒级直通 `allow`。
- **顶部窗口控制与全局配置调整**：将 `[ MCP ]` 从顶部栏迁入左栏「全局配置」（6 行高度：`规则` / `技能` / `MCP` / `About Me`）；将「设置」按钮迁至底部状态栏用户名右侧为 `[  ]` 齿轮按钮；右上角保留 `[ CLI ]` 并改最小化/最大化(还原)/关闭为统一高度与配色的图标按钮 `[ 󰖰 ] [ 󰖯 ]/[ 󰖲 ] [ 󰖭 ]`（联动 `macos_shell.py` 窗口 IPC 与状态回写，避免最大化覆盖用户正常窗口尺寸）。
- **归档虚拟文件夹与「移动到...」**：`ratatui_archived_sessions.json` 升级为向后兼容的 `ArchiveStore`；底部「归档」支持 `[+]` 与右键新建/重命名/删除虚拟文件夹，已归档会话右键菜单新增「移动到...」（可选归档根目录、已有虚拟文件夹或直接新建虚拟文件夹并移入）。
- **修复主对话运行期间 `/btw` 侧问失败**：补全 `--dangerously-skip-permissions`、移除冲突的 `--disable-slash-commands`，补充瞬态 EOF 重试与 warning 级别 stderr 过滤。
- **会话归档功能**：左栏「会话(N)」底部固定停靠可折叠虚拟文件夹「归档 (M)」（默认折叠），所有会话右键菜单支持归档/取消归档（持久化至 `ratatui_archived_sessions.json`）。
- **执行步骤实时面板**：移除 `progress-companion` 吐槽/Tip，在等待响应框内纯本地实时解析并展示 CLI `update_steps`、工具调用、结果与子智能体进度。
- **输入框多选编辑与热力图对齐**：输入框支持鼠标拖拽选区、右键菜单（复制/剪切/粘贴/全选）及快捷编辑键；修复热力图星期表头与 `■` 方块逐列对齐。
- **左上角「全局配置」双栏弹窗升级**：`规则` (`GEMINI.md`) 与 `About Me` (`HUMAN.md`) 采用左大纲右正文双栏 Markdown 渲染并支持 `[ 编辑 ]` 打开源文件；`技能` 弹窗支持按 GitHub 安装来源仓库分组（`.git/config` / `.skill-lock.json` / `package.json` / `SKILL.md` / 套件指纹）与 `[ 打开文件夹 ]`。
- **右栏「对话大纲」点击跳转与编辑**：修复点击跳转后的精确高亮锁定（含底部轮次），新增行内 `[编辑]` 按钮、双击及右键菜单自定义大纲标题与恢复默认摘要（持久化至 `ratatui_outline_labels.json`）。

## 7. 后续待办方向
- `/swarm` 蜂群显示模式：读取 `~/.gemini/antigravity-cli/brain/<coordinator_id>/.system_generated/swarm/` 下的 `members.json`、`board.jsonl`、`plan.json`、`view.json` 及各成员 `transcript.jsonl`，在中间区提供蜂群视图与像素蜜蜂状态展示。
