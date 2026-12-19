# C3Cli — Three-Pane Desktop Workspace for AntiGravity (`agy`)

<p align="center">
  <a href="https://github.com/lopree/C3Cli/actions/workflows/ci.yml"><img src="https://github.com/lopree/C3Cli/actions/workflows/ci.yml/badge.svg" alt="CI Status"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-green.svg" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Rust-2024_Edition-orange.svg" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Platform-Linux_(Wayland_%2F_X11)_%7C_Terminal-blue.svg" alt="Platform">
</p>

<p align="center">
  <strong>🌐 Language: <a href="./README.md">简体中文</a> | English</strong>
  &nbsp;·&nbsp;
  <strong>🤖 <a href="./AGENT_HANDOFF.md">Agent Handoff & Automated Setup Guide</a></strong>
</p>

---

## What Is C3Cli? (In Plain English)

If you already use **AntiGravity CLI (`agy`)**, you know how powerful it is—and how tiring it gets to juggle raw terminal tabs, hunt down old conversations, check remaining quota, or find files the AI just created.

**C3Cli wraps `agy` in a clean, fast, three-pane visual workspace.**

- **Zero API keys, zero re-login**: Directly reuses your existing `agy` login and conversation history on your machine.
- **Everything in one glance**: Projects & session history on the left, live Markdown chat & step-by-step progress in the center, and token heatmaps, conversation outline bookmarks, and modified files on the right.
- **Frameless rounded window or inline terminal**: Opens as a sleek rounded desktop window on Linux (Wayland/X11 via GTK3 + VTE), or runs directly inside any terminal emulator anywhere with `--inline`.

---

## 🚀 Easiest Way to Install: Let Your AI Agent Do It!

**You don't need to figure out Linux packages or Rust build commands yourself.**
Just open your favorite AI coding assistant (`agy`, Claude Code, Cursor, Codex, etc.), paste the prompt below, and your Agent will read [`AGENT_HANDOFF.md`](./AGENT_HANDOFF.md) and set everything up for you step by step:

```text
Please install and set up https://github.com/lopree/C3Cli for me:
1. Clone the repository to ~/C3Cli (or my usual projects folder) and read AGENT_HANDOFF.md first.
2. Follow AGENT_HANDOFF.md step by step: check my OS environment, agy CLI login, Rust toolchain, and GUI shell dependencies.
3. Install any missing dependencies (C3Cli defaults to the system monospace font; "LXGW WenKai Mono" is optional), build and install C3Cli, and run all verification smoke tests.
4. When finished, explain in plain language how I can launch and use it.
```

---

## Workspace Overview

```text
┌─ AntiGravity ─────────────────────────────────────────── [ CLI ]  [ 󰖰 ] [ 󰖯 ] [ 󰖭 ] ─┐
│ ┌─ Global Config ──────┐ ┌─ Session Title · ● Waiting / ⠋ Working / · Idle ─────────┐ │
│ │ Rules · Skills · MCP │ │                                                          │ │
│ │ About Me             │ │  👤 You   2026-12-06 12:00                               │ │
│ ├─ Pinned (2)      [▾] ┤ │  Help me organize docs and check all unit tests...       │ │
│ │ 📌 Key chat / folder │ │                                                          │ │
│ ├─ Sessions [🔍][+][󰈲] ┤ │  🤖 AntiGravity                                          │ │
│ │ ▼ my-project         │ │  ┌─ Live Steps ────────────────────────────────────────┐ │ │
│ │   ⠋ Active session   │ │  │ ✓ Check repo status  │  ▶ Write bilingual README... │ │ │
│ │   󰍛 Warm-pool ready  │ │  └─────────────────────────────────────────────────────┘ │ │
│ │   [?] Needs answer   │ │                                                          │ │
│ │ ▸ Archive (3)   [+]  │ │                                                          │ │
│ ├─ TODO │ FX │ Cron ───┤ ├─ Composer (Drag-select, right-click, @file, /commands) ──┤ │
│ │ □ Daily tasks        │ │  Type your message here and press Enter...               │ │
│ └──────────────────────┘ └──────────────────────────────────────────────────────────┘ │
│                          ┌─ Token Stats [Heatmap │ Session │ Today │ Total] ────────┐ │
│                          │  Monthly calendar heatmap & token breakdown              │ │
│                          ├─ Outline │ Changes & Artifacts (4) ──────────────────────┤ │
│                          │  Click any turn to jump back; click any file to open     │ │
│                          ├─ Side Question (/btw) ───────────────────────────────────┤ │
│                          │  Ask quick side questions without interrupting main work │ │
│                          └──────────────────────────────────────────────────────────┘ │
└─ Date · CPU / Memory ───────────────────────────────────────── your@email.com   ─────┘
```

### 6 Everyday Features Users Love

1. **Multi-Session Parallel Work & Smart Filters**: Run multiple conversations in the background at once. Click the filter button `[󰈲]` to view **Working**, **Memory-Resident (`󰍛`)**, or **Recently Active** sessions, and right-click idle warm processes to free memory anytime.
2. **Interactive Choice Popups (`ask_question`)**: When the AI needs your input on multiple-choice questions, a clean modal pops right up—click or press Enter to pick an option (or type a custom answer). Background sessions show a `[?]` badge when waiting for you.
3. **Non-Blocking Side Questions (`/btw`)**: While your main conversation is busy working, type `/btw your question` to pop open a small side card on the bottom-right without interrupting the main task.
4. **Clickable Conversation Outline & Deliverables**: Jump straight to any earlier turn in long chats (and rename outline items as bookmarks), or click any generated/edited file on the right panel to open it immediately.
5. **Dedicated Pinned Section & Workspace Folder Archiving**: Pin either individual chats or entire project folders into a dedicated collapsible Pinned panel at the top (auto-hidden when empty). Right-click finished chats or an entire workspace folder to archive it into bottom virtual folders (automatically consolidating any previously archived chats from that workspace, with one-click folder restore).
6. **8 Eye-Friendly Dark & Light Themes**: Click the bottom-right gear `` (`F1`) to switch between curated dark and warm-paper light themes and adjust font size on the fly.

