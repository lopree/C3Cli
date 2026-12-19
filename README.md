# C3Cli — AntiGravity (`agy`) 桌面三栏工作台

<p align="center">
  <a href="https://github.com/lopree/C3Cli/actions/workflows/ci.yml"><img src="https://github.com/lopree/C3Cli/actions/workflows/ci.yml/badge.svg" alt="CI Status"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-green.svg" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Rust-2024_Edition-orange.svg" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Platform-Linux_(Wayland_%2F_X11)_%7C_Terminal-blue.svg" alt="Platform">
</p>

<p align="center">
  <strong>🌐 语言 / Language：简体中文 | <a href="./README_EN.md">English</a></strong>
  &nbsp;·&nbsp;
  <strong>🤖 <a href="./AGENT_HANDOFF.md">给 AI Agent 的全自动安装与交接手册 (Agent Handoff Guide)</a></strong>
</p>

---

## 一句话看懂：这是什么？

如果你已经安装了 **AntiGravity CLI (`agy`)**，但觉得在普通黑框终端里来回切目录、翻历史记录、看剩余额度、管生成文件太麻烦——

**C3Cli 就是给 `agy` 套上的一层「高颜值三栏桌面客户端」。**

- **不用填任何 API Key、不用重新登录**：直接复用你电脑上已经登录好的 `agy` 账号与全部历史对话。
- **开箱就是三栏清晰工作台**：左边管项目与历史会话，中间流畅聊天并实时看 AI 执行到哪一步，右边看 Token 消耗日历、对话目录大纲和改动过的文件。
- **既有独立圆角桌面窗口，也能在任意终端里跑**：在 Linux 桌面上默认打开精致的无边框圆角窗口；在远程服务器、WSL 或其他终端里加个 `--inline` 就能直接运行。

---

## 🚀 最省心的安装方式：直接交给你的 AI Agent（强烈推荐）

**你不需要自己折腾复杂的编译环境和依赖命令。**
直接打开你电脑上的 AI 编程助手（如 `agy`、Claude Code、Cursor、Codex 等），复制下面这段话发给它，它的 Agent 就会自动阅读本仓库的交接手册 [`AGENT_HANDOFF.md`](./AGENT_HANDOFF.md)，帮你一步步装好并测试通过：

### 🇨🇳 复制发给你的 AI Agent（中文版）

```text
请帮我安装并配置 https://github.com/lopree/C3Cli 这个项目：
1. 先把它 git clone 到 ~/C3Cli（或我常用的代码目录），第一时间完整阅读仓库里的 AGENT_HANDOFF.md；
2. 严格按照 AGENT_HANDOFF.md 里的步骤，先检查我的系统环境、agy 登录状态、Rust 版本和图形窗口依赖；
3. 自动帮我补齐缺少的依赖（默认直接使用系统等宽字体，可选安装「霞鹜文楷等宽 (LXGW WenKai Mono)」），然后执行编译安装和自检测试；
4. 全部完成后，用简单好懂的话告诉我怎么启动、怎么开始第一次使用。
```

### 🌐 Copy & Paste to Your AI Agent (English)

```text
Please install and set up https://github.com/lopree/C3Cli for me:
1. Clone the repository locally and read AGENT_HANDOFF.md first.
2. Follow AGENT_HANDOFF.md step by step: check my OS environment, agy CLI login, Rust toolchain, and GUI shell dependencies.
3. Install any missing dependencies (C3Cli defaults to the system monospace font; "LXGW WenKai Mono" is optional), build and install C3Cli, and run all verification smoke tests.
4. When finished, explain in plain language how I can launch and use it.
```

---

## 界面长什么样？（三栏工作台速览）

