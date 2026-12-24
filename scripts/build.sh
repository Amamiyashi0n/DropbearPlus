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

export PATH="$HOME/.cargo/bin:/opt/rust/cargo/bin:$HOME/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"

cd "$PROJECT_ROOT"

TARGET_SET="host"
JOBS="$(nproc 2>/dev/null || echo 4)"
DO_CLEAN=0
DO_TEST=0
TEST_ONLY=0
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
    --no-wsl-bridge)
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

DropbearPlus unified multi-platform (Windows & Linux) build & test driver.
All host tests, Linux targets, wsl-bridge, and Windows targets share ONE Cargo cache:
  ${CARGO_TARGET_DIR:-${DROPBEAR_PLUS_BUILD_ROOT:-~/.cache/dropbear-plus}/target}

Options:
  -t, --target <spec>     Target set (default: host):
                            host        Native host release binary (linux-x64 on x86_64 Linux)
                            linux-x64   Linux x86_64 release binary (musl static by default)
                            linux-arm64 Linux aarch64 release binary (musl static)
                            linux       All Linux targets (linux-x64 + linux-arm64)
                            win-x64     Windows x64 release binary (+ embedded wsl-bridge)
                            win-x86     Windows x86 release binary (+ embedded wsl-bridge)
                            windows     All Windows targets (win-x64 + win-x86)
                            all         All Linux + Windows targets
  -a, --architecture <x64|x86|all>  Legacy Windows-only alias for build-cross.sh compatibility
  -j, --jobs <N>          Parallel Cargo jobs (default: nproc)
      --test              Run host unit tests (cargo test --lib --bins) before building
      --test-only         Run host unit tests only
      --clean             Remove dist/ and unified Cargo cache before running
      --no-wsl-bridge     Reuse cached embedded wsl-bridge if available (Windows targets)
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

# Expand target list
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

if [[ "$DO_CLEAN" -eq 1 ]]; then
  echo "=== Cleaning dist/ and unified Cargo target cache ($CARGO_TARGET_DIR) ==="
  rm -rf "$DIST_DIR" "$CARGO_TARGET_DIR"
fi

mkdir -p "$CARGO_TARGET_DIR"

echo "=== DropbearPlus Unified Build Pipeline ==="
echo "  mode   : $([[ "$TEST_ONLY" -eq 1 ]] && echo 'test-only' || echo "build (${TARGETS[*]})")"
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

NEED_WINDOWS=0
for t in "${TARGETS[@]}"; do
  if [[ "$t" == win-* ]]; then
    NEED_WINDOWS=1
  fi
done

# Build embedded wsl-bridge only when Windows targets are requested.
if [[ "$NEED_WINDOWS" -eq 1 ]]; then
  export DROPBEAR_PLUS_WSL_BRIDGE="$(realpath "$CARGO_TARGET_DIR")/x86_64-pc-windows-gnu/release/wsl-bridge.exe"
  export DROPBEAR_WSL_BRIDGE="$DROPBEAR_PLUS_WSL_BRIDGE"
  if [[ "$SKIP_WSL_BRIDGE" -eq 0 || ! -s "$DROPBEAR_PLUS_WSL_BRIDGE" ]]; then
    if [[ -f "$WSL_BRIDGE_DIR/src/broker_linux.rs" ]]; then
      echo "=== [win/pre] Compiling static Rust Linux broker (x86_64-unknown-linux-musl) ==="
      export DROPBEAR_BROKER_BIN="$(realpath "$CARGO_TARGET_DIR")/broker-linux.bin"
      rustc --edition 2021 --target x86_64-unknown-linux-musl \
        -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort \
        -C strip=symbols -C target-feature=+crt-static \
        "$WSL_BRIDGE_DIR/src/broker_linux.rs" \
        -o "$DROPBEAR_BROKER_BIN"
    fi
    echo "=== [win/pre] Cross-compiling wsl-bridge.exe (x86_64-pc-windows-gnu) ==="
    (cd "$WSL_BRIDGE_DIR" && cargo build --release --target x86_64-pc-windows-gnu -j "$JOBS")
    prune_old_crate_hashes "$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/build/wsl-bridge"
  fi
  test -s "$DROPBEAR_PLUS_WSL_BRIDGE" || { echo "Missing embedded WSL bridge" >&2; exit 1; }
