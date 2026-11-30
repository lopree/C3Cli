#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROD_DIR="$HOME/.local/share/ratatui-anticli"
PROD_BIN="$PROD_DIR/ratatui-anticli"

cd "$REPO_DIR"
cargo build --release

mkdir -p "$PROD_DIR/assets/avatars" "$HOME/.local/bin"
install -Dm755 "$REPO_DIR/target/release/ratatui-anticli" "$PROD_BIN"
cp -rn "$REPO_DIR/assets/avatars/"* "$PROD_DIR/assets/avatars/" 2>/dev/null || true
if [ -d "$HOME/.gemini/antigravity-cli" ]; then
    install -Dm644 "$REPO_DIR/src/macos_shell.py" "$HOME/.gemini/antigravity-cli/ratatui_macos_shell.py"
fi

ln -sf "$PROD_BIN" "$HOME/.local/bin/ratatui-anticli"
ln -sf "$PROD_BIN" "$HOME/.local/bin/antigravity"

echo "✓ AntiGravity 正式版已更新完成，重开窗口即可生效"
