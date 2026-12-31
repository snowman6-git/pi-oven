#!/usr/bin/env bash
# pi-oven one-shot toolchain setup, server/web/Android build & APK signing script.
#
# Usage:
#   scripts/build.sh [TARGET...] [OPTIONS...]
#
# Targets (default: all):
#   setup              Download & install Node LTS, Temurin JDK 21, Android SDK/NDK,
#                      Tauri CLI v2, and Rust Android targets/clippy into .runtimes/
#   web                Run web checks (i18n, svelte-check, unit tests) and vite build
#   server             Build web (unless --skip-web) + Rust pi-oven server + tar.gz package
#   android | mobile | apk
#                      Build Tauri Android APK + zipalign + apksigner + verify
#   all                One-shot: web + server + android + APK signing + SHA256SUMS
#   sign <apk>         Align, sign, and verify an existing APK file
#   keystore           Generate a PKCS12 APK signing keystore (keytool)
#   doctor             Show installed toolchain paths and versions
#   env                Print shell exports for .runtimes (eval "$(scripts/build.sh env)")
#
# Build options:
#   --release          Release profile (default)
#   --debug            Debug profile
#   --abi <list>       Android ABI: aarch64 (default), armv7, x86_64, i686, all, or comma-list
#   --split-per-abi    Produce per-ABI APKs instead of a single universal APK
#   --rust-target <t>  Rust target triple for server build (e.g. aarch64-unknown-linux-gnu)
#   --out-dir <dir>    Directory for final artifacts (default: dist/build)
#   --out <file>       Output APK path (for `sign <apk>`)
#   --version <ver>    Override version label in artifact filenames
#   --skip-checks      Skip i18n, svelte-check, web tests, cargo clippy, and cargo test
#   --skip-web         Skip web build during `server` (reuse existing web/dist)
#   --clean            Clean Android Gradle build outputs before building APK
#
# APK signing options (precedence: CLI args > env vars > .runtimes/signing/signing.env):
#   --keystore <path>      Keystore path (env: APK_KEYSTORE, default: .runtimes/signing/pi-oven.jks)
#   --ks-alias <alias>     Key alias (env: APK_KEY_ALIAS, default: pi-oven)
#   --ks-pass <pass>       Keystore password (env: APK_STORE_PASS)
#   --key-pass <pass>      Key password (env: APK_KEY_PASS, defaults to --ks-pass)
#   --ks-pass-file <path>  Read keystore password from file (env: APK_STORE_PASS_FILE)
#   --key-pass-file <path> Read key password from file (env: APK_KEY_PASS_FILE)
#   --dname <dn>           Subject DN for keystore generation
#   --gen-keystore         Auto-create keystore if --keystore path does not exist
#   --save-signing         Save keystore path/alias/pass-file to .runtimes/signing/signing.env (0600)
#   --unsigned             Skip signing and emit aligned unsigned APK
#
# Setup options:
#   --runtimes-dir <dir>   Toolchain root (env: PI_OVEN_RUNTIMES, default: <repo>/.runtimes)
#   --node-version <ver>   Node.js version (default: v24.24.0)
#   --ndk-version <ver>    Android NDK version (default: auto latest 27.x)
#   --force-setup          Reinstall toolchains even if already present
#   -h, --help             Show this help
#
# Examples:
#   scripts/build.sh setup
#   scripts/build.sh server
#   scripts/build.sh android --keystore my.jks --ks-alias pi-oven --ks-pass-file my.pass
#   scripts/build.sh all --abi aarch64 --keystore my.jks --ks-alias pi-oven --ks-pass-file my.pass
#   scripts/build.sh all --gen-keystore --ks-pass 'changeit'
#   scripts/build.sh sign path/to/app-unsigned.apk --keystore my.jks --ks-pass-file my.pass

set -euo pipefail

ORIG_PWD="$PWD"
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"

# ── logging helpers ──────────────────────────────────────────────────────────
if [ -t 1 ]; then
  C_BOLD=$'\033[1m' C_OK=$'\033[32m' C_WARN=$'\033[33m' C_ERR=$'\033[31m' C_RST=$'\033[0m'
else
  C_BOLD='' C_OK='' C_WARN='' C_ERR='' C_RST=''
fi
step() { printf '\n%s==> %s%s\n' "$C_BOLD" "$*" "$C_RST"; }
info() { printf '  %s\n' "$*"; }
ok()   { printf '  %s[OK]%s %s\n' "$C_OK" "$C_RST" "$*"; }
warn() { printf '  %s[WARN]%s %s\n' "$C_WARN" "$*" "$C_RST" >&2; }
die()  { printf '%sbuild.sh: error: %s%s\n' "$C_ERR" "$*" "$C_RST" >&2; exit 1; }

# ── defaults ─────────────────────────────────────────────────────────────────
RUNTIMES="${PI_OVEN_RUNTIMES:-$ROOT/.runtimes}"
NODE_VERSION="${PI_OVEN_NODE_VERSION:-v24.24.0}"
JDK_MAJOR="${PI_OVEN_JDK_MAJOR:-21}"
ANDROID_API="${PI_OVEN_ANDROID_API:-36}"
ANDROID_BUILD_TOOLS="${PI_OVEN_ANDROID_BUILD_TOOLS:-36.0.0}"
NDK_VERSION="${PI_OVEN_NDK_VERSION:-auto}"
TAURI_CLI_SPEC="${PI_OVEN_TAURI_CLI:-@tauri-apps/cli@2}"

PROFILE="release"
ABI_LIST="aarch64"
SPLIT_PER_ABI=0
RUST_TARGET=""
OUT_DIR="$ROOT/dist/build"
SIGN_OUT=""
VERSION_OVERRIDE=""
SKIP_CHECKS=0
SKIP_WEB=0
CLEAN_ANDROID=0
FORCE_SETUP=0

KS_PATH=""
KS_ALIAS=""
KS_PASS=""
KEY_PASS=""
KS_PASS_FILE=""
KEY_PASS_FILE=""
KS_DNAME="CN=pi-oven, OU=Mobile, O=pi-oven, L=Seoul, ST=Seoul, C=KR"
GEN_KEYSTORE=0
SAVE_SIGNING=0
UNSIGNED=0
EXPLICIT_KS=0

