# RatatuiAntiCli 五阶段总控重构蓝图

- **制定日期**：2026-12-06
- **目标仓库**：`/mnt/mydata/RustProjects/RatatuiAntiCli`
- **评估基线**：全仓 **46,185 行**（102 项集成与单元测试全绿）
  - Rust 生产代码：**33,102 行**（三大巨石文件占比 **82.7%**：`src/sessions.rs` 9,756、`src/app.rs` 9,038、`src/ui.rs` 8,580；其余：`src/main.rs` 2,429、`src/markdown.rs` 2,183、`src/avatars.rs` 414、`src/ui/aged_paper.rs` 356、`src/theme.rs` 346）
  - Rust 单元测试：**11,450 行**（其中 `src/main.rs` 占 6,766、`src/sessions.rs` 占 3,218、`src/ui.rs` 占 703、`src/markdown.rs` 占 341、`src/app.rs` 占 240、`src/ui/aged_paper.rs` 占 98、`src/avatars.rs` 占 84）
  - Python 宿主壳：`src/macos_shell.py` **1,190 行**
  - 非结构化 Markdown 文档：**443 行**（合计 **40,850 Bytes**）

---

## 一、重构五大支柱总纲

本蓝图融合「**以可执行代码/类型/Lint 替代散文规则并做双盲消融实证**」与「**100x 性能跃升 / 代码减半 / 零死角漏洞清零 / 终极架构打磨**」两条工程主线，采用 **Strangler Fig 渐进式无损重构策略**，确保每一阶段交付后功能 100% 可用、全量回归测试全绿且可直接发布使用。

---

### 支柱 1：非结构化 Agent 文本审计、代码化替代与双盲消融规程

#### 1.1 全仓文档精确盘点（无 `.cursorrules` / `AGENTS.md` / 仓内 `skills/`）

| 文件路径 | 体积 (Bytes) | 行数 | 加载方式 | 现状审计结论 |
| :--- | ---: | ---: | :--- | :--- |
| `GEMINI.md` | **12,326** | 62 | 每轮 100% 硬注入 System Prompt | ~92% 属于复述代码/Git 历史或可机械代码化的规则；含 ~4.5KB 人工 Changelog |
| `docs/requirements/2026-12-06_sidebar_filter_and_chat_status.md` | **12,282** | 158 | 按需读取 | 功能与单测已全部合入，属于 **100% 死文档** |
| `docs/requirements/2026-12-06_warm_pool_indicator_and_eviction.md` | **11,791** | 156 | 按需读取 | 功能与单测已全部合入，属于 **100% 死文档** |
| `README.md` | **4,451** | 67 | 人类/偶发读取 | **已文档腐化**：第 11 行仍写 `[  ]`（实际已去括号为 `  `），第 26 行安装路径与 `publish.sh`（`~/.local/share/...`）冲突 |

#### 1.2 `GEMINI.md` 逐节三分类处置表

| 章节 | 约占字节 | 分类 | 机械化替代 / 处置方案 |
| :--- | ---: | :--- | :--- |
| `§1 核心目录与模块职责` | ~1,150 B | **复述代码（删）** | `src/` 目录树与 `mod` 声明自解释 |
| `§2 当前界面布局约定` | ~3,850 B | **复述代码 + 可机械断言（删散文）** | 像素布局已由单测覆盖；「汇率页禁中文」「状态栏禁大写 `Token`」转为 UI 渲染帧扫描不变量测试 |
| `§3 持久化文件清单` | ~850 B | **复述代码（删）** | 收敛为单一表驱动泛型 `JsonStore` 定义，代码即唯一事实源 |
| `§4.1 底层协议铁律` | ~520 B | **可机械强制 + 2 行黑盒背景** | 封装 `AgyCommandSpec`（物理上无 `acp` 分支、锁定 `/btw` 参数组合）+ 静态源码守卫测试 |
| `§4.2 字体与宽字符防重叠` | ~460 B | **可机械强制（删散文）** | 封装类型安全构造器 + 全仓源码/渲染帧扫描 Lint 测试，一旦出现 `[□]` 无尾空格直接挂掉 `cargo test` |
| `§4.3 单测必须 100% Hermetic` | ~310 B | **可机械强制（删散文）** | 引入 `EnvBackend`/`Runtime` Trait 并在 `#[cfg(test)]` 隐藏生产构造器，编译期根绝触碰 `~/.gemini` 或真实 `agy` |
| `§4.4 内部临时工作区过滤` | ~240 B | **复述代码（删）** | 过滤函数与单测已固化 |
| `§5 验证与发布命令` | ~220 B | **可机械强制（迁入 CI）** | 补齐 `.github/workflows/ci.yml` 缺失的 `cargo fmt --check` 与 `python3 src/macos_shell.py --self-test` |
| `§6 近期已完成功能记录` | ~4,550 B | **复述 Git 历史（立即全删）** | 占体积 37% 的人工流水账，完全复述 `git log` 与单测 |
| `§7 后续待办方向` | ~176 B | **非全局常驻约束（迁出）** | 迁至按需读取的 `docs/ROADMAP.md` |