fi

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
        echo "=== [linux-x64] Building dropbear-plus ($TRIPLE, static musl) ==="
        (cd "$PROJECT_ROOT" && RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" \
          cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      else
        TRIPLE="x86_64-unknown-linux-gnu"
        echo "=== [linux-x64] Building dropbear-plus ($TRIPLE) ==="
        (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      fi
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus" "$STAGE/dropbear-plus-linux-x64"
      chmod 0755 "$STAGE/dropbear-plus-linux-x64"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-linux-x64"
      ;;
    linux-arm64)
      TRIPLE="aarch64-unknown-linux-musl"
      echo "=== [linux-arm64] Building dropbear-plus ($TRIPLE, static musl) ==="
      (cd "$PROJECT_ROOT" && RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" \
        cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus" "$STAGE/dropbear-plus-linux-arm64"
      chmod 0755 "$STAGE/dropbear-plus-linux-arm64"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-linux-arm64"
      ;;
    win-x64)
      TRIPLE="x86_64-pc-windows-gnu"
      echo "=== [win-x64] Cross-compiling dropbear-plus-windows-x64.exe ($TRIPLE) ==="
      (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" -j "$JOBS")
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus.exe" "$STAGE/dropbear-plus-windows-x64.exe"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-windows-x64.exe"
      ;;
    win-x86)
      TRIPLE="i686-pc-windows-gnu"
      echo "=== [win-x86] Cross-compiling dropbear-plus-windows-x86.exe ($TRIPLE) ==="
      (cd "$PROJECT_ROOT" && cargo build --release --bin dropbear-plus --target "$TRIPLE" --features rquickjs/bindgen -j "$JOBS")
      cp -f "$CARGO_TARGET_DIR/$TRIPLE/release/dropbear-plus.exe" "$STAGE/dropbear-plus-windows-x86.exe"
      prune_old_crate_hashes "$CARGO_TARGET_DIR/$TRIPLE/release/build/dropbear-plus"
      file "$STAGE/dropbear-plus-windows-x86.exe"
      ;;
  esac
done

if [[ "$ALLOW_DIRTY" -eq 0 ]]; then
  require_clean_commit
fi

python3 - "$STAGE" "${DROPBEAR_PLUS_WSL_BRIDGE:-}" "${TARGETS[@]}" <<'PYEOF'
import datetime, hashlib, json, os, pathlib, re, sys

rev = os.environ["DROPBEAR_PLUS_GIT_REVISION"]
dirty = rev.endswith(".dirty")
commit = rev.removesuffix(".dirty")
pkg_ver = re.search(r'^version\s*=\s*"([^"]+)"', pathlib.Path("Cargo.toml").read_text(), re.M)[1]
meta = f"{commit[:8]}.dirty" if dirty else commit[:8]
version = f"{pkg_ver}.git{meta}"
server_version = f"DropbearPlus-{version}"

stage = pathlib.Path(sys.argv[1])
bridge_path = sys.argv[2]
bridge = pathlib.Path(bridge_path).read_bytes() if bridge_path and pathlib.Path(bridge_path).is_file() else b""
targets = sys.argv[3:]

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
    final_name = f"dropbear-plus-{os_name}-{arch}-{version}{ext}"
    data = source.read_bytes()
    if not data.startswith(magic):
        raise SystemExit(f"{raw_name} does not start with expected magic {magic!r}")
    if server_version.encode() not in data or commit.encode() not in data:
        raise SystemExit(f"{raw_name} does not match {server_version} ({commit})")
    if os_name == "windows":
        if not bridge.startswith(b"MZ") or bridge not in data:
            raise SystemExit(f"{raw_name} is missing the embedded WSL bridge")
        if b"--cua-mcp" not in data:
            raise SystemExit(f"{raw_name} is missing the embedded CUA entry")
    source.rename(stage / final_name)
    entry = {
        "file": final_name,
        "os": os_name,
        "architecture": arch,
        "cuaSupported": os_name == "windows",
        "bytes": len(data),
        "sha256": hashlib.sha256(data).hexdigest().upper(),
    }
    if os_name == "windows":
        entry["minimumNt"] = "6.1"
    artifacts.append(entry)

manifest = {
    "builtAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ"),
    "serverVersion": server_version,
    "gitCommit": commit,
    "dirty": dirty,
    "buildPipeline": "rust-unified-cross",
    "artifacts": artifacts,
}
(stage / "build-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
for a in artifacts:
    print(f"Built {a['file']} ({a['os']}/{a['architecture']}): {a['bytes']} bytes, SHA-256 {a['sha256']}")
PYEOF

mkdir -p "$DIST_DIR"
for f in "$STAGE"/dropbear-plus-*; do
  mv -f -- "$f" "$DIST_DIR/"
done
mv -f -- "$STAGE/build-manifest.json" "$BUILD_DIR/"
echo "Manifest written to $BUILD_DIR/build-manifest.json"
