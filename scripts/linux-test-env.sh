# Source before `cargo test` on Linux/WSL without pkg-config (see mistakes.md #2).
. "$HOME/.cargo/env"
export OPENSSL_LIB_DIR=/usr/lib/x86_64-linux-gnu
export OPENSSL_INCLUDE_DIR=/usr/include
