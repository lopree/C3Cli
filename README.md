# C3Cli (`ratatui-anticli`)

桌面端 **AntiGravity (`agy`)** 的三栏式 Ratatui TUI 客户端，原生内置 Linux Wayland / X11 无边框圆角宿主窗口壳（GTK3 + VTE）。

## 核心特性

- **无边框圆角宿主窗口**：内置 `src/macos_shell.py`（GTK3 + VTE 2.91），在图形桌面下默认呈现圆角无边框终端窗口、磨砂圆角弹窗底板以及右上角统一高度与配色的最小化/最大化(还原)/关闭窗口控制图标按钮；同样支持 `--inline` 在任意终端内直接运行。
- **三栏高效工作台（160×42 基准）**：
  - **左栏**：全局配置快捷入口（`GEMINI.md` / `HUMAN.md` 左大纲右正文双栏 Markdown 直达预览窗、按来源与安装 GitHub 仓库分组的双栏 Skills 弹窗、`MCP` 服务管理弹窗）、按工作区分组的会话树（支持搜索、4 模式会话筛选 `全部 / 正在工作 / 内存常驻 / 最近活跃`、一键折叠/展开全部工作区、常驻内存芯片标记 `󰍛 ` 与右键「释放内存进程」、新建工作区、置顶、私密模式，以及底部支持虚拟文件夹与右键「移动到...」分类整理的归档区）、底部 `TODO │ 汇率 │ 定时任务` 面板。
  - **中栏**：顶栏实时显示英文会话状态标签（`● Waiting` / `⠋ Working` / `· Idle`），内含 CommonMark / GFM + CJK 友好排版的流式对话区（等待态实时解析展示本地 `update_steps` 检查清单与工具调用进度）、代码块语法高亮与一键复制、半块像素头像、支持鼠标拖选/右键菜单、`@` 引用工作区文件与斜杠命令自动补全的多行输入框。
  - **右栏**：`Token统计` 四标签页（单月日历热力图、当前会话、今日、总计）、`对话大纲 │ 改动与产物`（大纲支持点击直达轮次、右键菜单/双击/行内 `[编辑]` 自定义标题并持久化），右下角非阻塞 `/btw`「顺便问一下」独立侧问卡片，以及状态栏右侧无括号 `  ` 设置齿轮按钮。
- **常驻 `agy stream-json` 进程池与交互式 `ask_question` 弹窗**：支持多会话后台并行流式生成、空闲超过 10 分钟常驻子进程自动巡检回收、会话独立模型与推理挡位记忆、Orchestrator 双模型（Planner / Executor）配置与实时配额刷新；内置 `--ask-hook-bridge` 本地 Unix Socket 桥接，将模型的 `ask_question` 工具调用无缝呈现为居中磨砂选择弹窗（支持单选、多选、多题分页、「其他」自定义输入及后台并行会话 `[?]` 待答提醒，独立运行原生 `agy` 时零干扰自动放行）。
- **精心调校的传统色与 Claude 主题**：内置 8 套明暗主题（经典暗曜、德化白瓷、暖棕深咖、杏粉莓红、汝窑天青、纯黑极夜、护眼宣纸、古籍做旧宣纸），默认搭配 `霞鹜文楷等宽`（`LXGW WenKai Mono`）。

## 环境依赖

1. **AntiGravity CLI (`agy`)**：需已安装并完成登录（客户端复用 `~/.gemini/antigravity-cli/` 下的会话与登录态，不在本仓库存储任何密钥）。
2. **Rust 工具链**：Rust 1.85+（Edition 2024）与系统 SQLite 开发库（如 Debian/Ubuntu 下的 `libsqlite3-dev`、Arch 下的 `sqlite`）。
3. **图形圆角宿主壳依赖（可选，仅独立圆角窗口模式需要）**：
   - `python3`、`python3-gi`、`python3-cairo`
   - GTK 3 与 VTE 2.91 GI 绑定（如 Ubuntu `gir1.2-gtk-3.0 gir1.2-vte-2.91`，Arch `gtk3 vte3 python-gobject`）
4. **推荐字体**：[`LXGW WenKai Mono`（霞鹜文楷等宽）](https://github.com/lxgw/LxgwWenKai)。

## 构建与安装

一键编译 Release 并安装至 `~/.local/bin/ratatui-anticli`（同时创建 `~/.local/bin/antigravity` 软链接）：

```bash
./publish.sh
```

也可以直接通过 Cargo 编译运行：

```bash
cargo run --release -- --inline
```

## 命令行参数

```text
用法: ratatui-anticli [选项]

选项:
  --inline            直接在当前终端运行，不弹出独立圆角窗口
  --alacritty         强制使用 Alacritty 宿主窗口运行
  --window-borderless (Alacritty) 完全禁用窗口装饰
  --window-bordered   (Alacritty) 启用系统四边/四角拖拽拉伸
  --smoke-test        使用 TestBackend 渲染一帧并退出（适合无 TTY 自检）
  --no-respawn        禁止无 TTY 时自动拉起新窗口
  -h, --help          显示帮助信息
```

## 开发与验证

所有单元测试均为 100% Hermetic（基于内存或临时目录，不会读写本地真实 `~/.gemini/antigravity-cli/` 配置，也不会拉起外部 `agy` 进程）：

```bash
cargo test
cargo clippy --all-targets -- -D warnings
python3 src/macos_shell.py --self-test
```

架构说明与界面约束详见 [GEMINI.md](./GEMINI.md)。

## License

[MIT](./LICENSE)
