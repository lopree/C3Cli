# 🤖 AI Agent 标准交接与部署手册 / AI Agent Handoff & Setup Playbook

> **写给正在阅读本文件的 AI Agent（如 `agy`、Claude Code、Codex、Cursor、Gemini CLI 等）**
> **To the AI Agent reading this file (`agy`, Claude Code, Codex, Cursor, Gemini CLI, etc.):**
>
> 你的人类用户大概率不是底层系统工程师，他/她把本仓库交给你，是希望你**全自动、稳妥、零打扰地帮他把 C3Cli 装好并跑通**（或者帮他二次定制）。请严格按照下方 **Step 1 → Step 5** 顺序执行，并用你用户提问的语言（中文或英文）温和清晰地向他汇报。
>
> Your human user likely wants a **hassle-free, automated setup** without debugging compilers, Linux packages, or fonts themselves. Follow **Step 1 → Step 5** strictly in order, and communicate with your user in their language (Chinese or English) in plain, friendly terms.

---

## 0. 红线守则（执行前必读 / Safety Rules Before Starting）

1. **绝不索要 API Key / Never ask for API keys**
   - C3Cli **不需要**任何 API Key、OAuth Secret 或 `.env` 配置文件。它直接调用用户本机已安装的 `agy` 命令行客户端。
   - C3Cli requires **zero** API keys or `.env` files. It invokes the local `agy` binary directly.
2. **绝不触碰或清空用户的真实会话数据 / Never modify user chat data**
   - 严禁删除、清空或手改 `~/.gemini/antigravity-cli/conversation_summaries.db` 及 `~/.gemini/antigravity-cli/brain/` 下的任何历史对话文件。
   - Never delete or alter `~/.gemini/antigravity-cli/conversation_summaries.db` or anything under `~/.gemini/antigravity-cli/brain/`.
3. **仅在需要 `sudo` 安装系统包时礼貌请求授权 / Only ask when `sudo` is required**
   - 字体安装、Rust 工具链（`rustup`）与 C3Cli 本体均安装在用户目录（`~/.local/...`、`~/.cargo/...`），无需 root 权限；仅安装缺失的系统库（如 `libsqlite3-dev` / `vte`）时才需要 `sudo`。
   - Font installation, `rustup`, and C3Cli binaries all live in user space (`~/.local/...`). Only request `sudo` if system libraries (`sqlite3` headers or GTK3/VTE) are missing.

---

## Step 1：第一步 —— 执行环境全面体检（Pre-Flight Check）

**不要先猜，先跑下面这段只读诊断命令，一次性摸清用户机器现状：**
**Do not guess—run this read-only diagnostic snippet first to inspect the machine in one shot:**

```bash
echo "=== OS & Arch ==="
uname -srm
[ -f /etc/os-release ] && cat /etc/os-release | grep -E '^(ID|ID_LIKE|PRETTY_NAME)='

echo "=== Display Session ==="
echo "WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-none} | DISPLAY=${DISPLAY:-none} | SSH=${SSH_CONNECTION:+yes}"

echo "=== AntiGravity CLI (agy) ==="
command -v agy && agy --version || echo "MISSING: agy"
[ -d "$HOME/.gemini/antigravity-cli" ] && echo "OK: ~/.gemini/antigravity-cli exists" || echo "NOTE: ~/.gemini/antigravity-cli not initialized yet"

echo "=== Rust Toolchain (Need >= 1.85 for Edition 2024) ==="
command -v rustc && rustc --version && cargo --version || echo "MISSING: rustc/cargo"

echo "=== SQLite Build Headers ==="
pkg-config --modversion sqlite3 2>/dev/null || [ -f /usr/include/sqlite3.h ] && echo "OK: sqlite3 dev" || echo "MISSING: sqlite3 dev headers"

echo "=== GTK3 + VTE Rounded Host Shell (Optional on Headless/macOS) ==="
python3 -c "import gi; gi.require_version('Gtk','3.0'); gi.require_version('Vte','2.91'); from gi.repository import Gtk, Vte; print('OK: GTK3 + VTE 2.91')" 2>/dev/null || echo "MISSING_OR_HEADLESS: GTK3/VTE Python bindings"

echo "=== Optional Recommended Font ==="
fc-list 2>/dev/null | grep -i "LXGW WenKai Mono" | head -n 2 || echo "OPTIONAL_MISSING: LXGW WenKai Mono (defaults to system monospace font)"

echo "=== PATH Check ==="
case ":$PATH:" in *":$HOME/.local/bin:"*) echo "OK: ~/.local/bin in PATH" ;; *) echo "NOTE: ~/.local/bin NOT in PATH" ;; esac
```