> **目标**：完成机械护栏落地后，常驻 `GEMINI.md` 从 **12,326 B 压缩至 ≤ 900 B（削减 >92%）**，仅保留 Wayland 宿主壳职责边界与闭源 `agy` 外部行为原因等不可约简工程判断。

#### 1.3 预注册双盲消融实验规程（Phase 5 执行）
- **基准任务（2 项）**：① 含东亚歧义宽字符的侧栏交互组件 + 边界截断与单测；② 后台流式异常恢复与持久化同步 + 并发安全单测。
- **对比条件（同一干净 Commit 派生独立 Worktree，仅文档不同，每组 3 次独立重复，共 18 次运行）**：
  - **Condition A（Full，~36.4 KB）**：原始全量 `GEMINI.md` + `docs/requirements/*.md`
  - **Condition B（Domain-Only，~2.8 KB）**：删去 Changelog 与死文档后的精简领域说明
  - **Condition C（Minimal + Code Guards，≤ 900 B）**：极简根说明 + 已落地的类型/Lint/测试护栏
- **预注册裁剪法则**：10 分制客观量表（自动化探针 5 分：`HOME=/nonexistent` 沙箱防泄露 + 宽字符重叠扫描 + Clippy 零警告 + 功能断言；独立裁判盲评匿名 `git diff` 5 分）。**除非大文本组 3 次中位数领先小文本组 ≥ 2.0 分，否则无条件删除多余文本。**
- **防泄漏审计**：解析全部实验的 `transcript.jsonl`，核查哪些文档被真实 `read_file` 打开 vs 仅驻留 System Prompt；所有重复失败模式一律转写为新测试或 Lint，严禁回补散文。

---

### 支柱 2：100x 核心性能跃升矩阵（6 大实测热点）

| 编号 | 实测热点与精确源码位置 | 当前代价 | 重构方案 | 量化提升目标 |
| :---: | :--- | :--- | :--- | :--- |
| **P1** | **空闲 10 FPS 无条件重绘 + 双端高频读盘**<br>`src/main.rs:306-315`、`src/macos_shell.py:1129`、`src/app.rs:7362` | 静置时每 100ms 全屏重绘、每 120ms 读 3 JSON、每 100ms 读窗口状态（挂机 1h 约 36,000 次全屏渲染 + 126,000 次磁盘读取） | Dirty-Flag 事件驱动按需重绘（无动画且 `!dirty` 零 `draw`）+ 单条双向 Unix Socket 流式 IPC 取代 4 个临时 JSON 轮询 | **空闲 CPU 与磁盘系统调用下降 >200x（趋近 0）** |
| **P2** | **长对话每帧 2~3 次全量深拷贝 + 全量排入 `Paragraph`**<br>`src/ui.rs:2314-2401` | 5,000 行长对话每 80ms 深度克隆 10,000~15,000 个 `Line`/`Span`/`String`，且受 `u16::MAX` (65,535 行) 截断 | `Arc<[Line<'static>]>` 共享 + 视口切片 `&lines[scroll..scroll+h]`（每帧仅排 ~30 可见行）+ `usize` 滚动 | **单帧分配降 >99%，长对话帧耗时提速 80x~250x，解除 65,535 行上限** |
| **P3** | **等待回复时每 450ms 从 0 字节重扫整份 `transcript.jsonl` + 重开 SQLite**<br>`src/sessions.rs:8543-8657` | 长会话数十 MB JSONL 每秒从头解析 2.2 次，每次重新打开/关闭 SQLite | `(inode, byte_offset)` 增量文件尾游标 Tailer + 持久只读 SQLite 连接复用 | **等待态轮询解析提速 100x~500x** |
| **P4** | **UI 主线程每 5s 同步阻塞跑 `git status` + 3 目录递归遍历**<br>`src/app.rs:3534` → `src/sessions.rs:6747` | 大仓或 `.git/index.lock` 竞争直接卡死界面输入与渲染 | 迁入带超时的后台 Worker 线程 + `BgEvent` 异步回传 | **UI 主线程阻塞耗时降至 0ms** |
| **P5** | **`aged_paper` 做旧宣纸每帧 6,720 格实时浮点噪声**<br>`src/ui/aged_paper.rs:126-215` | 每帧逐格执行 `sqrt`、`powf(1.45)` 与 4 次 2D 分形噪声插值 | Resize 预计算暗角 LUT + 256×256 循环宣纸纹理块，滚动退化为纯整数查表 | **宣纸主题渲染提速 40x~100x** |
| **P6** | **Token 统计跨全量 `brain/` 目录扫描与全表聚合**<br>`src/sessions.rs:7759-7951` | 每次刷新全盘遍历历史会话与 HashMap 重聚合 | 进程内增量账本，仅对 `stamp` 变化的活跃会话做 O(1) 差量加减 | **运行期统计刷新提速 >100x** |

