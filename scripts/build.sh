#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$PROJECT_ROOT/dist"
BUILD_DIR="$PROJECT_ROOT/build"
WSL_BRIDGE_DIR="$PROJECT_ROOT/vendor/windows/wsl-bridge"

# Auto-detect shared /opt/rust toolchain when rustup is not on default PATH.
if [[ -z "${RUSTUP_HOME:-}" && -d "/opt/rust/rustup" ]]; then
  export RUSTUP_HOME="/opt/rust/rustup"
fi
if [[ -z "${CARGO_HOME:-}" ]]; then
  if [[ -d "$HOME/.cargo" || ! -w "/opt/rust/cargo" ]]; then
    export CARGO_HOME="$HOME/.cargo"
  elif [[ -d "/opt/rust/cargo" ]]; then
    export CARGO_HOME="/opt/rust/cargo"
  fi
fi

export PATH="$HOME/.cargo/bin:/opt/rust/cargo/bin:/opt/sdk/aarch64-linux-musl/bin:/opt/sdk/aarch64-linux-musl-cross/bin:/opt/sdk/aarch64-none-linux-gnu/bin:$HOME/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"

cd "$PROJECT_ROOT"

TARGET_SET="host"
JOBS="$(nproc 2>/dev/null || echo 4)"
DO_CLEAN=0
DO_TEST=0
TEST_ONLY=0
CHECK_ENV=0
REUSE_WSL_BRIDGE=0
SKIP_WSL_BRIDGE=0
ALLOW_DIRTY=0
STATIC_LINUX=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target|-t)
      TARGET_SET="${2:-host}"
      shift 2
      ;;
    --architecture|-a)
      # Legacy compatibility with build-cross.sh (`x64`, `x86`, `all`).
      case "${2:-all}" in
        x64) TARGET_SET="win-x64" ;;
        x86) TARGET_SET="win-x86" ;;
        all) TARGET_SET="windows" ;;
        *)
          echo "Unsupported legacy --architecture '${2:-}' (use --target <host|linux-x64|linux-arm64|win-x64|win-x86|linux|windows|all>)" >&2
          exit 2
          ;;
      esac
      shift 2
      ;;
    --jobs|-j)
      JOBS="${2:-$JOBS}"
      shift 2
      ;;
    --clean)
      DO_CLEAN=1
      shift
      ;;
    --test)
      DO_TEST=1
      shift
      ;;
    --test-only)
      DO_TEST=1
      TEST_ONLY=1
      shift
      ;;
    --check-env)
      CHECK_ENV=1
      shift
      ;;
    --no-wsl-bridge)
      REUSE_WSL_BRIDGE=1
      shift
      ;;
    --skip-wsl-bridge)
      SKIP_WSL_BRIDGE=1
      shift
      ;;
    --allow-dirty)
      ALLOW_DIRTY=1
      shift
      ;;
    --gnu-linux)
      STATIC_LINUX=0
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: scripts/build.sh [options]

DropbearPlus unified multi-platform build & test driver for:
  - Linux -> Linux    (scripts/linux/build.sh  or  --target linux-x64|linux-arm64|linux)
  - Linux -> Windows  (scripts/windows/build-from-linux.sh  or  --target win-x64|win-x86|windows)
  - Combined matrix   (--target all)

For native Windows -> Windows builds (no WSL required), use:
  powershell -ExecutionPolicy Bypass -File scripts/windows/build.ps1

All host tests, Linux targets, wsl-bridge, and Windows targets share ONE Cargo cache:
  ${CARGO_TARGET_DIR:-${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target}

Options:
  -t, --target <spec>     Target set (default: host):
                            host        Native host release binary (linux-x64 on x86_64 Linux)
                            linux-x64   Linux x86_64 release binary (musl static if musl-gcc present)
                            linux-arm64 Linux aarch64 release binary (musl static)
                            linux       All Linux targets (linux-x64 + linux-arm64)
                            win-x64     Windows x64 release binary (+ embedded wsl-bridge)
                            win-x86     Windows x86 release binary (+ embedded wsl-bridge)
                            windows     All Windows targets (win-x64 + win-x86)
                            all         All Linux + Windows targets
  -a, --architecture <x64|x86|all>  Legacy Windows-only alias for build-cross.sh compatibility
  -j, --jobs <N>          Parallel Cargo jobs (default: nproc)
      --check-env         Report installed toolchains/targets for Linux & Windows builds and exit
      --test              Run host unit tests (cargo test --lib --bins) before building
      --test-only         Run host unit tests only
      --clean             Remove dist/ and unified Cargo cache before running
      --no-wsl-bridge     Reuse cached wsl-bridge.exe if present; otherwise build standalone
      --skip-wsl-bridge   Always build Windows targets without embedding wsl-bridge.exe
      --gnu-linux         Build linux-x64 against glibc (x86_64-unknown-linux-gnu) instead of musl
      --allow-dirty       Allow building release artifacts from uncommitted working tree (dev only)
  -h, --help              Show this help
EOF
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

case "$TARGET_SET" in
  host|linux-x64|linux-arm64|linux|win-x64|win-x86|windows|all) ;;
  *)
    echo "Unsupported target set '$TARGET_SET'" >&2
    exit 2
    ;;