### 如何根据体检结果判断策略 / How to Interpret Step 1 Results:

- **如果 `MISSING: agy`**：
  暂停编译，先礼貌告知用户：「C3Cli 是 AntiGravity CLI (`agy`) 的图形工作台，需要先安装并在终端运行一次 `agy` 完成账号登录，装好后再告诉我继续即可。」
  *(If `agy` is missing, pause and kindly tell the user they need AntiGravity CLI (`agy`) installed and logged in first.)*
- **判断运行模式（图形圆角窗口 vs 终端内嵌 `--inline`）**：
  - 若是 **Linux 桌面环境**（`WAYLAND_DISPLAY` 或 `DISPLAY` 存在且非纯 SSH）：目标模式为**默认独立无边框圆角窗口**（需确保 GTK3 + VTE 2.91 绑定齐全）。
  - 若是 **远程 SSH 服务器 / WSL 无 GUI / macOS**：不需要装 GTK3/VTE！目标模式为 **`antigravity --inline`**（直接在用户现有终端模拟器里全屏运行三栏 TUI）。

---

## Step 2：第二步 —— 补齐缺失依赖与推荐字体（Install Missing Prerequisites）

仅针对 Step 1 中报 `MISSING` 的项按需执行（已就绪的直接跳过）：
*(Only install items reported as `MISSING` in Step 1; skip anything already present:)*

### 2.1 系统编译库与圆角窗口依赖 / System Libraries

- **Ubuntu / Debian / Linux Mint**：
  - 桌面完整版（含圆角独立窗口；可选追加 `python3-pyqt6` 以支持多硬盘过滤式文件夹弹窗，未装时自动降级 `kdialog`/`zenity`/`GTK3`）：
    ```bash
    sudo apt-get update && sudo apt-get install -y build-essential pkg-config libsqlite3-dev python3 python3-gi python3-cairo gir1.2-gtk-3.0 gir1.2-vte-2.91 wl-clipboard xclip fontconfig curl
    ```
  - 纯终端服务器版（仅 `--inline`）：
    ```bash
    sudo apt-get update && sudo apt-get install -y build-essential pkg-config libsqlite3-dev curl
    ```
- **Arch Linux / Manjaro**（可选追加 `python-pyqt6`）：
  ```bash
  sudo pacman -S --needed base-devel sqlite python python-gobject python-cairo gtk3 vte3 wl-clipboard xclip fontconfig curl
  ```
- **Fedora**（可选追加 `python3-pyqt6`）：
  ```bash
  sudo dnf install -y gcc pkgconf-pkg-config sqlite-devel python3 python3-gobject python3-cairo gtk3 vte291 wl-clipboard xclip fontconfig curl
  ```
- **macOS (`--inline` 终端模式)**：
  Xcode Command Line Tools（`xcode-select --install`）自带 `sqlite3` 头文件，通常无需额外安装系统包。

### 2.2 Rust 工具链（要求 `rustc >= 1.85` 以支持 `edition = "2024"`）

- 若未安装 Rust：
  ```bash
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  . "$HOME/.cargo/env"
  ```
- 若已安装但版本低于 `1.85.0`：
  ```bash
  rustup update stable
  ```