```text
┌─ AntiGravity ─────────────────────────────────────────── [ CLI ]  [ 󰖰 ] [ 󰖯 ] [ 󰖭 ] ─┐
│ ┌─ 全局配置 ───────────┐ ┌─ 当前会话 · ● Waiting / ⠋ Working / · Idle ──────────────┐ │
│ │ 规则 · 技能 · MCP    │ │                                                          │ │
│ │ About Me             │ │  👤 你   2026-12-06 12:00                                │ │
│ ├─ 置顶(2)         [▾] ┤ │  帮我整理这个项目的文档并检查测试...                      │ │
│ │ 📌 常用会话 / 文件夹 │ │                                                          │ │
│ ├─ 会话(12) [🔍][+][󰈲] ┤ │  🤖 AntiGravity                                          │ │
│ │ ▼ 我的项目           │ │  ┌─ 执行步骤 ──────────────────────────────────────────┐ │ │
│ │   ⠋ 正在工作的会话   │ │  │ ✓ 检查工作区状态  │  ▶ 编写双语说明文档...          │ │ │
│ │   󰍛 内存常驻秒回会话 │ │  └─────────────────────────────────────────────────────┘ │ │
│ │   [?] 等你选择题会话 │ │                                                          │ │
│ │ ▸ 归档 (3)      [+]  │ │                                                          │ │
│ ├─ TODO │ 汇率 │ 定时 ─┤ ├─ 输入框（支持鼠标拖选、右键复制粘贴、@引用文件、/命令）──┤ │
│ │ □ 今日待办事项       │ │  在这里输入消息，按 Enter 发送...                        │ │
│ └──────────────────────┘ └──────────────────────────────────────────────────────────┘ │
│                          ┌─ Token统计 [热力│当前│今日│总计] ────────────────────────┐ │
│                          │  单月日历热力图 / Token 消耗统计                         │ │
│                          ├─ 对话大纲 │ 改动与产物(4) ───────────────────────────────┤ │
│                          │  点击任意一轮提问秒跳回对应位置，点击文件直接打开        │ │
│                          ├─ 顺便问一下 (/btw) ──────────────────────────────────────┤ │
│                          │  主对话正在干活时，随时在右下角开小窗插嘴提问不打断主线  │ │
│                          └──────────────────────────────────────────────────────────┘ │
└─ 2026-12-06 农历冬月 · CPU / 内存 ─────────────────────────── your@email.com   ──────┘
```

### 普通用户最常用的 6 个贴心功能

1. **多会话后台同时干活 + 一键筛选**：你可以同时让三四个会话在后台写东西、查资料；点左上角筛选图标 `[󰈲]`，可一键切换查看 **「正在工作」**、**「内存常驻」** 或 **「最近活跃」** 的会话。
2. **AI 问你选择题时直接弹窗勾选**：当 AI 需要你做决定时，屏幕中央会自动弹出清爽的单选/多选卡片，点鼠标或按回车就能选，后台会话有提问还会贴心标上 `[?]`。
3. **「顺便问一下」(`/btw`) 不打断主任务**：主对话正在长篇分析或改文件时，输入 `/btw 你的问题`，右下角会拉出独立小卡片快速解答，完全不打断主线进度。
4. **对话大纲秒跳转 + 产物一键打开**：几十轮长对话也不用一直滚鼠标——点右边「对话大纲」直接跳回那一段（还能自己改标题做书签）；AI 生成或改过的文件都在「改动与产物」里，一点即开。
5. **独立「置顶」专区与工作区整夹归档**：高频使用的单个对话或整个项目文件夹均可右键一键置顶，自动提至上方专属「置顶」面板（无置顶时自动隐藏不占空间）；做完的旧对话或整个工作区文件夹可右键一键「归档文件夹」，自动收纳至底部虚拟文件夹并合并该目录原有归档记录（亦支持一键「取消归档文件夹」恢复），侧边栏永远干净清爽。
6. **8 套护眼与传统色主题**：点击右下角齿轮 ``，随时切换暗色（经典暗曜、暖棕深咖、纯黑极夜）与亮色护眼主题（德化白瓷、护眼宣纸、古籍做旧宣纸、汝窑天青、杏粉莓红）及字号大小。

---

## 📦 免编译预编译包直接安装（Linux x86_64）