esac

TARGETS=()
case "$TARGET_SET" in
  host)
    case "$(uname -s):$(uname -m)" in
      Linux:x86_64)  TARGETS=("linux-x64") ;;
      Linux:aarch64) TARGETS=("linux-arm64") ;;
      *)             TARGETS=("linux-x64") ;;
    esac
    ;;
  linux-x64|linux-arm64|win-x64|win-x86) TARGETS=("$TARGET_SET") ;;
  linux)   TARGETS=("linux-x64" "linux-arm64") ;;
  windows) TARGETS=("win-x64" "win-x86") ;;
  all)     TARGETS=("linux-x64" "linux-arm64" "win-x64" "win-x86") ;;
esac

RUSTUP_BIN=""
if command -v rustup >/dev/null 2>&1; then
  RUSTUP_BIN="$(command -v rustup)"
elif [[ -x "/opt/rust/cargo/bin/rustup" ]]; then
  RUSTUP_BIN="/opt/rust/cargo/bin/rustup"
fi

INSTALLED_TARGETS=""
if [[ -n "$RUSTUP_BIN" ]]; then
  INSTALLED_TARGETS="$("$RUSTUP_BIN" target list --installed 2>/dev/null || true)"
else
  SYSROOT="$(rustc --print sysroot 2>/dev/null || true)"
  if [[ -n "$SYSROOT" && -d "$SYSROOT/lib/rustlib" ]]; then
    INSTALLED_TARGETS="$(find "$SYSROOT/lib/rustlib" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' 2>/dev/null | grep -v '^etc$' | sort || true)"
  fi
fi

has_rust_target() {
  local triple="$1"
  grep -Fxq "$triple" <<<"$INSTALLED_TARGETS"
}

has_musl_gcc() {
  command -v x86_64-linux-musl-gcc >/dev/null 2>&1 || command -v musl-gcc >/dev/null 2>&1
}

has_libclang() {
  compgen -G "/usr/lib/llvm-*/lib/libclang*.so*" >/dev/null 2>&1 \
    || compgen -G "/usr/lib/*/libclang*.so*" >/dev/null 2>&1 \
    || [[ -n "${LIBCLANG_PATH:-}" ]]
}

has_arm64_musl_gcc() {
  command -v aarch64-linux-musl-gcc >/dev/null 2>&1 && command -v aarch64-linux-musl-ar >/dev/null 2>&1
}

has_arm64_gnu_gcc() {
  if command -v aarch64-linux-gnu-gcc >/dev/null 2>&1 && command -v aarch64-linux-gnu-ar >/dev/null 2>&1 && [[ -f /usr/aarch64-linux-gnu/include/stdio.h ]]; then
    return 0
  fi
  if command -v aarch64-none-linux-gnu-gcc >/dev/null 2>&1 && command -v aarch64-none-linux-gnu-ar >/dev/null 2>&1; then
    return 0
  fi
  return 1
}