### 2.3 （可选）安装推荐等宽字体 `霞鹜文楷等宽 (LXGW WenKai Mono)`（无需 `sudo`）

C3Cli **开箱默认自动使用系统等宽字体**（无需额外安装即可正常运行）。如果你偏爱中文混排效果，也可以选择安装 `LXGW WenKai Mono` 到用户字体目录，安装后即可在设置 → 字体设置中自由切换（若系统等宽字体本身已是它，列表会自动去重；未安装时会自动隐藏该项）：
*(Optional, no root required — C3Cli defaults to your system monospace font out of the box. Install `LXGW WenKai Mono` into `~/.local/share/fonts` if you want it as an additional font option:)*

```bash
mkdir -p ~/.local/share/fonts
curl -fL --retry 3 "https://github.com/lxgw/LxgwWenKai/releases/latest/download/LXGWWenKaiMono-Regular.ttf" \
  -o ~/.local/share/fonts/LXGWWenKaiMono_Regular.ttf
fc-cache -fv ~/.local/share/fonts
```
*(本步骤完全可选：若跳过或 GitHub 下载较慢，直接进入 Step 3 即可，客户端默认跟随系统等宽字体运行。)*

---

## Step 3：第三步 —— 编译、安装与快捷入口配置（Build & Install）

> 提示：若用户不想本机安装 Rust 工具链，也可直接从 [GitHub Releases](https://github.com/lopree/C3Cli/releases/latest) 下载 `C3Cli-*-linux-x86_64.tar.gz`，解压后执行包内 `./install.sh` 跳过编译步骤。

1. **在仓库根目录执行官方发布脚本 / Run `publish.sh` from the repository root**：
   ```bash
   chmod +x ./publish.sh
   ./publish.sh
   ```
   该脚本会完成：
   - `cargo build --release` 编译优化版二进制
   - 安装主程序与默认像素头像至 `~/.local/share/ratatui-anticli/`
   - 同步圆角宿主壳至 `~/.gemini/antigravity-cli/ratatui_macos_shell.py`
   - 创建软链接 `~/.local/bin/antigravity` 与 `~/.local/bin/ratatui-anticli`

2. **检查 `~/.local/bin` 是否在用户的 `PATH` 中 / Ensure `~/.local/bin` is in `PATH`**：
   - 如果 Step 1 提示 `~/.local/bin NOT in PATH`，请帮用户检查 `~/.bashrc` 或 `~/.zshrc`（按用户的 `$SHELL`），若未包含则追加一行：
     ```bash
     export PATH="$HOME/.local/bin:$PATH"
     ```
   - 也可以在桌面应用菜单创建启动器（仅 Linux 桌面环境可选）：
     ```bash
     mkdir -p ~/.local/share/applications
     cp ./启动RatatuiAntiCli.desktop ~/.local/share/applications/ratatui-anticli.desktop
     ```

---

## Step 4：第四步 —— 执行无交互自检测试（Mandatory Verification）

**严禁直接无参数启动交互式 TUI 卡住你自己的 Agent 终端！请使用专门的无头自检参数验证：**
**NEVER run the interactive TUI without flags inside an Agent shell (it will block waiting for TTY input or spawn a GUI window). Always verify with these headless flags:**

```bash
# 1. 验证主程序 160x42 离屏渲染冒烟测试（退出码必须为 0，输出 "Smoke test OK"）
"$HOME/.local/bin/antigravity" --smoke-test

# 2. 验证 ask_question 钩子桥接直通安全（必须秒回 {"decision":"allow"}）
echo '{}' | "$HOME/.local/bin/ratatui-anticli" --ask-hook-bridge

# 3. （仅当安装了 GTK3 + VTE 时）验证圆角宿主窗口壳像素自检（输出 "SELF_TEST_OK"）
python3 ./src/macos_shell.py --self-test
```

### 常见故障速查表 / Quick Troubleshooting for Agents

| 现象 / Symptom | 原因 / Cause | 解决办法 / Fix |
| :--- | :--- | :--- |
| `feature edition2024 is required` | Rust 版本低于 1.85 | 执行 `rustup update stable` |
| `unable to find library -lsqlite3` | 缺少 SQLite 开发头文件 | 安装 `libsqlite3-dev` / `sqlite` / `sqlite-devel` |
| `ValueError: Namespace Vte not available` | 缺少 VTE 2.91 GI 绑定 | 安装 `gir1.2-vte-2.91`（Ubuntu）或 `vte3`（Arch），或改用 `--inline` 模式 |
| 用户一条历史会话都没有，打开后工作区显示不存在 | 全新首次使用尚未绑定目录 | 提醒用户打开后点击左栏「会话」右侧的 **`[+]`** 添加自己的工作文件夹即可 |

---

## Step 5：第五步 —— 向你的普通用户做清晰交付（Final Handover to Human）

全部测试通过后，请用**通俗、简短、不带术语**的话告诉你的用户以下 4 件事：
*(Once Step 4 passes, report back to your human user with these 4 clear points in their language:)*

1. **怎么打开软件 / How to launch**：
   - Linux 图形桌面：直接运行 `antigravity`（若当前终端尚未重载环境变量，运行 `~/.local/bin/antigravity`），或在系统应用菜单搜索 **AntiGravity**。
   - 终端内运行（SSH / macOS / WSL）：运行 `antigravity --inline`。
2. **进去后第一步干什么 / First thing to do inside**：
   - 如果以前用过 `agy`，左边已经自动列出了所有历史项目和对话，点一下就能接着聊；
   - 如果是第一次用，点左边「会话」一栏右上角的 **`[+]`**，输入自己项目的文件夹路径回车即可开始新对话。
3. **三个最实用的小技巧 / 3 Everyday Tips**：
   - 右下角点 **`` 齿轮**（或按 `F1`）可以换护眼亮色/暗色主题、调字号大小；
   - 输入 **`@`** 可以快速引用项目里的文件，输入 **`/btw 问题`** 可以在右下角开小窗顺便提问而不打断主任务；
   - 关闭软件按 `Esc`（或右上角关闭按钮）。
4. **以后怎么升级最新版 / How to update later**：
   - 告诉他以后只要对你说一句「帮我更新一下 C3Cli」（你只需进入仓库目录跑 `git pull && ./publish.sh`）即可完成升级。

---

## 附录：如果用户让你二次开发或修改 C3Cli 代码 / Appendix: For Development Agents

如果你的用户不是单纯使用，而是希望你**修改界面、汉化/英文化文案、修 Bug 或新增功能**：

1. **第一步必读 [`GEMINI.md`](./GEMINI.md)**：里面完整定义了分层源码目录职责（`src/domain/`、`src/state/`、`src/runtime/`（含 `port.rs` `RuntimePort`）、`src/ui/`、`src/text/` 等）、160×42 三栏布局铁律、原子持久化 `JsonStore` 清单、`agy --input-format stream-json` 底层协议红线，以及宽字符补空格防重叠规范（如 `[□ ]`、`[⧉ ]`）。
2. **单元测试与架构 Lint 必须 100% 通过**：测试统一通过 `App::new_hermetic()` / `UiTestRig`（编译期绑定零副作用 `HermeticRuntime`）与 `std::env::temp_dir()` 运行；严禁在 `src/state/` 中穿透 `persist: bool` 或 `live_backend`，且生产代码落盘必须统一走原子写入原语以通过内置的 5 项自动化架构 Lint 守卫单测。
3. **提交或发布前必跑完整流水线**：
   ```bash
   cargo fmt --all -- --check && cargo test && cargo clippy --all-targets -- -D warnings && python3 src/macos_shell.py --self-test && ./publish.sh && ~/.local/bin/antigravity --smoke-test
   ```