---

### 支柱 3：代码砍半且保留 100% 功能（~34.3k → ~16.8k 生产行）

| 消重手术 | 当前结构性重复 | 收敛后的统一抽象 | 预计净削减 |
| :--- | :--- | :--- | ---: |
| **1. 统一弹窗与菜单引擎** | `ModalState` 23 个变体含 10 个同构右键/下拉菜单 + 6 个同构单行输入弹窗，在 `main.rs`/`app.rs`/`ui.rs` 三端重复实现 | 通用 `PopupMenu<MenuCmd>` + `PromptModal<PromptCmd>`，23 个变体塌缩为 **8 个** | **~3,800 行** |
| **2. 声明式 `HitRegistry`** | `HitZones` 45 个手写字段 + `main.rs` 上千行 `if rect_contains(...)` 瀑布流 | 渲染期注册 `(Rect, MouseTrigger, UiAction)`，Z-order 逆序 30 行统一查表分发 | **~2,200 行** |
| **3. 表驱动泛型 `JsonStore<T>`** | `sessions.rs` 为 14 个 `ratatui_*.json` / `ui_settings.json` 手写 14 套 `load_*/save_*/_in_dir` | 60 行泛型原子读写描述符统一接管全部配置文件 | **~1,600 行** |
| **4. 单一 `BgEvent` 异步总线** | `app.rs` 维护 7 套 `Option<Receiver<T>>` + `*_in_flight` 与手写 `try_recv()` 轮询 | 统一 `mpsc::Sender<BgEvent>` 事件总线，零样板且直接唤醒主循环 | **~1,200 行** |
| **5. 文本排版归一 + 清理残留 + 测试 DSL** | 5 个文件重复实现 CJK 宽度截断；残留已废弃 `progress-companion` 逻辑；`main.rs` 6,766 行重复测试搭台 | 单一 `text_width` 工具模块 + 清除废弃残留 + 紧凑 `UiTestRig` 测试固件 | **生产 ~1,500 行 + 测试 ~2,800 行** |

---

### 支柱 4：已定位的 10 项真实漏洞与边界清单

1. **[P0 数据丢失]** `src/sessions.rs:5286-5319`：`hooks.json` 解析失败时 `unwrap_or_default()` 静默清空用户原有全部全局 Hooks；`exe_path` 未转义且可能写入临时 `target/debug` 路径。
2. **[P0 缓存串台]** `src/ui.rs:2296-2303`：`ChatRenderCache.key` 绑定数组下标 `selected_session` 而非 `session_id` + 单调版本号，列表重排或漏清缓存时易串台显示错误对话/大纲。
3. **[P1 崩溃损坏 + 竞态]** `src/sessions.rs:4607-8058`、`src/ui.rs:8372`：10 处裸 `fs::write(path, ...)` 非原子落盘；另 10 处共享固定 `.json.tmp` 存在并发 `rename` 竞态。
4. **[P1 滚动上限]** `src/ui.rs:2324`：`u16::MAX`（65,535 折行）硬截断导致超长对话底部内容不可达。
5. **[P1 孤儿进程与死锁]** `src/main.rs:272-340`、`src/sessions.rs:2968-3017`：未捕获 `SIGHUP`/`SIGTERM` 走清理链且未设 Linux `PR_SET_PDEATHSIG`，直接关闭宿主窗口可能残留常驻 `agy` 与 `presence/*.lock`。
6. **[P1 并发提问覆盖]** `src/app.rs:7059-7080`：同会话并发多个 `ask_question` 时后到者强行 `cancelled: true` 顶掉前一个挂起提问，需改为按会话 `VecDeque` FIFO 队列。
7. **[P2 外部命令无超时]** `src/sessions.rs:2266, 2304, 6747`：`git status` / `agy` 阻塞调用缺少超时 `SIGKILL` 兜底。
8. **[P2 字素簇切分缺陷]** `InputBuffer` 与多处截断按 `char` 切分，遇到 ZWJ Emoji / 组合音标会拆碎字素并算偏列宽。
9. **[P2 宿主壳 IPC 丢帧]** `src/macos_shell.py:1111`：120ms 文件轮询覆盖写导致短间隔连续窗口指令丢失。
10. **[P2 CI 门禁残缺]** `.github/workflows/ci.yml` 缺少 `cargo fmt --check` 与 `python3 src/macos_shell.py --self-test`。