TARGETS=()
SIGN_INPUT=""
TMP_CLEANUP=()
cleanup_tmps() {
  local f
  for f in "${TMP_CLEANUP[@]:-}"; do
    if [ -n "$f" ]; then rm -rf "$f"; fi
  done
}
trap cleanup_tmps EXIT

# ── parse arguments ──────────────────────────────────────────────────────────
while [ $# -gt 0 ]; do
  case "$1" in
    setup|web|server|android|mobile|apk|all|keystore|doctor|env)
      TARGETS+=("$1"); shift ;;
    sign)
      TARGETS+=("sign")
      [ $# -ge 2 ] && [[ "${2:-}" != -* ]] || die "sign requires an <apk-file> argument"
      SIGN_INPUT="$2"; shift 2 ;;
    --release)        PROFILE="release"; shift ;;
    --debug)          PROFILE="debug"; shift ;;
    --abi)            ABI_LIST="${2:?--abi needs a value}"; shift 2 ;;
    --split-per-abi)  SPLIT_PER_ABI=1; shift ;;
    --rust-target)    RUST_TARGET="${2:?--rust-target needs a value}"; shift 2 ;;
    --out-dir)        OUT_DIR="${2:?--out-dir needs a directory}"; shift 2 ;;
    --out)            SIGN_OUT="${2:?--out needs a file path}"; shift 2 ;;
    --version)        VERSION_OVERRIDE="${2:?--version needs a value}"; shift 2 ;;
    --skip-checks)    SKIP_CHECKS=1; shift ;;
    --skip-web)       SKIP_WEB=1; shift ;;
    --clean)          CLEAN_ANDROID=1; shift ;;
    --keystore)       KS_PATH="${2:?--keystore needs a path}"; EXPLICIT_KS=1; shift 2 ;;
    --ks-alias)       KS_ALIAS="${2:?--ks-alias needs an alias}"; shift 2 ;;
    --ks-pass)        KS_PASS="${2:?--ks-pass needs a value}"; shift 2 ;;
    --key-pass)       KEY_PASS="${2:?--key-pass needs a value}"; shift 2 ;;
    --ks-pass-file)   KS_PASS_FILE="${2:?--ks-pass-file needs a path}"; shift 2 ;;
    --key-pass-file)  KEY_PASS_FILE="${2:?--key-pass-file needs a path}"; shift 2 ;;
    --dname)          KS_DNAME="${2:?--dname needs a value}"; shift 2 ;;
    --gen-keystore)   GEN_KEYSTORE=1; shift ;;
    --save-signing)   SAVE_SIGNING=1; shift ;;
    --unsigned)       UNSIGNED=1; shift ;;
    --runtimes-dir)   RUNTIMES="${2:?--runtimes-dir needs a path}"; shift 2 ;;
    --node-version)   NODE_VERSION="${2:?--node-version needs a value}"; shift 2 ;;
    --ndk-version)    NDK_VERSION="${2:?--ndk-version needs a value}"; shift 2 ;;
    --force-setup)    FORCE_SETUP=1; shift ;;
    -h|--help)
      awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print } else exit }' "$0"
      exit 0 ;;
    *)
      die "unknown argument: $1 (try --help)" ;;
  esac
done

