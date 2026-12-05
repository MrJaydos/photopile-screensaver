#!/usr/bin/env bash
# Type-check the Windows build (all #[cfg(windows)] code, windows-sys, winreg,
# Tauri's Windows backend) from Linux/WSL without MSVC. See mistakes.md #6.
#
# `cargo check` never links, so the Windows resource compiler only has to
# *pretend* to work: a stub that identifies as llvm-rc and writes an empty
# output file. Real .scr builds happen on Windows via build-scr.ps1 (rc.exe).
set -euo pipefail
cd "$(dirname "$0")/.."
. "$HOME/.cargo/env"
shim_dir="$(mktemp -d)"
trap 'rm -rf "$shim_dir"' EXIT
cat > "$shim_dir/llvm-rc" <<'SHIM'
#!/usr/bin/env bash
# Fake llvm-rc for cargo check only.
if [[ " $* " == *" /? "* ]]; then echo "OVERVIEW: Resource Converter"; echo "  /no-preprocess"; exit 0; fi
out=""; prev=""
for a in "$@"; do [[ "$prev" == "/fo" ]] && out="$a"; prev="$a"; done
[[ -n "$out" ]] && : > "$out"
exit 0
SHIM
chmod +x "$shim_dir/llvm-rc"
[[ -d dist ]] || npm run build
RC="$shim_dir/llvm-rc" cargo check -p photopile --target x86_64-pc-windows-msvc "$@"