---

## 📦 Prebuilt Release Package (Zero-Compile Linux `x86_64`)

Prefer not to install the Rust toolchain? Download the latest `C3Cli-v*-linux-x86_64.tar.gz` from [**GitHub Releases**](https://github.com/lopree/C3Cli/releases/latest), extract it, and run the included installer:

```bash
tar -xzf C3Cli-*-linux-x86_64.tar.gz
cd C3Cli-*-linux-x86_64
./install.sh
```

*(Requires an existing logged-in `agy` CLI plus `sqlite3` and GTK3/VTE runtime bindings for the rounded desktop window.)*

---

## 🛠️ Manual Installation (3 Simple Steps)

> **Prerequisite**: You already have `agy` (AntiGravity CLI) installed and logged in (`agy --version` works in your terminal).

### Step 1: Install System Packages

Pick the command for your Linux distribution:

- **Ubuntu / Debian / Linux Mint**:
  ```bash
  sudo apt-get update && sudo apt-get install -y git curl build-essential pkg-config libsqlite3-dev python3 python3-gi python3-cairo gir1.2-gtk-3.0 gir1.2-vte-2.91 wl-clipboard xclip
  ```
- **Arch Linux / Manjaro**:
  ```bash
  sudo pacman -S --needed git curl base-devel sqlite python python-gobject python-cairo gtk3 vte3 wl-clipboard xclip
  ```
- **Fedora**:
  ```bash
  sudo dnf install -y git curl gcc pkgconf-pkg-config sqlite-devel python3 python3-gobject python3-cairo gtk3 vte291 wl-clipboard xclip
  ```

*(Don't have Rust yet? Run: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source "$HOME/.cargo/env"`)*

### Step 2 (Optional): Install the Recommended Font (`LXGW WenKai Mono`)

> C3Cli **defaults to your system monospace font out of the box** — you can skip straight to Step 3. If you'd like `LXGW WenKai Mono` as an optional CJK-aligned font in **Settings → Font**, install it below:

```bash
mkdir -p ~/.local/share/fonts && \
curl -fL "https://github.com/lxgw/LxgwWenKai/releases/latest/download/LXGWWenKaiMono-Regular.ttf" \
  -o ~/.local/share/fonts/LXGWWenKaiMono_Regular.ttf && \
fc-cache -fv
```

### Step 3: Clone & Install

```bash
git clone https://github.com/lopree/C3Cli.git
cd C3Cli
./publish.sh
```

---

## 📖 1-Minute Quickstart

1. **Launch C3Cli**:
   - Desktop rounded window (Linux Wayland/X11): run `~/.local/bin/antigravity` (or simply `antigravity` if `~/.local/bin` is in your `PATH`).
   - Inside your existing terminal (SSH, WSL, macOS, or tiling WMs):
     ```bash
     ~/.local/bin/antigravity --inline
     ```
2. **Start a conversation in your project folder**:
   - Click **`[+]`** on the left "Sessions" header, then type a path or click the inline **`[ + ]`** button (or `Ctrl+O`) to open the system folder picker across all mounted drives (existing and archived workspaces are hidden automatically), and press Enter to mount it.
3. **Handy shortcuts**:
   - Type `@` to attach/reference files from your project folder.
   - Type `/` to open slash-command autocomplete (`/btw`, `/compact`, `/update`, etc.).
   - Click the bottom-right gear `` (or press `F1`) to change themes, font size, or models, and view all shortcuts.
4. **Update to the latest version anytime**:
   ```bash
   cd C3Cli && git pull && ./publish.sh
   ```

---

## ❓ FAQ

- **Do I need an API key? Is my data safe?**
  **No API key needed.** C3Cli never touches external servers on its own or stores credentials—it drives your local `agy` binary directly, keeping all conversations and login state safely inside your local `~/.gemini/antigravity-cli/`.
- **Is the UI text in Chinese?**
  Currently, several built-in labels (such as settings tabs and context menus) are in Chinese while status badges (`Waiting` / `Working` / `Idle`), slash commands, and all AI conversations follow whatever language you write in.
- **How do I uninstall C3Cli? Will it delete my chat history?**
  Your chat history is **never** deleted. Simply run `rm -rf ~/.local/share/ratatui-anticli ~/.local/bin/ratatui-anticli ~/.local/bin/antigravity` to remove the client binary cleanly.

---

## 🧭 Documentation Map

- 🤖 **[Agent Handoff & Setup Playbook (`AGENT_HANDOFF.md`)](./AGENT_HANDOFF.md)**: Step-by-step instructions written specifically for another user's AI Agent to install, verify, troubleshoot, or customize C3Cli.
- 🇨🇳 **[简体中文主页 (`README.md`)](./README.md)**: Chinese user guide and quickstart.
- 🛠️ **[Architecture & Engineering Rules (`GEMINI.md`)](./GEMINI.md)**: Internal module map, layout invariants, protocol rules, and hermetic unit-test requirements.

## License

Released under the [MIT License](./LICENSE).