check_target_ready() {
  local t="$1"
  local ok=0
  case "$t" in
    linux-x64)
      if [[ "$STATIC_LINUX" -eq 1 ]] && has_rust_target "x86_64-unknown-linux-musl" && has_musl_gcc; then
        echo "  [OK]   linux-x64   (static musl: x86_64-unknown-linux-musl)"
      elif has_rust_target "x86_64-unknown-linux-gnu"; then
        if [[ "$STATIC_LINUX" -eq 1 ]]; then
          echo "  [OK]   linux-x64   (fallback gnu: x86_64-unknown-linux-gnu; install musl-tools for static musl)"
        else
          echo "  [OK]   linux-x64   (gnu: x86_64-unknown-linux-gnu)"
        fi
      else
        echo "  [MISS] linux-x64   (missing rust-std x86_64-unknown-linux-gnu / x86_64-unknown-linux-musl)"
        ok=1
      fi
      ;;
    linux-arm64)
      if [[ "$STATIC_LINUX" -eq 1 ]] && has_rust_target "aarch64-unknown-linux-musl" && has_arm64_musl_gcc; then
        echo "  [OK]   linux-arm64 (static musl: aarch64-unknown-linux-musl via $(command -v aarch64-linux-musl-gcc))"
      elif has_rust_target "aarch64-unknown-linux-gnu" && has_arm64_gnu_gcc; then
        echo "  [OK]   linux-arm64 (gnu: aarch64-unknown-linux-gnu; install aarch64-linux-musl-cross in /opt/sdk for static musl)"
      else
        local missing=()
        has_rust_target "aarch64-unknown-linux-musl" || missing+=("rust-std:aarch64-unknown-linux-musl")
        if ! has_arm64_musl_gcc; then
          missing+=("aarch64-linux-musl-cross(/opt/sdk/aarch64-linux-musl)")
        fi
        echo "  [MISS] linux-arm64 (missing: ${missing[*]})"
        ok=1
      fi
      ;;
    win-x64)
      local missing=()
      has_rust_target "x86_64-pc-windows-gnu" || missing+=("rust-std:x86_64-pc-windows-gnu")
      command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 || missing+=("gcc-mingw-w64-x86-64")
      command -v x86_64-w64-mingw32-ar >/dev/null 2>&1 || missing+=("binutils-mingw-w64-x86-64")
      if [[ ${#missing[@]} -eq 0 ]]; then
        echo "  [OK]   win-x64     (cross mingw-w64: x86_64-pc-windows-gnu)"
      else
        echo "  [MISS] win-x64     (missing: ${missing[*]})"
        ok=1
      fi
      ;;
    win-x86)
      local missing=()
      has_rust_target "i686-pc-windows-gnu" || missing+=("rust-std:i686-pc-windows-gnu")
      command -v i686-w64-mingw32-gcc >/dev/null 2>&1 || missing+=("gcc-mingw-w64-i686")
      command -v i686-w64-mingw32-ar >/dev/null 2>&1 || missing+=("binutils-mingw-w64-i686")
      has_libclang || missing+=("libclang-dev")
      if [[ ${#missing[@]} -eq 0 ]]; then
        echo "  [OK]   win-x86     (cross mingw-w64 + bindgen: i686-pc-windows-gnu)"
      else
        echo "  [MISS] win-x86     (missing: ${missing[*]})"
        ok=1
      fi
      ;;
  esac
  return "$ok"
}

print_install_hints() {
  local miss_rust=()
  local miss_apt=()
  local miss_arm64_musl=0
  for t in "${TARGETS[@]}"; do
    case "$t" in
      linux-x64)
        has_rust_target "x86_64-unknown-linux-musl" || miss_rust+=("x86_64-unknown-linux-musl")
        has_musl_gcc || miss_apt+=("musl-tools")
        ;;
      linux-arm64)
        has_rust_target "aarch64-unknown-linux-musl" || miss_rust+=("aarch64-unknown-linux-musl")
        if ! has_arm64_musl_gcc; then
          miss_arm64_musl=1
        fi
        ;;
      win-x64)
        has_rust_target "x86_64-pc-windows-gnu" || miss_rust+=("x86_64-pc-windows-gnu")
        command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 || miss_apt+=("gcc-mingw-w64-x86-64")
        command -v x86_64-w64-mingw32-ar >/dev/null 2>&1 || miss_apt+=("binutils-mingw-w64-x86-64")
        ;;
      win-x86)
        has_rust_target "i686-pc-windows-gnu" || miss_rust+=("i686-pc-windows-gnu")
        command -v i686-w64-mingw32-gcc >/dev/null 2>&1 || miss_apt+=("gcc-mingw-w64-i686")
        command -v i686-w64-mingw32-ar >/dev/null 2>&1 || miss_apt+=("binutils-mingw-w64-i686")
        has_libclang || miss_apt+=("clang" "libclang-dev")
        ;;
    esac
  done
  echo "Install missing components:"
  if [[ ${#miss_rust[@]} -gt 0 ]]; then
    echo "  Rust targets : ${RUSTUP_BIN:-rustup} target add ${miss_rust[*]}"
  fi
  if [[ ${#miss_apt[@]} -gt 0 ]]; then
    echo "  Debian/Kali  : sudo apt-get install ${miss_apt[*]}"
  fi
  if [[ "$miss_arm64_musl" -eq 1 ]]; then
    echo "  ARM64 musl   : Download Bootlin aarch64--musl--stable-2026.08-1.tar.xz into /opt/sdk/aarch64-linux-musl (see .github/workflows/release.yml)"
  fi
}

if [[ "$CHECK_ENV" -eq 1 ]]; then
  echo "=== DropbearPlus Build Environment Check ($(uname -s)/$(uname -m)) ==="
  echo "  rustc       : $(rustc --version)"
  echo "  cargo       : $(cargo --version)"
  echo "  rustup      : ${RUSTUP_BIN:-not found (sysroot scan used)}"
  echo "  RUSTUP_HOME : ${RUSTUP_HOME:-<default>}"
  echo "  CARGO_HOME  : ${CARGO_HOME:-<default>}"
  if has_rust_target "x86_64-unknown-linux-musl"; then
    echo "  wsl-broker  : [OK]   x86_64-unknown-linux-musl ready (checked-in fallback also present)"
  elif [[ -s "$WSL_BRIDGE_DIR/src/broker-linux.bin" ]]; then
    echo "  wsl-broker  : [OK]   using checked-in vendor/windows/wsl-bridge/src/broker-linux.bin"
  else
    echo "  wsl-broker  : [MISS] missing x86_64-unknown-linux-musl and broker-linux.bin"
  fi
  echo "Targets:"
  failed=0
  for t in linux-x64 linux-arm64 win-x64 win-x86; do
    if ! check_target_ready "$t"; then
      for req in "${TARGETS[@]}"; do
        if [[ "$req" == "$t" ]]; then
          failed=1
        fi
      done
    fi
  done
  if [[ "$TARGET_SET" == "host" && "$failed" -eq 0 ]]; then
    echo "Tip: pass --check-env --target all to validate every Linux & Windows target."
  fi
  if [[ "$failed" -ne 0 ]]; then
    echo ""
    print_install_hints
    exit 1
  fi
  exit 0
fi

# Classify build matrix mode for logs and build-manifest.json.
NEED_LINUX=0
NEED_WINDOWS=0
for t in "${TARGETS[@]}"; do
  case "$t" in
    linux-*) NEED_LINUX=1 ;;
    win-*)   NEED_WINDOWS=1 ;;
  esac
done
if [[ "$NEED_LINUX" -eq 1 && "$NEED_WINDOWS" -eq 1 ]]; then
  BUILD_MODE="linux-to-all"
elif [[ "$NEED_WINDOWS" -eq 1 ]]; then
  BUILD_MODE="linux-to-windows"
else
  BUILD_MODE="linux-to-linux"
fi

# Preflight selected targets before compiling anything (unless --test-only).
if [[ "$TEST_ONLY" -eq 0 ]]; then
  preflight_fail=0
  echo "=== Preflight check ($BUILD_MODE: ${TARGETS[*]}) ==="
  for t in "${TARGETS[@]}"; do
    check_target_ready "$t" || preflight_fail=1
  done
  if [[ "$preflight_fail" -ne 0 ]]; then
    echo "" >&2
    print_install_hints >&2
    exit 1
  fi
fi

require_clean_commit() {
  local head changes
  head=$(git rev-parse --verify HEAD) || { echo "Commit the project before building." >&2; exit 1; }
  changes=$(git status --porcelain --untracked-files=all) || exit 1
  if [[ -n "$changes" || "$head" != "$DROPBEAR_PLUS_GIT_REVISION" ]]; then
    echo "Release blocked: commit all changes with git commit (or pass --allow-dirty for local dev builds)." >&2
    printf '%s\n' "$changes" | sed -n '1,12p' >&2
    exit 1
  fi
}

unset DROPBEAR_PLUS_GIT_REVISION DROPBEAR_GIT_REVISION DROPBEAR_ALLOW_DIRTY
if [[ "$TEST_ONLY" -eq 0 ]]; then
  DROPBEAR_PLUS_GIT_REVISION=$(git rev-parse --verify HEAD)
  export DROPBEAR_PLUS_GIT_REVISION
  export DROPBEAR_GIT_REVISION="$DROPBEAR_PLUS_GIT_REVISION"
  if [[ "$ALLOW_DIRTY" -eq 1 ]]; then
    export DROPBEAR_ALLOW_DIRTY=1
    if [[ -n "$(git status --porcelain --untracked-files=all)" ]]; then
      export DROPBEAR_PLUS_GIT_REVISION="${DROPBEAR_PLUS_GIT_REVISION}.dirty"
      export DROPBEAR_GIT_REVISION="$DROPBEAR_PLUS_GIT_REVISION"
    fi
  else
    require_clean_commit
  fi
  echo "Git revision: $DROPBEAR_PLUS_GIT_REVISION"
fi

export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="x86_64-w64-mingw32-gcc"
export CC_x86_64_pc_windows_gnu="x86_64-w64-mingw32-gcc"
export AR_x86_64_pc_windows_gnu="x86_64-w64-mingw32-ar"

export CARGO_TARGET_I686_PC_WINDOWS_GNU_LINKER="i686-w64-mingw32-gcc"
export CC_i686_pc_windows_gnu="i686-w64-mingw32-gcc"
export AR_i686_pc_windows_gnu="i686-w64-mingw32-ar"
export BINDGEN_EXTRA_CLANG_ARGS_i686_pc_windows_gnu="--target=i686-w64-mingw32 -I/usr/i686-w64-mingw32/include"

if has_arm64_musl_gcc; then
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="aarch64-linux-musl-gcc"
  export CC_aarch64_unknown_linux_musl="aarch64-linux-musl-gcc"
  export AR_aarch64_unknown_linux_musl="aarch64-linux-musl-ar"
else
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="aarch64-linux-gnu-gcc"
  export CC_aarch64_unknown_linux_musl="aarch64-linux-gnu-gcc"
  export AR_aarch64_unknown_linux_musl="aarch64-linux-gnu-ar"
fi
if command -v aarch64-none-linux-gnu-gcc >/dev/null 2>&1 && command -v aarch64-none-linux-gnu-ar >/dev/null 2>&1; then
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="aarch64-none-linux-gnu-gcc"
  export CC_aarch64_unknown_linux_gnu="aarch64-none-linux-gnu-gcc"
  export AR_aarch64_unknown_linux_gnu="aarch64-none-linux-gnu-ar"
elif command -v aarch64-linux-gnu-gcc >/dev/null 2>&1 && command -v aarch64-linux-gnu-ar >/dev/null 2>&1; then
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="aarch64-linux-gnu-gcc"
  export CC_aarch64_unknown_linux_gnu="aarch64-linux-gnu-gcc"
  export AR_aarch64_unknown_linux_gnu="aarch64-linux-gnu-ar"
fi

CACHE_ROOT="${DROPBEAR_PLUS_BUILD_ROOT:-${DROPBEAR_BUILD_ROOT:-${XDG_CACHE_HOME:-${HOME}/.cache}/dropbear-plus}}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$CACHE_ROOT/target}"

for dup in \
  "$PROJECT_ROOT/target" \
  "$WSL_BRIDGE_DIR/target" \
  "$WSL_BRIDGE_DIR/dist"; do
  if [[ -e "$dup" && "$dup" != "$CARGO_TARGET_DIR" ]]; then
    echo "=== Removing duplicate build cache: $dup ==="
    rm -rf "$dup"
  fi
done

prune_old_crate_hashes() {
  local pkg_build_dir="$1"
  if [[ -d "$pkg_build_dir" ]]; then
    ls -1dt "$pkg_build_dir"/* 2>/dev/null | tail -n +3 | xargs -r rm -rf
  fi
}

check_pe_dll_imports() {
  local exe_path="$1"
  local objdump_bin="$2"
  local strict="$3"
  command -v "$objdump_bin" >/dev/null 2>&1 || return 0
  local imports
  imports="$("$objdump_bin" -p "$exe_path" 2>/dev/null | awk '/DLL Name:/{print $3}' | sort -u || true)"
  if echo "$imports" | grep -iE 'libgcc|libwinpthread|libstdc\+\+|msys|cygwin' >/dev/null; then
    local bad
    bad="$(echo "$imports" | grep -iE 'libgcc|libwinpthread|libstdc\+\+|msys|cygwin' | tr '\n' ' ')"
    if [[ "$strict" -eq 1 ]]; then
      echo "ERROR: non-system runtime DLL dependency in $exe_path: $bad" >&2
      exit 1
    else
      echo "WARNING: non-system runtime DLL dependency in $exe_path: $bad" >&2
    fi
  else
    echo "PE import check OK for $(basename "$exe_path") (system Windows DLLs only)"
  fi
}

if [[ "$DO_CLEAN" -eq 1 ]]; then
  echo "=== Cleaning dist/ and unified Cargo target cache ($CARGO_TARGET_DIR) ==="
  rm -rf "$DIST_DIR" "$CARGO_TARGET_DIR"
fi

mkdir -p "$CARGO_TARGET_DIR"

echo "=== DropbearPlus Unified Build Pipeline ==="
echo "  mode   : $([[ "$TEST_ONLY" -eq 1 ]] && echo 'test-only' || echo "$BUILD_MODE (${TARGETS[*]})")"
echo "  rustc  : $(rustc --version)"
echo "  cargo  : $(cargo --version)"
echo "  jobs   : $JOBS"
echo "  target : $CARGO_TARGET_DIR"

if [[ "$DO_TEST" -eq 1 ]]; then
  echo "=== [test] Running host unit tests (cargo test --lib --bins) ==="
  (cd "$PROJECT_ROOT" && cargo test --lib --bins -j "$JOBS")
  prune_old_crate_hashes "$CARGO_TARGET_DIR/debug/build/dropbear-plus"
fi

if [[ "$TEST_ONLY" -eq 1 ]]; then
  exit 0
fi

mkdir -p "$BUILD_DIR"
STAGE="$(mktemp -d "$BUILD_DIR/package.XXXXXXXX")"
trap 'rm -rf -- "$STAGE"' EXIT

# Build/select embedded wsl-bridge when Windows targets are requested.
EMBED_BRIDGE_PATH=""
unset DROPBEAR_PLUS_WSL_BRIDGE DROPBEAR_WSL_BRIDGE
if [[ "$NEED_WINDOWS" -eq 1 ]]; then
  CACHED_BRIDGE="$(realpath "$CARGO_TARGET_DIR")/x86_64-pc-windows-gnu/release/wsl-bridge.exe"
  if [[ "$SKIP_WSL_BRIDGE" -eq 1 ]]; then
    echo "=== [win/pre] --skip-wsl-bridge set: building standalone Windows binaries without embedded wsl-bridge ==="
  elif [[ "$REUSE_WSL_BRIDGE" -eq 1 ]]; then
    if [[ -s "$CACHED_BRIDGE" ]]; then
      EMBED_BRIDGE_PATH="$CACHED_BRIDGE"
      echo "=== [win/pre] Reusing cached wsl-bridge.exe: $EMBED_BRIDGE_PATH ==="
    else
      echo "=== [win/pre] --no-wsl-bridge set and no cached wsl-bridge.exe found; building standalone Windows binaries ==="
    fi
  else
    if has_rust_target "x86_64-unknown-linux-musl" && [[ -f "$WSL_BRIDGE_DIR/src/broker_linux.rs" ]]; then
      echo "=== [win/pre] Compiling static Rust Linux broker (x86_64-unknown-linux-musl) ==="
      export DROPBEAR_BROKER_BIN="$(realpath "$CARGO_TARGET_DIR")/broker-linux.bin"
      rustc --edition 2021 --target x86_64-unknown-linux-musl \
        -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort \
        -C strip=symbols -C target-feature=+crt-static \
        "$WSL_BRIDGE_DIR/src/broker_linux.rs" \
        -o "$DROPBEAR_BROKER_BIN"
    elif [[ -s "$WSL_BRIDGE_DIR/src/broker-linux.bin" ]]; then
      echo "=== [win/pre] Note: x86_64-unknown-linux-musl unavailable; reusing checked-in broker-linux.bin ==="
      export DROPBEAR_BROKER_BIN="$WSL_BRIDGE_DIR/src/broker-linux.bin"
    fi
    echo "=== [win/pre] Cross-compiling wsl-bridge.exe (x86_64-pc-windows-gnu) ==="
    (
      cd "$WSL_BRIDGE_DIR"
      RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-static-libgcc" \
        cargo build --release --target x86_64-pc-windows-gnu -j "$JOBS"
    )
    prune_old_crate_hashes "$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/build/wsl-bridge"
    test -s "$CACHED_BRIDGE" || { echo "Missing embedded WSL bridge: $CACHED_BRIDGE" >&2; exit 1; }
    check_pe_dll_imports "$CACHED_BRIDGE" "x86_64-w64-mingw32-objdump" 1
    EMBED_BRIDGE_PATH="$CACHED_BRIDGE"
  fi
  if [[ -n "$EMBED_BRIDGE_PATH" ]]; then
    export DROPBEAR_PLUS_WSL_BRIDGE="$EMBED_BRIDGE_PATH"
    export DROPBEAR_WSL_BRIDGE="$EMBED_BRIDGE_PATH"
  fi
fi

TOOLCHAIN_MAP=""
for t in "${TARGETS[@]}"; do
  case "$t" in
    linux-x64)
      USE_MUSL=0
      if [[ "$STATIC_LINUX" -eq 1 ]]; then
        if command -v x86_64-linux-musl-gcc >/dev/null 2>&1; then
          export CC_x86_64_unknown_linux_musl="x86_64-linux-musl-gcc"
          export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="x86_64-linux-musl-gcc"
          USE_MUSL=1
        elif command -v musl-gcc >/dev/null 2>&1; then
          export CC_x86_64_unknown_linux_musl="musl-gcc"
          export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="musl-gcc"
          USE_MUSL=1
        else
          echo "=== [linux-x64] Note: musl-gcc not found; falling back to x86_64-unknown-linux-gnu (install musl-tools for static musl) ==="
        fi
      fi
      if [[ "$USE_MUSL" -eq 1 ]]; then
        TRIPLE="x86_64-unknown-linux-musl"
        TOOLCHAIN_MAP+="${t}=${TRIPLE},"
        echo "=== [linux-x64] Building dropbear-plus ($TRIPLE, static musl) ==="
        (cd "$PROJECT_ROOT" && RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" \
          cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      else
        TRIPLE="x86_64-unknown-linux-gnu"
        TOOLCHAIN_MAP+="${t}=${TRIPLE},"
        echo "=== [linux-x64] Building dropbear-plus ($TRIPLE) ==="
        (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      fi
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus" "$STAGE/dropbear-plus-linux-x64"
      chmod 0755 "$STAGE/dropbear-plus-linux-x64"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-linux-x64"
      ;;
    linux-arm64)
      if [[ "$STATIC_LINUX" -eq 1 ]] && has_rust_target "aarch64-unknown-linux-musl" && has_arm64_musl_gcc; then
        TRIPLE="aarch64-unknown-linux-musl"
        TOOLCHAIN_MAP+="${t}=${TRIPLE},"
        echo "=== [linux-arm64] Building dropbear-plus ($TRIPLE, static musl) ==="
        (cd "$PROJECT_ROOT" && RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" \
          cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      else
        TRIPLE="aarch64-unknown-linux-gnu"
        TOOLCHAIN_MAP+="${t}=${TRIPLE},"
        echo "=== [linux-arm64] Building dropbear-plus ($TRIPLE) ==="
        (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      fi
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus" "$STAGE/dropbear-plus-linux-arm64"
      chmod 0755 "$STAGE/dropbear-plus-linux-arm64"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-linux-arm64"
      ;;
    win-x64)
      TRIPLE="x86_64-pc-windows-gnu"
      TOOLCHAIN_MAP+="${t}=${TRIPLE},"
      echo "=== [win-x64] Cross-compiling dropbear-plus-windows-x64.exe ($TRIPLE) ==="
      (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus.exe" "$STAGE/dropbear-plus-windows-x64.exe"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-windows-x64.exe"
      check_pe_dll_imports "$STAGE/dropbear-plus-windows-x64.exe" "x86_64-w64-mingw32-objdump" 0
      ;;
    win-x86)
      TRIPLE="i686-pc-windows-gnu"
      TOOLCHAIN_MAP+="${t}=${TRIPLE},"
      echo "=== [win-x86] Cross-compiling dropbear-plus-windows-x86.exe ($TRIPLE) ==="
      (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" --features rquickjs/bindgen -j "$JOBS")
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus.exe" "$STAGE/dropbear-plus-windows-x86.exe"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-windows-x86.exe"
      check_pe_dll_imports "$STAGE/dropbear-plus-windows-x86.exe" "i686-w64-mingw32-objdump" 0
      ;;
  esac
done

if [[ "$ALLOW_DIRTY" -eq 0 ]]; then
  require_clean_commit
fi

python3 - "$STAGE" "$EMBED_BRIDGE_PATH" "$BUILD_MODE" "$TOOLCHAIN_MAP" "${TARGETS[@]}" <<'PYEOF'
import datetime, hashlib, json, os, pathlib, re, sys

rev = os.environ["DROPBEAR_PLUS_GIT_REVISION"]
dirty = rev.endswith(".dirty")
commit = rev.removesuffix(".dirty")
pkg_ver = re.search(r'^version\s*=\s*"([^"]+)"', pathlib.Path("Cargo.toml").read_text(), re.M)[1]
meta = f"{commit[:8]}.dirty" if dirty else commit[:8]
semver = f"{pkg_ver}+git.{meta}"
file_version = f"{pkg_ver}-git.{meta}"
server_version = f"DropbearPlus-{semver}"

stage = pathlib.Path(sys.argv[1])
bridge_path = sys.argv[2]
build_mode = sys.argv[3]
toolchain_map = dict(
    item.split("=", 1) for item in sys.argv[4].split(",") if "=" in item
)
bridge = pathlib.Path(bridge_path).read_bytes() if bridge_path and pathlib.Path(bridge_path).is_file() else b""
targets = sys.argv[5:]

SPEC = {
    "linux-x64":   ("dropbear-plus-linux-x64",       "linux",   "x64",   "",     b"\x7fELF"),
    "linux-arm64": ("dropbear-plus-linux-arm64",     "linux",   "arm64", "",     b"\x7fELF"),
    "win-x64":     ("dropbear-plus-windows-x64.exe", "windows", "x64",   ".exe", b"MZ"),
    "win-x86":     ("dropbear-plus-windows-x86.exe", "windows", "x86",   ".exe", b"MZ"),
}

artifacts = []
for t in targets:
    raw_name, os_name, arch, ext, magic = SPEC[t]
    source = stage / raw_name
    final_name = f"dropbear-plus-{os_name}-{arch}-{file_version}{ext}"
    data = source.read_bytes()
    if not data.startswith(magic):
        raise SystemExit(f"{raw_name} does not start with expected magic {magic!r}")
    if server_version.encode() not in data or commit.encode() not in data:
        raise SystemExit(f"{raw_name} does not match {server_version} ({commit})")
    wsl_embedded = False
    if os_name == "windows":
        if bridge:
            if not bridge.startswith(b"MZ") or bridge not in data:
                raise SystemExit(f"{raw_name} is missing the embedded WSL bridge")
            wsl_embedded = True
        if b"--cua-mcp" not in data:
            raise SystemExit(f"{raw_name} is missing the embedded CUA entry")
    source.rename(stage / final_name)
    entry = {
        "file": final_name,
        "os": os_name,
        "architecture": arch,
        "toolchain": toolchain_map.get(t, ""),
        "cuaSupported": os_name == "windows",
        "wslBridgeEmbedded": wsl_embedded,
        "bytes": len(data),
        "sha256": hashlib.sha256(data).hexdigest().upper(),
    }
    if os_name == "windows":
        entry["minimumNt"] = "6.1"
    artifacts.append(entry)

manifest = {
    "builtAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ"),
    "version": pkg_ver,
    "semver": semver,
    "fileVersion": file_version,
    "serverVersion": server_version,
    "gitCommit": commit,
    "dirty": dirty,
    "buildPipeline": "rust-unified-cross",
    "buildMode": build_mode,
    "hostOs": "linux",
    "artifacts": artifacts,
}
(stage / "build-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
for a in artifacts:
    extra = f", wslBridge={a['wslBridgeEmbedded']}" if a["os"] == "windows" else ""
    print(f"Built {a['file']} ({a['os']}/{a['architecture']}, {a['toolchain']}{extra}): {a['bytes']} bytes, SHA-256 {a['sha256']}")
PYEOF

mkdir -p "$DIST_DIR"
for f in "$STAGE"/dropbear-plus-*; do
  mv -f -- "$f" "$DIST_DIR/"
done
mv -f -- "$STAGE/build-manifest.json" "$BUILD_DIR/"
echo "Manifest written to $BUILD_DIR/build-manifest.json"