[ ${#TARGETS[@]} -gt 0 ] || TARGETS=("all")

# Normalize relative paths against the caller's working directory
abspath() {
  case "$1" in
    /*) printf '%s\n' "$1" ;;
    *)  printf '%s/%s\n' "$ORIG_PWD" "$1" ;;
  esac
}
RUNTIMES=$(abspath "$RUNTIMES")
OUT_DIR=$(abspath "$OUT_DIR")

# Load optional saved signing defaults (CLI flags & env vars take precedence)
SIGNING_ENV="$RUNTIMES/signing/signing.env"
SAVED_KS_PATH="" SAVED_KS_ALIAS="" SAVED_KS_PASS_FILE="" SAVED_KEY_PASS_FILE=""
if [ -f "$SIGNING_ENV" ]; then
  # shellcheck disable=SC1090
  source "$SIGNING_ENV"
fi

[ -n "${APK_KEYSTORE:-}" ] && EXPLICIT_KS=1
KS_PATH="${KS_PATH:-${APK_KEYSTORE:-${SAVED_KS_PATH:-$RUNTIMES/signing/pi-oven.jks}}}"
KS_PATH=$(abspath "$KS_PATH")
KS_ALIAS="${KS_ALIAS:-${APK_KEY_ALIAS:-${SAVED_KS_ALIAS:-pi-oven}}}"
KS_PASS_FILE="${KS_PASS_FILE:-${APK_STORE_PASS_FILE:-${SAVED_KS_PASS_FILE:-}}}"
KEY_PASS_FILE="${KEY_PASS_FILE:-${APK_KEY_PASS_FILE:-${SAVED_KEY_PASS_FILE:-}}}"
[ -n "$KS_PASS_FILE" ] && KS_PASS_FILE=$(abspath "$KS_PASS_FILE")
[ -n "$KEY_PASS_FILE" ] && KEY_PASS_FILE=$(abspath "$KEY_PASS_FILE")
KS_PASS="${KS_PASS:-${APK_STORE_PASS:-}}"
KEY_PASS="${KEY_PASS:-${APK_KEY_PASS:-}}"

# ── runtime environment wiring ───────────────────────────────────────────────
detect_build_tools_dir() {
  local base="$RUNTIMES/android-sdk/build-tools"
  [ -d "$base" ] || return 0
  if [ -d "$base/$ANDROID_BUILD_TOOLS" ]; then
    printf '%s\n' "$base/$ANDROID_BUILD_TOOLS"
  else
    find "$base" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1 || true
  fi
}

detect_ndk_dir() {
  local base="$RUNTIMES/android-sdk/ndk"
  [ -d "$base" ] || return 0
  if [ "$NDK_VERSION" != "auto" ] && [ -d "$base/$NDK_VERSION" ]; then
    printf '%s\n' "$base/$NDK_VERSION"
  else
    find "$base" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1 || true
  fi
}

activate_runtimes() {
  export PI_OVEN_RUNTIMES="$RUNTIMES"
  export GRADLE_USER_HOME="$RUNTIMES/gradle"
  [ -d "$RUNTIMES/node/bin" ] && export PATH="$RUNTIMES/node/bin:$PATH"
  if [ -d "$RUNTIMES/jdk/bin" ]; then
    export JAVA_HOME="$RUNTIMES/jdk"
    export PATH="$JAVA_HOME/bin:$PATH"
  fi
  if [ -d "$RUNTIMES/android-sdk" ]; then
    export ANDROID_HOME="$RUNTIMES/android-sdk"
    export ANDROID_SDK_ROOT="$RUNTIMES/android-sdk"
    [ -d "$ANDROID_HOME/cmdline-tools/latest/bin" ] && export PATH="$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"
    [ -d "$ANDROID_HOME/platform-tools" ] && export PATH="$ANDROID_HOME/platform-tools:$PATH"
    local bt
    bt=$(detect_build_tools_dir)
    [ -n "$bt" ] && export PATH="$bt:$PATH"
    local ndk
    ndk=$(detect_ndk_dir)
    if [ -n "$ndk" ]; then
      export NDK_HOME="$ndk"
      export ANDROID_NDK_HOME="$ndk"
    fi
  fi
  if [ -d "$RUNTIMES/bin" ]; then export PATH="$RUNTIMES/bin:$PATH"; fi
  if [ -d "$RUNTIMES/tauri-cli/node_modules/.bin" ]; then export PATH="$RUNTIMES/tauri-cli/node_modules/.bin:$PATH"; fi
  if [ -d "$HOME/.cargo/bin" ]; then export PATH="$HOME/.cargo/bin:$PATH"; fi
}

write_cargo_tauri_shim() {
  [ -x "$RUNTIMES/tauri-cli/node_modules/.bin/tauri" ] || return 0
  mkdir -p "$RUNTIMES/bin"
  cat > "$RUNTIMES/bin/cargo-tauri" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
RT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export PATH="$RT/node/bin:$PATH"
[ "${1:-}" = "tauri" ] && shift
exec "$RT/tauri-cli/node_modules/.bin/tauri" "$@"
EOF
  chmod +x "$RUNTIMES/bin/cargo-tauri"
}

write_env_sh() {
  mkdir -p "$RUNTIMES"
  write_cargo_tauri_shim
  {
    printf '# Source this file to activate pi-oven project-local toolchains:\n'
    printf '#   source %q\n' "$RUNTIMES/env.sh"
    printf 'export PI_OVEN_RUNTIMES=%q\n' "$RUNTIMES"
    cat <<'EOF'
export GRADLE_USER_HOME="$PI_OVEN_RUNTIMES/gradle"
[ -d "$PI_OVEN_RUNTIMES/node/bin" ] && export PATH="$PI_OVEN_RUNTIMES/node/bin:$PATH"
if [ -d "$PI_OVEN_RUNTIMES/jdk/bin" ]; then
  export JAVA_HOME="$PI_OVEN_RUNTIMES/jdk"
  export PATH="$JAVA_HOME/bin:$PATH"
fi
if [ -d "$PI_OVEN_RUNTIMES/android-sdk" ]; then
  export ANDROID_HOME="$PI_OVEN_RUNTIMES/android-sdk"
  export ANDROID_SDK_ROOT="$ANDROID_HOME"
  [ -d "$ANDROID_HOME/cmdline-tools/latest/bin" ] && export PATH="$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"
  [ -d "$ANDROID_HOME/platform-tools" ] && export PATH="$ANDROID_HOME/platform-tools:$PATH"
  _bt=$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1 || true)
  [ -n "$_bt" ] && export PATH="$_bt:$PATH"
  _ndk=$(find "$ANDROID_HOME/ndk" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1 || true)
  if [ -n "$_ndk" ]; then
    export NDK_HOME="$_ndk"
    export ANDROID_NDK_HOME="$_ndk"
  fi
  unset _bt _ndk
fi
if [ -d "$PI_OVEN_RUNTIMES/bin" ]; then export PATH="$PI_OVEN_RUNTIMES/bin:$PATH"; fi
if [ -d "$PI_OVEN_RUNTIMES/tauri-cli/node_modules/.bin" ]; then export PATH="$PI_OVEN_RUNTIMES/tauri-cli/node_modules/.bin:$PATH"; fi
EOF
  } > "$RUNTIMES/env.sh"
}

extract_zip() {
  local zip_file="$1" dest_dir="$2"
  mkdir -p "$dest_dir"
  if command -v unzip >/dev/null 2>&1; then
    unzip -qo "$zip_file" -d "$dest_dir"
  else
    python3 - "$zip_file" "$dest_dir" <<'PY'
import os, stat, sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(src) as zf:
    for info in zf.infolist():
        out = zf.extract(info, dst)
        perm = (info.external_attr >> 16) & 0o777
        if perm and not info.is_dir():
            os.chmod(out, perm)
PY
  fi
}

# ── setup: install toolchains into .runtimes ─────────────────────────────────
do_setup() {
  step "Setting up toolchains in $RUNTIMES"
  for c in curl tar python3 rustup cargo; do
    command -v "$c" >/dev/null 2>&1 || die "required host command '$c' not found"
  done

  local host_arch
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)  host_arch="x64" ;;
    Linux-aarch64) host_arch="arm64" ;;
    *) die "unsupported host $(uname -s)-$(uname -m) for automated setup" ;;
  esac

  mkdir -p "$RUNTIMES/downloads" "$RUNTIMES/gradle" "$RUNTIMES/signing"

  # 1. Node.js LTS
  if [ "$FORCE_SETUP" = 1 ] || [ ! -x "$RUNTIMES/node/bin/node" ]; then
    step "Installing Node.js $NODE_VERSION ($host_arch)"
    local node_tar="node-${NODE_VERSION}-linux-${host_arch}.tar.xz"
    local node_url="https://nodejs.org/dist/${NODE_VERSION}/${node_tar}"
    local sums_url="https://nodejs.org/dist/${NODE_VERSION}/SHASUMS256.txt"
    curl -fL --progress-bar "$node_url" -o "$RUNTIMES/downloads/$node_tar"
    curl -fsSL "$sums_url" -o "$RUNTIMES/downloads/node-SHASUMS256.txt"
    (cd "$RUNTIMES/downloads" && grep "  ${node_tar}\$" node-SHASUMS256.txt | sha256sum -c --quiet)
    rm -rf "$RUNTIMES/node" "$RUNTIMES/node.tmp"
    mkdir -p "$RUNTIMES/node.tmp"
    tar -xJf "$RUNTIMES/downloads/$node_tar" -C "$RUNTIMES/node.tmp" --strip-components=1
    mv "$RUNTIMES/node.tmp" "$RUNTIMES/node"
    rm -f "$RUNTIMES/downloads/$node_tar" "$RUNTIMES/downloads/node-SHASUMS256.txt"
    ok "Node.js $("$RUNTIMES/node/bin/node" -v)"
  else
    ok "Node.js already installed ($("$RUNTIMES/node/bin/node" -v))"
  fi

  # 2. Eclipse Temurin JDK
  if [ "$FORCE_SETUP" = 1 ] || [ ! -x "$RUNTIMES/jdk/bin/java" ]; then
    step "Installing Eclipse Temurin JDK $JDK_MAJOR ($host_arch)"
    local jdk_arch="$host_arch"
    [ "$host_arch" = "arm64" ] && jdk_arch="aarch64"
    local meta
    meta=$(python3 - "$JDK_MAJOR" "$jdk_arch" <<'PY'
import json, sys, urllib.request
maj, arch = sys.argv[1], sys.argv[2]
url = f"https://api.adoptium.net/v3/assets/latest/{maj}/hotspot?architecture={arch}&image_type=jdk&os=linux&vendor=eclipse"
req = urllib.request.Request(url, headers={"User-Agent": "pi-oven-build"})
with urllib.request.urlopen(req, timeout=30) as r:
    data = json.loads(r.read().decode())
pkg = data[0]["binary"]["package"]
print(pkg["link"])
print(pkg["checksum"])
print(data[0]["release_name"])
PY
)
    local jdk_url jdk_sha jdk_rel
    jdk_url=$(printf '%s\n' "$meta" | sed -n '1p')
    jdk_sha=$(printf '%s\n' "$meta" | sed -n '2p')
    jdk_rel=$(printf '%s\n' "$meta" | sed -n '3p')
    info "Downloading $jdk_rel..."
    curl -fL --progress-bar "$jdk_url" -o "$RUNTIMES/downloads/jdk.tar.gz"
    printf '%s  %s\n' "$jdk_sha" "$RUNTIMES/downloads/jdk.tar.gz" | sha256sum -c --quiet
    rm -rf "$RUNTIMES/jdk" "$RUNTIMES/jdk.tmp"
    mkdir -p "$RUNTIMES/jdk.tmp"
    tar -xzf "$RUNTIMES/downloads/jdk.tar.gz" -C "$RUNTIMES/jdk.tmp" --strip-components=1
    mv "$RUNTIMES/jdk.tmp" "$RUNTIMES/jdk"
    rm -f "$RUNTIMES/downloads/jdk.tar.gz"
    ok "JDK $("$RUNTIMES/jdk/bin/java" -version 2>&1 | head -n 1)"
  else
    ok "JDK already installed ($("$RUNTIMES/jdk/bin/java" -version 2>&1 | head -n 1))"
  fi

  activate_runtimes

  # 3. Android Command-Line Tools
  local sdkmanager="$RUNTIMES/android-sdk/cmdline-tools/latest/bin/sdkmanager"
  if [ "$FORCE_SETUP" = 1 ] || [ ! -x "$sdkmanager" ]; then
    step "Installing Android Command-Line Tools"
    local cmd_zip
    cmd_zip=$(python3 - <<'PY'
import re, urllib.request
with urllib.request.urlopen("https://dl.google.com/android/repository/repository2-3.xml", timeout=30) as r:
    xml = r.read().decode("utf-8", errors="ignore")
nums = sorted(set(re.findall(r"commandlinetools-linux-(\d+)_latest\.zip", xml)), key=int)
print(f"commandlinetools-linux-{nums[-1]}_latest.zip")
PY
)
    curl -fL --progress-bar "https://dl.google.com/android/repository/${cmd_zip}" -o "$RUNTIMES/downloads/cmdline-tools.zip"
    rm -rf "$RUNTIMES/android-sdk/cmdline-tools/latest" "$RUNTIMES/android-sdk/cmdline-tools.tmp"
    mkdir -p "$RUNTIMES/android-sdk/cmdline-tools"
    extract_zip "$RUNTIMES/downloads/cmdline-tools.zip" "$RUNTIMES/android-sdk/cmdline-tools.tmp"
    mv "$RUNTIMES/android-sdk/cmdline-tools.tmp/cmdline-tools" "$RUNTIMES/android-sdk/cmdline-tools/latest"
    rm -rf "$RUNTIMES/android-sdk/cmdline-tools.tmp" "$RUNTIMES/downloads/cmdline-tools.zip"
    chmod +x "$RUNTIMES/android-sdk/cmdline-tools/latest/bin/"*
    ok "Android cmdline-tools installed"
  else
    ok "Android cmdline-tools already installed"
  fi

  activate_runtimes

  # 4. Android SDK packages (platform-tools, platforms;android-36, build-tools;36.0.0, NDK)
  local want_ndk="$NDK_VERSION"
  if [ "$want_ndk" = "auto" ]; then
    local existing_ndk
    existing_ndk=$(detect_ndk_dir)
    if [ -n "$existing_ndk" ] && [ "$FORCE_SETUP" = 0 ]; then
      want_ndk=$(basename "$existing_ndk")
    else
      info "Resolving latest Android NDK 27.x..."
      want_ndk=$("$sdkmanager" --sdk_root="$RUNTIMES/android-sdk" --list 2>/dev/null \
        | grep -oE 'ndk;27\.[0-9]+\.[0-9]+' | sort -V | tail -n 1 | sed 's/^ndk;//' || true)
      [ -n "$want_ndk" ] || want_ndk="27.2.12479018"
    fi
  fi

  local need_sdk=0
  [ "$FORCE_SETUP" = 1 ] && need_sdk=1
  [ -d "$RUNTIMES/android-sdk/platform-tools" ] || need_sdk=1
  [ -d "$RUNTIMES/android-sdk/platforms/android-$ANDROID_API" ] || need_sdk=1
  [ -d "$RUNTIMES/android-sdk/build-tools/$ANDROID_BUILD_TOOLS" ] || need_sdk=1
  [ -d "$RUNTIMES/android-sdk/ndk/$want_ndk" ] || need_sdk=1

  if [ "$need_sdk" = 1 ]; then
    step "Installing Android SDK (API $ANDROID_API, build-tools $ANDROID_BUILD_TOOLS, NDK $want_ndk)"
    yes | "$sdkmanager" --sdk_root="$RUNTIMES/android-sdk" --licenses >/dev/null 2>&1 || true
    "$sdkmanager" --sdk_root="$RUNTIMES/android-sdk" \
      "platform-tools" \
      "platforms;android-${ANDROID_API}" \
      "build-tools;${ANDROID_BUILD_TOOLS}" \
      "build-tools;35.0.0" \
      "ndk;${want_ndk}"
    ok "Android SDK + NDK $want_ndk ready"
  else
    ok "Android SDK + NDK $want_ndk already installed"
  fi

  # 5. Tauri CLI v2
  if [ "$FORCE_SETUP" = 1 ] || [ ! -x "$RUNTIMES/tauri-cli/node_modules/.bin/tauri" ]; then
    step "Installing Tauri CLI ($TAURI_CLI_SPEC) into .runtimes/tauri-cli"
    mkdir -p "$RUNTIMES/tauri-cli"
    [ -f "$RUNTIMES/tauri-cli/package.json" ] || printf '{"name":"pi-oven-tauri-cli","private":true}\n' > "$RUNTIMES/tauri-cli/package.json"
    "$RUNTIMES/node/bin/npm" install --prefix "$RUNTIMES/tauri-cli" --no-audit --no-fund "$TAURI_CLI_SPEC"
    ok "Tauri CLI $("$RUNTIMES/tauri-cli/node_modules/.bin/tauri" --version)"
  else
    ok "Tauri CLI already installed ($("$RUNTIMES/tauri-cli/node_modules/.bin/tauri" --version))"
  fi
  write_cargo_tauri_shim

  # 6. Rust Android targets & clippy
  step "Checking Rust components & Android targets"
  if ! rustup component list --installed | grep -q '^clippy'; then
    rustup component add clippy
  fi
  local installed_targets
  installed_targets=$(rustup target list --installed)
  local missing_targets=()
  for t in aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android; do
    grep -qx "$t" <<<"$installed_targets" || missing_targets+=("$t")
  done
  if [ ${#missing_targets[@]} -gt 0 ]; then
    rustup target add "${missing_targets[@]}"
  fi
  ok "Rust clippy + Android targets installed"

  rmdir "$RUNTIMES/downloads" 2>/dev/null || true
  write_env_sh
  activate_runtimes
  ok "Wrote $RUNTIMES/env.sh"
}

# ── version helpers ──────────────────────────────────────────────────────────
server_version() {
  if [ -n "$VERSION_OVERRIDE" ]; then
    printf '%s\n' "${VERSION_OVERRIDE#v}"
  else
    sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1
  fi
}

mobile_version() {
  if [ -n "$VERSION_OVERRIDE" ]; then
    printf '%s\n' "${VERSION_OVERRIDE#v}"
  else
    python3 -c 'import json, sys
with open(sys.argv[1], encoding="utf-8") as f:
    print(json.load(f)["version"])' "$ROOT/desktop/tauri.conf.json"
  fi
}

# ── web build ────────────────────────────────────────────────────────────────
WEB_BUILT=0
do_web() {
  [ "$WEB_BUILT" = 1 ] && return 0
  activate_runtimes
  command -v node >/dev/null 2>&1 || die "node not found — run 'scripts/build.sh setup' first"

  step "Web: dependencies, checks, and Vite build"
  (
    cd "$ROOT/web"
    if [ ! -d node_modules ]; then
      info "Installing web/node_modules..."
      npm ci
    fi
    if [ "$SKIP_CHECKS" = 0 ]; then
      info "Running i18n check (--strict)..."
      npm run i18n -- --strict
      info "Running svelte-check (--threshold warning)..."
      npx svelte-check --threshold warning
      info "Running web unit tests..."
      node --test tests/*.test.ts
    else
      warn "Skipping web checks (--skip-checks)"
    fi
    info "Running vite build..."
    npm run build
  )
  WEB_BUILT=1
  ok "Web bundle built (web/dist)"
}

# ── server build ─────────────────────────────────────────────────────────────
BUILT_ARTIFACTS=()

do_server() {
  activate_runtimes
  command -v cargo >/dev/null 2>&1 || die "cargo not found"

  if [ "$SKIP_WEB" = 0 ]; then
    do_web
  else
    [ -d "$ROOT/web/dist" ] || die "--skip-web given but web/dist does not exist"
    warn "Reusing existing web/dist (--skip-web)"
  fi

  local ver suffix
  ver=$(server_version)
  if [ -n "$RUST_TARGET" ]; then
    suffix="$RUST_TARGET"
  else
    case "$(uname -s)-$(uname -m)" in
      Linux-x86_64)  suffix="linux-x86_64" ;;
      Linux-aarch64) suffix="linux-aarch64" ;;
      *)             suffix="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)" ;;
    esac
  fi

  step "Server: embedding web/dist and compiling Rust ($PROFILE${RUST_TARGET:+, target=$RUST_TARGET})"
  touch "$ROOT/src/web.rs"

  local cargo_flags=()
  [ "$PROFILE" = "release" ] && cargo_flags+=(--release)
  [ -n "$RUST_TARGET" ] && cargo_flags+=(--target "$RUST_TARGET")

  if [ "$SKIP_CHECKS" = 0 ]; then
    if rustup component list --installed 2>/dev/null | grep -q '^clippy'; then
      info "Running cargo clippy..."
      RUSTFLAGS="-D warnings" cargo clippy "${cargo_flags[@]}" --all-targets
    else
      warn "clippy not installed (run 'scripts/build.sh setup'); using RUSTFLAGS='-D warnings'"
    fi
    if [ -z "$RUST_TARGET" ]; then
      info "Running cargo test..."
      RUSTFLAGS="-D warnings" cargo test
    else
      warn "Skipping cargo test for cross-target $RUST_TARGET"
    fi
  else
    warn "Skipping server checks (--skip-checks)"
  fi

  info "Running cargo build ${cargo_flags[*]}..."
  RUSTFLAGS="-D warnings" cargo build "${cargo_flags[@]}"

  local bin_path
  if [ -n "$RUST_TARGET" ]; then
    bin_path="$ROOT/target/$RUST_TARGET/$PROFILE/pi-oven"
  else
    bin_path="$ROOT/target/$PROFILE/pi-oven"
  fi
  [ -x "$bin_path" ] || die "expected server binary at $bin_path"

  if [ -z "$RUST_TARGET" ]; then
    info "Binary version: $("$bin_path" --version)"
  fi

  mkdir -p "$OUT_DIR"
  local bin_out="$OUT_DIR/pi-oven-$ver-$suffix"
  install -m 755 "$bin_path" "$bin_out"
  BUILT_ARTIFACTS+=("$bin_out")

  local tar_name="server-pi-oven-${ver}-${suffix}.tar.gz"
  local stage
  stage=$(mktemp -d "${TMPDIR:-/tmp}/pi-oven-pkg.XXXXXX")
  TMP_CLEANUP+=("$stage")
  mkdir -p "$stage/pi-oven-server"
  install -m 755 "$bin_path" "$stage/pi-oven-server/pi-oven"
  install -m 644 "$ROOT/LICENSE" "$stage/pi-oven-server/LICENSE"
  tar --owner=0 --group=0 --numeric-owner -C "$stage" -czf "$OUT_DIR/$tar_name" pi-oven-server
  rm -rf "$stage"
  BUILT_ARTIFACTS+=("$OUT_DIR/$tar_name")
  ok "Server packaged: $OUT_DIR/$tar_name"
}

# ── keystore & APK signing ───────────────────────────────────────────────────
resolve_signing_passwords() {
  local need_confirm="${1:-0}"
  if [ -z "$KS_PASS" ] && [ -n "$KS_PASS_FILE" ]; then
    [ -f "$KS_PASS_FILE" ] || die "keystore password file not found: $KS_PASS_FILE"
    KS_PASS=$(tr -d '\r\n' < "$KS_PASS_FILE")
  fi
  if [ -z "$KS_PASS" ]; then
    if [ -t 0 ]; then
      read -r -s -p "Keystore password for $(basename "$KS_PATH"): " KS_PASS; echo >&2
      if [ "$need_confirm" = 1 ]; then
        local confirm=""
        read -r -s -p "Confirm keystore password: " confirm; echo >&2
        [ "$KS_PASS" = "$confirm" ] || die "passwords do not match"
      fi
    else
      die "keystore password required: pass --ks-pass-file <file>, --ks-pass <pass>, or set APK_STORE_PASS (or use --unsigned)"
    fi
  fi
  [ ${#KS_PASS} -ge 6 ] || die "keystore password must be at least 6 characters"

  if [ -z "$KEY_PASS" ] && [ -n "$KEY_PASS_FILE" ]; then
    [ -f "$KEY_PASS_FILE" ] || die "key password file not found: $KEY_PASS_FILE"
    KEY_PASS=$(tr -d '\r\n' < "$KEY_PASS_FILE")
  fi
  KEY_PASS="${KEY_PASS:-$KS_PASS}"
}

save_signing_config() {
  mkdir -p "$(dirname "$SIGNING_ENV")"
  (
    umask 077
    {
      printf 'SAVED_KS_PATH=%q\n' "$KS_PATH"
      printf 'SAVED_KS_ALIAS=%q\n' "$KS_ALIAS"
      if [ -n "$KS_PASS_FILE" ]; then printf 'SAVED_KS_PASS_FILE=%q\n' "$(abspath "$KS_PASS_FILE")"; fi
      if [ -n "$KEY_PASS_FILE" ]; then printf 'SAVED_KEY_PASS_FILE=%q\n' "$(abspath "$KEY_PASS_FILE")"; fi
    } > "$SIGNING_ENV"
  )
  chmod 600 "$SIGNING_ENV"
  ok "Saved signing config to $SIGNING_ENV (chmod 600)"
}

do_keystore() {
  activate_runtimes
  command -v keytool >/dev/null 2>&1 || die "keytool not found — run 'scripts/build.sh setup' first"

  step "Generating APK signing keystore"
  if [ -f "$KS_PATH" ] && [ "$FORCE_SETUP" = 0 ]; then
    die "keystore already exists at $KS_PATH (refusing to overwrite; pass --force-setup or choose another --keystore path)"
  fi
  mkdir -p "$(dirname "$KS_PATH")"
  resolve_signing_passwords 1

  [ -f "$KS_PATH" ] && rm -f "$KS_PATH"
  (
    umask 077
    export _PI_KS_PASS="$KS_PASS"
    export _PI_KEY_PASS="$KEY_PASS"
    keytool -genkeypair -v \
      -keystore "$KS_PATH" \
      -storetype PKCS12 \
      -alias "$KS_ALIAS" \
      -keyalg RSA \
      -keysize 2048 \
      -validity 10000 \
      -dname "$KS_DNAME" \
      -storepass:env _PI_KS_PASS \
      -keypass:env _PI_KEY_PASS
  )
  chmod 600 "$KS_PATH"
  ok "Keystore created: $KS_PATH (alias: $KS_ALIAS)"
  (
    export _PI_KS_PASS="$KS_PASS"
    keytool -list -v -keystore "$KS_PATH" -alias "$KS_ALIAS" -storepass:env _PI_KS_PASS \
      | grep -E 'Alias name|Valid from|SHA256:' || true
  )
  if [ "$SAVE_SIGNING" = 1 ]; then save_signing_config; fi
  warn "Back up $KS_PATH safely! Android requires the same signing key for app updates."
}

sign_one_apk() {
  local in_apk="$1" out_apk="$2"
  [ -f "$in_apk" ] || die "APK not found: $in_apk"
  activate_runtimes
  command -v zipalign >/dev/null 2>&1 || die "zipalign not found — run 'scripts/build.sh setup' first"
  command -v apksigner >/dev/null 2>&1 || die "apksigner not found — run 'scripts/build.sh setup' first"

  local tmp_aligned
  tmp_aligned=$(mktemp "${TMPDIR:-/tmp}/pi-oven-aligned.XXXXXX.apk")
  TMP_CLEANUP+=("$tmp_aligned")

  info "zipalign: $(basename "$in_apk")"
  zipalign -p -f 4 "$in_apk" "$tmp_aligned"
  mkdir -p "$(dirname "$out_apk")"

  if [ "$UNSIGNED" = 1 ]; then
    mv -f "$tmp_aligned" "$out_apk"
    ok "Unsigned aligned APK: $out_apk"
    return 0
  fi

  if [ ! -f "$KS_PATH" ]; then
    if [ "$GEN_KEYSTORE" = 1 ]; then
      do_keystore
    else
      die "keystore not found at $KS_PATH — provide --keystore <path>, add --gen-keystore to create one, or pass --unsigned"
    fi
  fi

  resolve_signing_passwords 0
  info "apksigner: signing with $(basename "$KS_PATH") (alias=$KS_ALIAS)"
  (
    export _PI_KS_PASS="$KS_PASS"
    export _PI_KEY_PASS="$KEY_PASS"
    apksigner sign \
      --ks "$KS_PATH" \
      --ks-key-alias "$KS_ALIAS" \
      --ks-pass env:_PI_KS_PASS \
      --key-pass env:_PI_KEY_PASS \
      --v1-signing-enabled true \
      --v2-signing-enabled true \
      --v3-signing-enabled true \
      --out "$out_apk" \
      "$tmp_aligned"
  )
  rm -f "$tmp_aligned" "${out_apk}.idsig"
  info "apksigner verify:"
  apksigner verify --verbose --print-certs "$out_apk" | grep -E 'Verified using|Signer #1 certificate DN|Signer #1 certificate SHA-256' || true
  if [ "$SAVE_SIGNING" = 1 ]; then save_signing_config; fi
  ok "Signed & verified APK: $out_apk"
}

# ── Android / Mobile build ───────────────────────────────────────────────────
do_android() {
  activate_runtimes
  for c in java tauri cargo rustup; do
    command -v "$c" >/dev/null 2>&1 || die "$c not found — run 'scripts/build.sh setup' first"
  done
  [ -n "${ANDROID_HOME:-}" ] || die "ANDROID_HOME not set — run 'scripts/build.sh setup' first"
  [ -n "${NDK_HOME:-}" ] || die "NDK_HOME not set — run 'scripts/build.sh setup' first"

  # Parse ABI list into Tauri targets & ensure Rust targets are installed
  local tauri_targets=()
  local rust_targets=()
  local abi_label=""
  if [ "$ABI_LIST" = "all" ] || [ "$ABI_LIST" = "universal" ]; then
    tauri_targets=(aarch64 armv7 i686 x86_64)
    rust_targets=(aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android)
    abi_label="universal"
  else
    IFS=',' read -r -a raw_abis <<<"$ABI_LIST"
    for a in "${raw_abis[@]}"; do
      a="${a//[[:space:]]/}"
      [ -n "$a" ] || continue
      case "$a" in
        aarch64|arm64|arm64-v8a) tauri_targets+=(aarch64); rust_targets+=(aarch64-linux-android) ;;
        armv7|arm|armeabi-v7a)   tauri_targets+=(armv7);   rust_targets+=(armv7-linux-androideabi) ;;
        x86_64|x64)              tauri_targets+=(x86_64);  rust_targets+=(x86_64-linux-android) ;;
        i686|x86)                tauri_targets+=(i686);    rust_targets+=(i686-linux-android) ;;
        *) die "unknown Android ABI: $a (use aarch64, armv7, x86_64, i686, or all)" ;;
      esac
    done
    [ ${#tauri_targets[@]} -gt 0 ] || die "empty --abi list"
    if [ ${#tauri_targets[@]} -eq 1 ]; then
      abi_label="${tauri_targets[0]}"
    else
      abi_label=$(IFS='-'; printf '%s' "${tauri_targets[*]}")
    fi
  fi

  local installed
  installed=$(rustup target list --installed)
  for rt in "${rust_targets[@]}"; do
    if ! grep -qx "$rt" <<<"$installed"; then
      info "Adding missing Rust target $rt..."
      rustup target add "$rt"
    fi
  done

  # Pre-validate signing requirements BEFORE spending minutes compiling Android!
  if [ "$PROFILE" = "release" ] && [ "$UNSIGNED" = 0 ]; then
    if [ ! -f "$KS_PATH" ]; then
      if [ "$GEN_KEYSTORE" = 1 ]; then
        do_keystore
      else
        die "keystore not found at $KS_PATH (pass --keystore <path>, --gen-keystore to create one, or --unsigned)"
      fi
    fi
    resolve_signing_passwords 0
  fi

  # Write local.properties so Gradle always resolves .runtimes/android-sdk
  [ -d "$ROOT/desktop/gen/android" ] || die "desktop/gen/android not found — run 'cd desktop && tauri android init' first"
  printf 'sdk.dir=%s\n' "$ANDROID_HOME" > "$ROOT/desktop/gen/android/local.properties"

  if [ "$CLEAN_ANDROID" = 1 ]; then
    step "Cleaning previous Android Gradle build outputs"
    rm -rf "$ROOT/desktop/gen/android/app/build"
  fi

  step "Android: building Tauri APK ($PROFILE, abis=${tauri_targets[*]})"
  local tauri_args=(android build --apk --ci)
  [ "$PROFILE" = "debug" ] && tauri_args+=(--debug)
  [ "$SPLIT_PER_ABI" = 1 ] && tauri_args+=(--split-per-abi)
  for t in "${tauri_targets[@]}"; do
    tauri_args+=(--target "$t")
  done

  # Remove stale APK outputs so we only pick up newly built ones
  local apk_out_root="$ROOT/desktop/gen/android/app/build/outputs/apk"
  rm -rf "$apk_out_root"

  (
    cd "$ROOT/desktop"
    tauri "${tauri_args[@]}"
  )

  # Collect generated APKs
  local found_apks=()
  while IFS= read -r f; do
    found_apks+=("$f")
  done < <(find "$apk_out_root" -type f -name '*.apk' | sort)
  [ ${#found_apks[@]} -gt 0 ] || die "no APK found under $apk_out_root after tauri android build"

  local ver
  ver=$(mobile_version)
  mkdir -p "$OUT_DIR"

  for apk in "${found_apks[@]}"; do
    local variant
    variant=$(basename "$(dirname "$(dirname "$apk")")")
    local name_abi="$abi_label"
    if [ "$SPLIT_PER_ABI" = 1 ] || [ ${#found_apks[@]} -gt 1 ]; then name_abi="$variant"; fi
    local suffix=""
    if [ "$PROFILE" = "debug" ]; then
      suffix="-debug"
    elif [ "$UNSIGNED" = 1 ]; then
      suffix="-unsigned"
    fi
    local dest="$OUT_DIR/app-pi-oven-${ver}-android-${name_abi}${suffix}.apk"

    if [ "$PROFILE" = "debug" ] && [ "$EXPLICIT_KS" = 0 ] && [ "$GEN_KEYSTORE" = 0 ]; then
      install -m 644 "$apk" "$dest"
      ok "Debug APK: $dest"
    else
      sign_one_apk "$apk" "$dest"
    fi
    BUILT_ARTIFACTS+=("$dest")
  done
}

# ── doctor & env ─────────────────────────────────────────────────────────────
do_doctor() {
  activate_runtimes
  step "Toolchain status ($RUNTIMES)"
  printf '  %-14s %s\n' "node"       "$(command -v node >/dev/null 2>&1 && printf '%s (%s)' "$(node -v)" "$(command -v node)" || echo 'MISSING')"
  printf '  %-14s %s\n' "java"       "$(command -v java >/dev/null 2>&1 && printf '%s (%s)' "$(java -version 2>&1 | head -n 1)" "$(command -v java)" || echo 'MISSING')"
  printf '  %-14s %s\n' "ANDROID_HOME" "${ANDROID_HOME:-MISSING}"
  printf '  %-14s %s\n' "NDK_HOME"   "${NDK_HOME:-MISSING}"
  printf '  %-14s %s\n' "apksigner"  "$(command -v apksigner >/dev/null 2>&1 && command -v apksigner || echo 'MISSING')"
  printf '  %-14s %s\n' "zipalign"   "$(command -v zipalign >/dev/null 2>&1 && command -v zipalign || echo 'MISSING')"
  printf '  %-14s %s\n' "tauri"      "$(command -v tauri >/dev/null 2>&1 && printf '%s (%s)' "$(tauri --version)" "$(command -v tauri)" || echo 'MISSING')"
  printf '  %-14s %s\n' "rustc"      "$(command -v rustc >/dev/null 2>&1 && rustc --version || echo 'MISSING')"
  printf '  %-14s %s\n' "clippy"     "$(rustup component list --installed 2>/dev/null | grep '^clippy' || echo 'MISSING')"
  printf '  %-14s %s\n' "rust targets" "$(rustup target list --installed 2>/dev/null | tr '\n' ' ')"
  printf '  %-14s %s\n' "keystore"   "$([ -f "$KS_PATH" ] && printf '%s (alias=%s)' "$KS_PATH" "$KS_ALIAS" || printf 'not found (%s)' "$KS_PATH")"
}

# ── dispatch ─────────────────────────────────────────────────────────────────
for target in "${TARGETS[@]}"; do
  case "$target" in
    setup)    do_setup ;;
    web)      do_web ;;
    server)   do_server ;;
    android|mobile|apk) do_android ;;
    all)
      do_web
      do_server
      do_android
      ;;
    keystore) do_keystore ;;
    sign)
      in_apk=$(abspath "$SIGN_INPUT")
      if [ -n "$SIGN_OUT" ]; then
        out_apk=$(abspath "$SIGN_OUT")
      else
        base=$(basename "$in_apk" .apk)
        base="${base%-unsigned}"
        mkdir -p "$OUT_DIR"
        out_apk="$OUT_DIR/${base}-signed.apk"
      fi
      sign_one_apk "$in_apk" "$out_apk"
      BUILT_ARTIFACTS+=("$out_apk")
      ;;
    doctor)   do_doctor ;;
    env)
      write_env_sh
      cat "$RUNTIMES/env.sh"
      exit 0 ;;
  esac
done

# ── summary & SHA256SUMS ─────────────────────────────────────────────────────
if [ ${#BUILT_ARTIFACTS[@]} -gt 0 ]; then
  step "Build artifacts"
  wrote_sums=0
  files=()
  for f in "${BUILT_ARTIFACTS[@]}"; do
    if [ "$(dirname "$f")" = "$OUT_DIR" ]; then files+=("$(basename "$f")"); fi
  done
  if [ ${#files[@]} -gt 0 ]; then
    (cd "$OUT_DIR" && sha256sum -- "${files[@]}" > SHA256SUMS)
    wrote_sums=1
  fi
  for f in "${BUILT_ARTIFACTS[@]}"; do
    sz=$(du -h "$f" | awk '{print $1}')
    printf '  %-8s %s\n' "$sz" "$f"
  done
  if [ "$wrote_sums" = 1 ]; then
    info "Checksums written to $OUT_DIR/SHA256SUMS"
  fi
fi