---

### 支柱 5：终极目标分层架构与五阶段里程碑

#### 目标目录结构（Phase 4 完成后达成）
```text
src/
├── main.rs              (~220 行) 入口、信号守卫、Dirty-Flag 事件反应堆
├── domain/              (~1,800 行) 纯领域模型与不可变类型（Session, Turn, Archive, Filter, Theme）
├── state/               (~2,600 行) 纯状态机：update(&mut State, Action) -> Effects（零磁盘/进程 I/O）
├── runtime/             (~2,800 行) Effect 执行器（agy_pool, sqlite_repo, transcript_tail, json_store, ask_bridge, host_ipc）
├── ui/                  (~4,200 行) 视图层（layout, sidebar, chat_viewport, composer, inspector, modals, hit_registry, aged_paper）
└── text/                (~1,400 行) Grapheme 安全排版、CJK Markdown/表格折行、代码块高亮缓存
```

#### 五阶段渐进路线与验收门禁

| 阶段 | 核心交付范围 | 前置依赖 | 阶段出口验收标准 |
| :---: | :--- | :---: | :--- |
| **Phase 1** | **安全护栏与漏洞清零**：修 P0/P1 漏洞（`hooks.json`、`ChatRenderCache`、原子写入 + 泛型 `JsonStore`、`ask_question` FIFO、`PR_SET_PDEATHSIG` + 信号清理 + 命令超时）；4 项规则代码化 Lint 单测；CI 补齐 `fmt` + `macos_shell`；清理死文档并修正 `README.md` / 精简 `GEMINI.md` | 无（当前主干） | 全量 `fmt + test + clippy + macos_shell + publish + smoke-test` 全绿；102 既有单测 + 新增安全/Lint 单测 100% 通过 |
| **Phase 2** | **100x 性能核心攻坚**：Dirty-Flag 按需重绘；对话视口虚拟化（`Arc<[Line]>` + `usize` 滚动解除 65,535 限制）；`transcript.jsonl` 增量 Tailer；宣纸 LUT 预计算；主线程 `git` 异步化 + 单一 `BgEvent` 总线；宿主壳流式 Unix Socket IPC | Phase 1 | 空闲重绘 0 FPS；长会话基准帧耗时降幅 >50x；`macos_shell.py` 双向 Socket 通信自检通过；全套回归全绿 |
| **Phase 3** | **UI 引擎瘦身与拆分**：通用 `PopupMenu` / `PromptModal`（23 弹窗 → 8）；声明式 `HitRegistry`（45 字段 → 统一 Z-order 查表）；拆分 `src/ui.rs` 子模块；Grapheme 安全排版归一 | Phase 2 | UI 生产代码净减 ≥ 40%；全部鼠标/键盘/弹窗单测零退化；全套回归全绿 |
| **Phase 4** | **状态机与运行时解耦**：拆分 `src/app.rs` 与 `src/sessions.rs` 为 `domain/state/runtime`；以 `Runtime` Trait 彻底根除 `persist`/`live_backend` 侵入式布尔分支；落地 `UiTestRig` 压缩一半测试样板 | Phase 3 | 全仓生产代码收敛至 ~16.5k~18k 行；编译期保证单测 100% Hermetic；全套回归全绿 |
| **Phase 5** | **非结构化文本双盲消融实证与收官**：执行 A/B/C × 2 任务 × 3 重复独立 Worktree 盲测，审计 `transcript.jsonl` 打开率，输出得分卡并按预注册规则定稿极简 `GEMINI.md` | Phase 4 | 产出实证得分卡报告；删除所有未达标散文，重复失败模式全部固化为测试/Lint |

#### 全局统一验收命令（每一阶段交付必跑）
```bash
cargo fmt --all -- --check && cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
```