不想本地安装 Rust 编译环境？可直接前往 [**GitHub Releases**](https://github.com/lopree/C3Cli/releases/latest) 下载最新的 `C3Cli-v*-linux-x86_64.tar.gz` 预编译压缩包，解压后一键安装：

```bash
tar -xzf C3Cli-*-linux-x86_64.tar.gz
cd C3Cli-*-linux-x86_64
./install.sh
```

*(仍需确保本机已安装并登录 `agy`，以及基础的 `sqlite3` 与图形桌面 GTK3/VTE 依赖。)*

---

## 🛠️ 如果你想自己手动安装（3 步搞定）

> **前提条件**：你的电脑上已经装好并登录了 `agy`（在终端输入 `agy --version` 能看到版本号即可）。

### 第 1 步：安装系统基础依赖

根据你的 Linux 系统选择对应的一行命令执行：

- **Ubuntu / Debian / Mint**：
  ```bash
  sudo apt-get update && sudo apt-get install -y git curl build-essential pkg-config libsqlite3-dev python3 python3-gi python3-cairo gir1.2-gtk-3.0 gir1.2-vte-2.91 wl-clipboard xclip
  ```
- **Arch Linux / Manjaro**：
  ```bash
  sudo pacman -S --needed git curl base-devel sqlite python python-gobject python-cairo gtk3 vte3 wl-clipboard xclip
  ```
- **Fedora**：
  ```bash
  sudo dnf install -y git curl gcc pkgconf-pkg-config sqlite-devel python3 python3-gobject python3-cairo gtk3 vte291 wl-clipboard xclip
  ```

*(如果还没装 Rust 编译工具，执行这一行安装：`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source "$HOME/.cargo/env"`)*

### 第 2 步：（可选）安装推荐字体「霞鹜文楷等宽」

> **开箱默认直接使用你的系统等宽字体**，无需安装任何字体即可直接跳到第 3 步；若希望额外体验 `LXGW WenKai Mono` 中英文混排，可执行下方命令安装后在「设置 → 字体设置」中切换：

```bash
mkdir -p ~/.local/share/fonts && \
curl -fL "https://github.com/lxgw/LxgwWenKai/releases/latest/download/LXGWWenKaiMono-Regular.ttf" \
  -o ~/.local/share/fonts/LXGWWenKaiMono_Regular.ttf && \
fc-cache -fv
```

### 第 3 步：下载并一键编译安装

```bash
git clone https://github.com/lopree/C3Cli.git
cd C3Cli
./publish.sh
```

看到 `✓ AntiGravity 正式版已更新完成` 就装好了！

---

## 📖 新手 1 分钟上手指南

1. **怎么启动？**
   - 在终端输入 `~/.local/bin/antigravity`（如果 `~/.local/bin` 已在环境变量里，直接输入 `antigravity` 即可）。
   - 如果你在没有图形界面的远程服务器 / SSH / 终端内使用，加上 `--inline` 参数：
     ```bash
     ~/.local/bin/antigravity --inline
     ```
2. **第一次进去怎么添加自己的项目文件夹？**
   - 点击左侧「会话」标题栏上的 **`[+]`** 按钮，可直接输入路径，或点击输入框右侧的 **`[ + ]`**（或按 `Ctrl+O`）弹出系统文件夹窗口（自动识别所有已挂载硬盘并过滤掉已存在/已归档工作区），选中回填后按 `Enter` 确认即可。
3. **常用快捷操作**：
   - 输入 `@`：自动列出当前文件夹里的文件供你引用
   - 输入 `/`：自动弹出斜杠命令菜单（如 `/btw` 顺便问一下、`/compact` 压缩长对话、`/update` 检查更新）
   - 右下角 `` 齿轮（或按 `F1`）：打开设置（换主题、改字号、切换默认模型、查看全部快捷键）
4. **以后版本更新了怎么升级？**
   进入 `C3Cli` 目录执行一行命令即可：
   ```bash
   git pull && ./publish.sh
   ```

---

## ❓ 常见问题（FAQ）

- **Q：使用这个软件需要填 API Key 吗？安全吗？**
  **A：完全不需要。** C3Cli 不收集任何数据，也不要求任何密钥，它只是调用你本机已安装的官方 `agy` 命令行工具，所有对话和登录状态都保存在你自己的 `~/.gemini/antigravity-cli/` 目录中。
- **Q：我在远程 Linux 服务器（SSH）、WSL 或 macOS 终端里能用吗？**
  **A：能用！** 默认的无边框圆角独立窗口面向 Linux 图形桌面（Wayland / X11）；在其他环境只需运行 `antigravity --inline`，就会直接在你当前的终端窗口里流畅展示完整的三栏界面。
- **Q：不想用了怎么干净卸载？会删掉我的聊天记录吗？**
  **A：绝不会动你的任何聊天记录。** 执行 `rm -rf ~/.local/share/ratatui-anticli ~/.local/bin/ratatui-anticli ~/.local/bin/antigravity` 即可彻底移除客户端程序。

---

## 🧭 文档导航

- 🤖 **[给其他用户 AI Agent 的交接与部署手册 (`AGENT_HANDOFF.md`)](./AGENT_HANDOFF.md)**：一步步指导 AI Agent 如何帮用户完成环境检测、安装、排障与二次开发。
- 🌐 **[English Documentation (`README_EN.md`)](./README_EN.md)**：Full English user guide and quickstart.
- 🛠️ **[架构与开发规范 (`GEMINI.md`)](./GEMINI.md)**：模块职责、160×42 布局约定、底层协议与单元测试要求（面向开发者与维护 Agent）。

## 开源协议 (License)

本项目基于 [MIT License](./LICENSE) 开源。
