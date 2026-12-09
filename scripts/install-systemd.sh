#!/usr/bin/env bash
set -euo pipefail

# OpenMirasim Linux systemd service installer & manager
#
# Installs OpenMirasim (`om-server`, `om-cli`, optional `om-gateway` and
# `om-gui-bridge`, plus the bundled Web UI) as clean, production-ready Linux
# systemd services.
#
# Quick usage:
#   # 1. From an extracted Linux release tarball (auto-detects ./bin & ./web):
#   sudo ./install-systemd.sh
#
#   # 2. One-command online install from GitHub Releases (with SHA-256 verification):
#   curl -fsSL https://raw.githubusercontent.com/SQMY-dor/openmirasim/main/scripts/install-systemd.sh \
#     | sudo bash -s -- --bind 0.0.0.0:4939
#
#   # 3. From a local source build (target/release + apps/web/dist):
#   sudo bash scripts/install-systemd.sh --from-source --bind 0.0.0.0:4939
#
#   # 4. Check status or uninstall:
#   sudo bash scripts/install-systemd.sh --status
#   sudo bash scripts/install-systemd.sh --uninstall [--purge]

DEFAULT_REPO="SQMY-dor/openmirasim"
REPO="$DEFAULT_REPO"
VERSION="latest"
SOURCE_MODE="auto" # auto | dir | source | release
FROM_DIR=""

PREFIX="/opt/openmirasim"
CONFIG_DIR="/etc/openmirasim"
DATA_DIR="/var/lib/openmirasim"
UNIT_DIR="/etc/systemd/system"
BIN_LINK_DIR="/usr/local/bin"

SERVICE_USER="openmirasim"
SERVICE_GROUP=""

BIND_ADDR="0.0.0.0:4939"
SPACE_NAME="default"
OWNER_NAME="Owner"
ALLOWED_HOSTS=""
CORS_ORIGIN=""
STATIC_TOKEN=""
ALLOW_DIRECT_SANDBOX=0
WITH_WEB=1

WITH_GATEWAY=0
GATEWAY_BIND="127.0.0.1:4950"

WITH_GUI_BRIDGE=0
GUI_BRIDGE_BIND="127.0.0.1:4941"
GUI_DRIVER="auto"

FORCE_CONFIG=0
NO_START=0
DRY_RUN=0
ACTION="install" # install | status | uninstall
PURGE=0
ASSUME_YES=0

BIND_SET=0
SPACE_NAME_SET=0
OWNER_NAME_SET=0
ALLOWED_HOSTS_SET=0
CORS_ORIGIN_SET=0
STATIC_TOKEN_SET=0
NO_WEB_SET=0

SERVER_UNIT="openmirasim-server.service"
GATEWAY_UNIT="openmirasim-gateway.service"
GUI_BRIDGE_UNIT="openmirasim-gui-bridge.service"

TEMP_DIRS=()
STOPPED_UNITS=()
STAGED_WEB_DIR=""
WEB_BACKUP_DIR=""

cleanup() {
  if [ -n "$WEB_BACKUP_DIR" ]; then
    local previous="$WEB_BACKUP_DIR/web"
    if [ -e "$previous" ] || [ -L "$previous" ]; then
      if [[ ! -e "$PREFIX/web" && ! -L "$PREFIX/web" ]] && mv -T -- "$previous" "$PREFIX/web"; then
        warn "Restored previous Web UI at $PREFIX/web"
      else
        warn "Previous Web UI retained at $previous"
      fi
    fi
    rmdir -- "$WEB_BACKUP_DIR" 2>/dev/null || true
  fi
  local d
  for d in "${TEMP_DIRS[@]:-}"; do
    if [ -n "$d" ] && [ -d "$d" ]; then
      rm -rf "$d"
    fi
  done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# ---------- Logging ----------
if [ -t 1 ]; then
  C_RESET=$'\033[0m'
  C_BOLD=$'\033[1m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_CYAN=$'\033[36m'
else
  C_RESET=""
  C_BOLD=""
  C_GREEN=""
  C_YELLOW=""
  C_RED=""
  C_CYAN=""
fi

info()  { printf '%s[INFO]%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()    { printf '%s[ OK ]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn()  { printf '%s[WARN]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()   { printf '%s[ERR ]%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()   { err "$*"; exit 1; }

usage() {
  cat <<'EOF'
OpenMirasim Linux systemd service installer

Usage:
  sudo bash install-systemd.sh [OPTIONS]

Actions:
  (default)                   Install or upgrade OpenMirasim systemd service(s)
  --status                    Show systemd status, health check, and URLs
  --uninstall                 Stop, disable, and remove systemd units & binaries
  --purge                     With --uninstall, also remove config & data dirs
  -h, --help                  Show this help message

Source options:
  --from-dir <dir>            Install from an extracted bundle dir (containing bin/ and web/)
  --from-source [repo_dir]    Install from a local Cargo + pnpm build (target/release & apps/web/dist)
  --version <tag|latest>      GitHub Release version to download (default: latest)
  --repo <owner/repo>         GitHub repository for releases (default: SQMY-dor/openmirasim)

Server configuration:
  --bind <ip:port>            OM_BIND listen address (default: 0.0.0.0:4939)
  --space-name <name>         Default space name OM_SPACE_NAME (default: default)
  --owner-name <name>         Initial Owner display name OM_OWNER_NAME (default: Owner)
  --allowed-hosts <csv>       Comma-separated OM_ALLOWED_HOSTS (optional)
  --cors-origin <origin>      Optional OM_CORS_ORIGIN
  --token <secret>            Optional static OM_TOKEN (omit to use pure omt_... RBAC tokens)
  --allow-direct-sandbox      Enable direct host execution when bubblewrap is unavailable
  --no-web                    Do not install or serve bundled Web UI static assets

Optional companion services:
  --with-gateway              Also install & enable openmirasim-gateway.service
  --gateway-bind <ip:port>    OM_GATEWAY_BIND address (default: 127.0.0.1:4950)
  --with-gui-bridge           Also install & enable openmirasim-gui-bridge.service
  --gui-bridge-bind <ip:port> OM_GUI_BRIDGE_BIND address (default: 127.0.0.1:4941)
  --gui-driver <mode>         OM_GUI_DRIVER: auto | x11 | simulated (default: auto)

Paths & system account:
  --user <name>               System user to run services (default: openmirasim)
  --group <name>              System group (default: same as --user)
  --prefix <dir>              Install directory for bin/ and web/ (default: /opt/openmirasim)
  --config-dir <dir>          Configuration directory (default: /etc/openmirasim)
  --data-dir <dir>            Persistent data directory (default: /var/lib/openmirasim)
  --unit-dir <dir>            systemd unit directory (default: /etc/systemd/system)
  --bin-link-dir <dir>        Symlink directory on PATH (default: /usr/local/bin)

Behavior flags:
  --force-config              Overwrite existing /etc/openmirasim/*.env (backs up old files)
  --no-start                  Install and enable units without starting them
  --dry-run                   Print planned actions and generated files without modifying system
  -y, --yes                   Non-interactive mode
EOF
}

# ---------- Argument Parsing ----------
require_value() {
  if [ "$#" -lt 2 ] || [ -z "$2" ]; then
    die "Option '$1' requires a non-empty argument."
  fi
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --from-dir)
      require_value "$@"
      SOURCE_MODE="dir"
      FROM_DIR="$2"
      shift 2
      ;;
    --from-source)
      SOURCE_MODE="source"
      if [ "$#" -ge 2 ] && [[ "$2" != -* ]]; then
        FROM_DIR="$2"
        shift 2
      else
        shift
      fi
      ;;
    --version)
      require_value "$@"
      VERSION="$2"
      if [ "$SOURCE_MODE" = "auto" ]; then
        SOURCE_MODE="release"
      fi
      shift 2
      ;;
    --repo)
      require_value "$@"
      REPO="$2"
      shift 2
      ;;
    --bind)
      require_value "$@"
      BIND_ADDR="$2"
      BIND_SET=1
      shift 2
      ;;
    --space-name)
      require_value "$@"
      SPACE_NAME="$2"
      SPACE_NAME_SET=1
      shift 2
      ;;
    --owner-name)
      require_value "$@"
      OWNER_NAME="$2"
      OWNER_NAME_SET=1
      shift 2
      ;;
    --allowed-hosts)
      require_value "$@"
      ALLOWED_HOSTS="$2"
      ALLOWED_HOSTS_SET=1
      shift 2
      ;;
    --cors-origin)
      require_value "$@"
      CORS_ORIGIN="$2"
      CORS_ORIGIN_SET=1
      shift 2
      ;;
    --token)
      require_value "$@"
      STATIC_TOKEN="$2"
      STATIC_TOKEN_SET=1
      shift 2
      ;;
    --allow-direct-sandbox)
      ALLOW_DIRECT_SANDBOX=1
      shift
      ;;
    --no-web)
      WITH_WEB=0
      NO_WEB_SET=1
      shift
      ;;
    --with-gateway)
      WITH_GATEWAY=1
      shift
      ;;
    --gateway-bind)
      require_value "$@"
      GATEWAY_BIND="$2"
      shift 2
      ;;
    --with-gui-bridge)
      WITH_GUI_BRIDGE=1
      shift
      ;;
    --gui-bridge-bind)
      require_value "$@"
      GUI_BRIDGE_BIND="$2"
      shift 2
      ;;
    --gui-driver)
      require_value "$@"
      GUI_DRIVER="$2"
      shift 2
      ;;
    --user)
      require_value "$@"
      SERVICE_USER="$2"
      shift 2
      ;;
    --group)
      require_value "$@"
      SERVICE_GROUP="$2"
      shift 2
      ;;
    --prefix)
      require_value "$@"
      PREFIX="$2"
      shift 2
      ;;
    --config-dir)
      require_value "$@"
      CONFIG_DIR="$2"
      shift 2
      ;;
    --data-dir)
      require_value "$@"
      DATA_DIR="$2"
      shift 2
      ;;
    --unit-dir)
      require_value "$@"
      UNIT_DIR="$2"
      shift 2
      ;;
    --bin-link-dir)
      require_value "$@"
      BIN_LINK_DIR="$2"
      shift 2
      ;;
    --force-config)
      FORCE_CONFIG=1
      shift
      ;;
    --no-start)
      NO_START=1
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --status)
      ACTION="status"
      shift
      ;;
    --uninstall)
      ACTION="uninstall"
      shift
      ;;
    --purge)
      PURGE=1
      shift
      ;;
    -y|--yes)
      ASSUME_YES=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      err "Unknown option: $1"
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$SERVICE_GROUP" ]; then
  SERVICE_GROUP="$SERVICE_USER"
fi

# ---------- Validation Helpers ----------
validate_no_control_chars() {
  local name="$1"
  local value="$2"
  if printf '%s' "$value" | LC_ALL=C grep -q '[[:cntrl:]]'; then
    die "Invalid $name: must not contain control characters or newlines."
  fi
}

validate_identifier() {
  local name="$1"
  local value="$2"
  if [[ ! "$value" =~ ^[a-z_][a-z0-9_-]{0,31}$ ]]; then
    die "Invalid $name '$value': expected POSIX user/group name."
  fi
}

validate_socket_addr() {
  local name="$1"
  local value="$2"
  validate_no_control_chars "$name" "$value"
  if [[ "$value" =~ ^\[([0-9a-fA-F:.]+(%[0-9]+)?)\]:([1-9][0-9]{0,4})$ ]]; then
    local host="${BASH_REMATCH[1]}"
    local port="${BASH_REMATCH[3]}"
    if [[ "$host" != *:* ]]; then
      die "Invalid $name '$value': bracketed host must be a valid IPv6 address."
    fi
    if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
      die "Invalid $name '$value': port out of range (1-65535)."
    fi
    return 0
  fi
  if [[ "$value" =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3}):([1-9][0-9]{0,4})$ ]]; then
    local o1="${BASH_REMATCH[1]}"
    local o2="${BASH_REMATCH[2]}"
    local o3="${BASH_REMATCH[3]}"
    local o4="${BASH_REMATCH[4]}"
    local port="${BASH_REMATCH[5]}"
    if [ "$((10#$o1))" -gt 255 ] || [ "$((10#$o2))" -gt 255 ] || \
       [ "$((10#$o3))" -gt 255 ] || [ "$((10#$o4))" -gt 255 ]; then
      die "Invalid $name '$value': IPv4 octets must be 0-255."
    fi
    if [ "$port" -lt 1 ] || [ "$port" -gt 65535 ]; then
      die "Invalid $name '$value': port out of range (1-65535)."
    fi
    return 0
  fi
  die "Invalid $name '$value': expected <ipv4>:<port> or [<ipv6>]:<port> (e.g. 0.0.0.0:4939)."
}

extract_bind_host() {
  local addr="$1"
  if [[ "$addr" =~ ^\[([^\]]+)\]:[0-9]+$ ]]; then
    printf '%s' "${BASH_REMATCH[1]}"
  else
    printf '%s' "${addr%:*}"
  fi
}

extract_bind_port() {
  local addr="$1"
  printf '%s' "${addr##*:}"
}

is_loopback_bind() {
  local host
  host="$(extract_bind_host "$1")"
  case "$host" in
    127.*|::1|0:0:0:0:0:0:0:1) return 0 ;;
    *) return 1 ;;
  esac
}

read_env_var() {
  local file="$1"
  local key="$2"
  if [ ! -r "$file" ]; then
    return 0
  fi
  local raw
  raw="$(grep -E "^[[:space:]]*${key}=" "$file" | tail -n 1 | cut -d= -f2- | tr -d '\r' || true)"
  raw="${raw#"${raw%%[![:space:]]*}"}"
  raw="${raw%"${raw##*[![:space:]]}"}"
  if [[ "$raw" == \"*\" && "$raw" == *\" ]]; then
    raw="${raw:1:${#raw}-2}"
  elif [[ "$raw" == \'*\' && "$raw" == *\' ]]; then
    raw="${raw:1:${#raw}-2}"
  fi
  printf '%s' "$raw"
}

quote_env_value() {
  local raw="$1"
  # Escape backslashes and double quotes for systemd EnvironmentFile syntax
  local escaped="${raw//\\/\\\\}"
  escaped="${escaped//\"/\\\"}"
  printf '"%s"' "$escaped"
}

normalize_abs_dir() {
  local name="$1"
  local value="$2"
  local reject_root="${3:-0}"
  validate_no_control_chars "$name" "$value"
  if [[ "$value" != /* ]]; then
    die "Invalid $name '$value': must be an absolute path starting with '/'."
  fi
  while [[ "$value" != "/" && "$value" == */ ]]; do
    value="${value%/}"
  done
  if [ "$reject_root" -eq 1 ] && [ "$value" = "/" ]; then
    die "Invalid $name '/': refusing to use root filesystem '/' as a managed directory."
  fi
  printf '%s' "$value"
}

is_standard_unit_dir() {
  local dir="$1"
  while [[ "$dir" != "/" && "$dir" == */ ]]; do
    dir="${dir%/}"
  done
  case "$dir" in
    /etc/systemd/system|/run/systemd/system|/usr/local/lib/systemd/system|/usr/lib/systemd/system|/lib/systemd/system)
      return 0 ;;
    *)
      return 1 ;;
  esac
}

validate_inputs() {
  validate_identifier "--user" "$SERVICE_USER"
  validate_identifier "--group" "$SERVICE_GROUP"
  if [[ ! "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
    die "Invalid --repo '$REPO': expected <owner>/<repo>."
  fi
  if [ "$VERSION" != "latest" ] && [[ ! "$VERSION" =~ ^v?[0-9]+\.[0-9]+\.[0-9][A-Za-z0-9._-]*$ ]]; then
    die "Invalid --version '$VERSION': expected 'latest' or semantic version tag (e.g. v0.1.2)."
  fi
  validate_socket_addr "--bind" "$BIND_ADDR"
  validate_socket_addr "--gateway-bind" "$GATEWAY_BIND"
  validate_socket_addr "--gui-bridge-bind" "$GUI_BRIDGE_BIND"
  validate_no_control_chars "--space-name" "$SPACE_NAME"
  validate_no_control_chars "--owner-name" "$OWNER_NAME"
  validate_no_control_chars "--allowed-hosts" "$ALLOWED_HOSTS"
  validate_no_control_chars "--cors-origin" "$CORS_ORIGIN"
  validate_no_control_chars "--token" "$STATIC_TOKEN"
  PREFIX="$(normalize_abs_dir "--prefix" "$PREFIX" 1)"
  CONFIG_DIR="$(normalize_abs_dir "--config-dir" "$CONFIG_DIR" 1)"
  DATA_DIR="$(normalize_abs_dir "--data-dir" "$DATA_DIR" 1)"
  UNIT_DIR="$(normalize_abs_dir "--unit-dir" "$UNIT_DIR" 1)"
  BIN_LINK_DIR="$(normalize_abs_dir "--bin-link-dir" "$BIN_LINK_DIR" 1)"
  case "$GUI_DRIVER" in
    auto|x11|simulated) ;;
    *) die "Invalid --gui-driver '$GUI_DRIVER': expected auto, x11, or simulated." ;;
  esac
}

require_linux_systemd() {
  if [ "$DRY_RUN" -eq 1 ]; then
    return 0
  fi
  if [ "$(uname -s)" != "Linux" ]; then
    die "This installer targets Linux with systemd (detected: $(uname -s)). Use --dry-run to preview generated files."
  fi
  if ! command -v systemctl >/dev/null 2>&1; then
    die "'systemctl' not found. This host does not appear to run systemd."
  fi
  if [ ! -d /run/systemd/system ]; then
    warn "systemd does not appear to be PID 1 (/run/systemd/system missing)."
    if [ "$NO_START" -eq 0 ] && [ "$ACTION" = "install" ]; then
      warn "Units will be installed, but starting them requires an active systemd init. Consider --no-start."
    fi
  fi
}

require_root() {
  if [ "$DRY_RUN" -eq 1 ]; then
    return 0
  fi
  if [ "$(id -u)" -ne 0 ]; then
    die "Please run as root (e.g. 'sudo bash $0 ...')."
  fi
}

generate_hex_secret() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex 32
  elif [ -r /dev/urandom ]; then
    od -An -tx1 -N32 /dev/urandom | tr -d ' \n'
  else
    die "Cannot generate random secret: neither openssl nor /dev/urandom available."
  fi
}

sha256_string() {
  local val="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    printf '%s' "$val" | sha256sum | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    printf '%s' "$val" | shasum -a 256 | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    printf '%s' "$val" | openssl dgst -sha256 | awk '{print $NF}'
  else
    die "No SHA-256 tool found (need sha256sum, shasum, or openssl)."
  fi
}

verify_file_sha256() {
  local file="$1"
  local expected="$2"
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  elif command -v openssl >/dev/null 2>&1; then
    actual="$(openssl dgst -sha256 "$file" | awk '{print $NF}')"
  else
    die "Cannot verify SHA-256 checksum: neither sha256sum, shasum, nor openssl found."
  fi
  local actual_lc expected_lc
  actual_lc="$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')"
  expected_lc="$(printf '%s' "$expected" | tr '[:upper:]' '[:lower:]')"
  if [ "$actual_lc" != "$expected_lc" ]; then
    die "SHA-256 verification FAILED for $(basename "$file")! expected=$expected actual=$actual"
  fi
  ok "SHA-256 verified: $(basename "$file")"
}

# ---------- Status & Uninstall ----------
detect_lan_ips() {
  if command -v hostname >/dev/null 2>&1 && hostname -I >/dev/null 2>&1; then
    hostname -I | tr ' ' '\n' | grep -E '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$' | grep -v '^127\.' | head -n 5 || true
  elif command -v ip >/dev/null 2>&1; then
    ip -4 -o addr show scope global 2>/dev/null | awk '{print $4}' | cut -d/ -f1 | head -n 5 || true
  fi
}

detect_lan_ipv6s() {
  if command -v ip >/dev/null 2>&1; then
    ip -6 -o addr show scope global 2>/dev/null | awk '{print $4}' | cut -d/ -f1 | grep -v '^::1$' | head -n 5 || true
  elif command -v hostname >/dev/null 2>&1 && hostname -I >/dev/null 2>&1; then
    hostname -I | tr ' ' '\n' | grep -E '^[0-9a-fA-F:]+$' | grep ':' | grep -viE '^(::1|fe80:)' | head -n 5 || true
  fi
}

local_connect_url() {
  local bind="$1"
  local host port
  host="$(extract_bind_host "$bind")"
  port="$(extract_bind_port "$bind")"
  case "$host" in
    0.0.0.0|"") printf 'http://127.0.0.1:%s' "$port" ;;
    "::"|0:0:0:0:0:0:0:0) printf 'http://[::1]:%s' "$port" ;;
    *:*) printf 'http://[%s]:%s' "$host" "$port" ;;
    *) printf 'http://%s:%s' "$host" "$port" ;;
  esac
}

list_reachable_urls() {
  local bind="$1"
  local host port ip
  host="$(extract_bind_host "$bind")"
  port="$(extract_bind_port "$bind")"
  case "$host" in
    0.0.0.0)
      for ip in $(detect_lan_ips); do
        printf 'http://%s:%s\n' "$ip" "$port"
      done
      ;;
    "::"|0:0:0:0:0:0:0:0)
      for ip in $(detect_lan_ipv6s); do
        printf 'http://[%s]:%s\n' "$ip" "$port"
      done
      local v6only="0"
      if [ -r /proc/sys/net/ipv6/bindv6only ]; then
        v6only="$(tr -d '[:space:]' < /proc/sys/net/ipv6/bindv6only 2>/dev/null || echo 0)"
      fi
      if [ "$v6only" = "0" ]; then
        for ip in $(detect_lan_ips); do
          printf 'http://%s:%s\n' "$ip" "$port"
        done
      fi
      ;;
    *)
      printf '%s\n' "$(local_connect_url "$bind")"
      ;;
  esac
}

health_check_url() {
  printf '%s/healthz' "$(local_connect_url "$1")"
}

probe_healthz() {
  local hc_url="$1"
  local timeout="${2:-2}"
  # Pass -g (--globoff) for bracketed IPv6 URLs and Host: localhost so om-server's
  # HostPolicy accepts /healthz even when OM_BIND is a specific IP with OM_ALLOWED_HOSTS.
  curl -g -fsS --max-time "$timeout" -H "Host: localhost" "$hc_url" >/dev/null 2>&1
}

do_status() {
  require_linux_systemd
  local effective_bind="$BIND_ADDR"
  if [ -r "$CONFIG_DIR/server.env" ]; then
    local cfg_bind
    cfg_bind="$(read_env_var "$CONFIG_DIR/server.env" "OM_BIND")"
    if [ -n "$cfg_bind" ]; then
      effective_bind="$cfg_bind"
    fi
  fi

  info "=== OpenMirasim systemd Status ==="
  local unit
  for unit in "$SERVER_UNIT" "$GATEWAY_UNIT" "$GUI_BRIDGE_UNIT"; do
    if [ -f "$UNIT_DIR/$unit" ]; then
      printf '\n%s--- %s ---%s\n' "$C_BOLD" "$unit" "$C_RESET"
      if [ "$DRY_RUN" -eq 1 ]; then
        info "[dry-run] systemctl status $unit --no-pager"
      elif is_standard_unit_dir "$UNIT_DIR"; then
        systemctl status "$unit" --no-pager -l || true
      else
        info "Unit file staged at $UNIT_DIR/$unit (outside standard systemd search paths; not managed by PID 1 systemd)"
      fi
    fi
  done

  local hc_url
  hc_url="$(health_check_url "$effective_bind")"
  printf '\n'
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] curl -g -fsS -H 'Host: localhost' $hc_url"
  elif command -v curl >/dev/null 2>&1; then
    if probe_healthz "$hc_url" 3; then
      ok "Health check passed: $hc_url"
    else
      warn "Health check did not respond yet at $hc_url"
    fi
  fi

  local url
  info "Config file : $CONFIG_DIR/server.env"
  info "Data dir    : $DATA_DIR"
  if [ -f "$DATA_DIR/bootstrap-owner.token" ]; then
    info "Owner token : $DATA_DIR/bootstrap-owner.token (view with: sudo cat $DATA_DIR/bootstrap-owner.token)"
  fi
  if is_loopback_bind "$effective_bind"; then
    info "Local URL   : $(local_connect_url "$effective_bind")"
  else
    for url in $(list_reachable_urls "$effective_bind"); do
      info "LAN URL     : $url"
    done
  fi
}

do_uninstall() {
  require_linux_systemd
  require_root
  if [ "$PURGE" -eq 1 ] && [ "$DRY_RUN" -eq 0 ] && [ "$ASSUME_YES" -eq 0 ]; then
    if [ ! -t 0 ]; then
      die "Refusing to purge $CONFIG_DIR and $DATA_DIR in non-interactive mode without --yes."
    fi
    printf '%sThis will uninstall OpenMirasim and permanently delete %s and %s (SQLite DB, sessions, tokens). Continue? [y/N] %s' \
      "$C_YELLOW" "$CONFIG_DIR" "$DATA_DIR" "$C_RESET"
    local reply=""
    read -r reply || die "Aborted purge."
    case "$reply" in
      y|Y|yes|YES) ;;
      *) die "Aborted purge." ;;
    esac
  fi

  info "Uninstalling OpenMirasim systemd services..."

  local unit
  for unit in "$SERVER_UNIT" "$GATEWAY_UNIT" "$GUI_BRIDGE_UNIT"; do
    if [ "$DRY_RUN" -eq 1 ]; then
      if is_standard_unit_dir "$UNIT_DIR"; then
        info "[dry-run] systemctl disable --now $unit (if present)"
      fi
      info "[dry-run] rm -f $UNIT_DIR/$unit"
    else
      if is_standard_unit_dir "$UNIT_DIR" && [ -d /run/systemd/system ] && systemctl list-unit-files "$unit" >/dev/null 2>&1; then
        systemctl disable --now "$unit" >/dev/null 2>&1 || true
      fi
      rm -f "$UNIT_DIR/$unit"
    fi
  done

  if [ "$DRY_RUN" -eq 1 ]; then
    if is_standard_unit_dir "$UNIT_DIR"; then
      info "[dry-run] systemctl daemon-reload"
    fi
  elif is_standard_unit_dir "$UNIT_DIR" && [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    systemctl reset-failed >/dev/null 2>&1 || true
  fi

  local bin canon_prefix
  canon_prefix="$(readlink -f "$PREFIX" 2>/dev/null || printf '%s' "$PREFIX")"
  for bin in om-server om-cli om-gateway om-gui-bridge; do
    local link="$BIN_LINK_DIR/$bin"
    if [ "$DRY_RUN" -eq 1 ]; then
      info "[dry-run] rm -f $link (if symlink into $PREFIX)"
    elif [ -L "$link" ]; then
      local raw_target resolved_target
      raw_target="$(readlink "$link" 2>/dev/null || true)"
      resolved_target="$(readlink -f "$link" 2>/dev/null || true)"
      case "$raw_target" in
        "${PREFIX}"/*) rm -f "$link"; continue ;;
      esac
      case "$resolved_target" in
        "${PREFIX}"/*|"${canon_prefix}"/*) rm -f "$link" ;;
      esac
    fi
  done

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] rm -rf $PREFIX"
  else
    rm -rf "$PREFIX"
  fi

  if [ "$PURGE" -eq 1 ]; then
    if [ "$DRY_RUN" -eq 1 ]; then
      info "[dry-run] rm -rf $CONFIG_DIR $DATA_DIR"
    else
      rm -rf "$CONFIG_DIR" "$DATA_DIR"
      ok "Purged config ($CONFIG_DIR) and data ($DATA_DIR)."
    fi
  else
    info "Preserved configuration ($CONFIG_DIR) and data ($DATA_DIR). Re-run with --uninstall --purge to remove them."
  fi

  ok "OpenMirasim systemd services uninstalled."
}

# ---------- Source Resolution ----------
SCRIPT_DIR=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi

RESOLVED_BIN_DIR=""
RESOLVED_WEB_DIR=""

resolve_release_tag() {
  if [ "$VERSION" != "latest" ]; then
    if [[ "$VERSION" != v* ]]; then
      printf 'v%s' "$VERSION"
    else
      printf '%s' "$VERSION"
    fi
    return 0
  fi

  if ! command -v curl >/dev/null 2>&1; then
    die "'curl' is required to download releases from GitHub."
  fi
  local final_url tag
  final_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
  tag="${final_url##*/}"
  if [[ ! "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+ ]]; then
    die "Failed to resolve latest release tag from GitHub (got '$tag' from '$final_url'). Pass --version vX.Y.Z explicitly."
  fi
  printf '%s' "$tag"
}

resolve_source() {
  if [ "$SOURCE_MODE" = "auto" ]; then
    if [ -n "$SCRIPT_DIR" ] && [ -x "$SCRIPT_DIR/bin/om-server" ]; then
      SOURCE_MODE="dir"
      FROM_DIR="$SCRIPT_DIR"
      info "Auto-detected release bundle at $FROM_DIR"
    elif [ -x "./bin/om-server" ]; then
      SOURCE_MODE="dir"
      FROM_DIR="$(pwd)"
      info "Auto-detected release bundle at $FROM_DIR"
    elif [ -n "$SCRIPT_DIR" ] && [ -x "$SCRIPT_DIR/../target/release/om-server" ]; then
      SOURCE_MODE="source"
      FROM_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
      info "Auto-detected local release build at $FROM_DIR"
    elif [ -x "./target/release/om-server" ]; then
      SOURCE_MODE="source"
      FROM_DIR="$(pwd)"
      info "Auto-detected local release build at $FROM_DIR"
    else
      SOURCE_MODE="release"
      info "No local bundle found; will download release tarball from GitHub ($REPO)."
    fi
  fi

  case "$SOURCE_MODE" in
    dir)
      [ -n "$FROM_DIR" ] || die "--from-dir path cannot be empty."
      [ -d "$FROM_DIR" ] || die "Bundle directory does not exist: $FROM_DIR"
      if [ -x "$FROM_DIR/bin/om-server" ]; then
        RESOLVED_BIN_DIR="$FROM_DIR/bin"
      elif [ -x "$FROM_DIR/om-server" ]; then
        RESOLVED_BIN_DIR="$FROM_DIR"
      elif [ "$DRY_RUN" -eq 1 ]; then
        RESOLVED_BIN_DIR="$FROM_DIR/bin"
      else
        die "Could not find executable 'om-server' in '$FROM_DIR/bin' or '$FROM_DIR'."
      fi
      if [ -f "$FROM_DIR/web/index.html" ]; then
        RESOLVED_WEB_DIR="$FROM_DIR/web"
      fi
      ;;

    source)
      local repo_root="$FROM_DIR"
      if [ -z "$repo_root" ]; then
        if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/../Cargo.toml" ]; then
          repo_root="$(cd "$SCRIPT_DIR/.." && pwd)"
        else
          repo_root="$(pwd)"
        fi
      fi
      RESOLVED_BIN_DIR="$repo_root/target/release"
      if [ "$DRY_RUN" -eq 0 ] && [ ! -x "$RESOLVED_BIN_DIR/om-server" ]; then
        die "Missing $RESOLVED_BIN_DIR/om-server. Build first with: cargo build --release --bin om-server --bin om-cli --bin om-gateway --bin om-gui-bridge"
      fi
      if [ -f "$repo_root/apps/web/dist/index.html" ]; then
        RESOLVED_WEB_DIR="$repo_root/apps/web/dist"
      elif [ "$WITH_WEB" -eq 1 ] && [ "$DRY_RUN" -eq 0 ]; then
        warn "Built Web UI not found at $repo_root/apps/web/dist/index.html (run 'pnpm build' first, or pass --no-web)."
      fi
      ;;

    release)
      local arch
      arch="$(uname -m)"
      case "$arch" in
        x86_64|amd64) arch="x86_64" ;;
        *)
          if [ "$DRY_RUN" -eq 1 ]; then
            warn "Pre-built GitHub Release tarballs currently ship for x86_64 (host arch: $arch)."
            arch="x86_64"
          else
            die "Pre-built GitHub Release tarballs currently target x86_64 (detected '$arch'). Build from source and use --from-source."
          fi
          ;;
      esac

      if [ "$DRY_RUN" -eq 1 ]; then
        info "[dry-run] Would download openmirasim-${VERSION}-linux-${arch}.tar.gz + SHA256SUMS.txt from https://github.com/${REPO}/releases"
        RESOLVED_BIN_DIR="<downloaded>/bin"
        RESOLVED_WEB_DIR="<downloaded>/web"
        return 0
      fi

      command -v curl >/dev/null 2>&1 || die "'curl' is required to download release packages."
      command -v tar >/dev/null 2>&1 || die "'tar' is required to extract release packages."

      local tag archive base_url workdir
      tag="$(resolve_release_tag)"
      archive="openmirasim-${tag}-linux-${arch}.tar.gz"
      base_url="https://github.com/${REPO}/releases/download/${tag}"
      workdir="$(mktemp -d)"
      TEMP_DIRS+=("$workdir")

      info "Downloading ${archive} (${tag}) from ${REPO}..."
      curl -fL --retry 3 --retry-delay 2 -o "$workdir/$archive" "${base_url}/${archive}"
      info "Downloading SHA256SUMS.txt for integrity verification..."
      curl -fL --retry 3 --retry-delay 2 -o "$workdir/SHA256SUMS.txt" "${base_url}/SHA256SUMS.txt"

      local expected_sha
      expected_sha="$(awk -v name="$archive" '$2 == name || $2 == ("*" name) { print $1; exit }' "$workdir/SHA256SUMS.txt")"
      if [ -z "$expected_sha" ]; then
        die "Entry for '${archive}' not found in SHA256SUMS.txt!"
      fi
      verify_file_sha256 "$workdir/$archive" "$expected_sha"

      mkdir -p "$workdir/extract"
      tar -xzf "$workdir/$archive" -C "$workdir/extract"
      local extracted_root
      extracted_root="$(find "$workdir/extract" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
      [ -n "$extracted_root" ] || die "Unexpected tarball structure: no top-level directory found."
      RESOLVED_BIN_DIR="$extracted_root/bin"
      if [ -f "$extracted_root/web/index.html" ]; then
        RESOLVED_WEB_DIR="$extracted_root/web"
      fi
      ;;
  esac
}

# ---------- Pre-flight bubblewrap probe ----------
effective_allow_direct_sandbox() {
  if [ "$ALLOW_DIRECT_SANDBOX" -eq 1 ]; then
    return 0
  fi
  if [ "$FORCE_CONFIG" -eq 0 ] && [ -r "$CONFIG_DIR/server.env" ]; then
    local val
    val="$(read_env_var "$CONFIG_DIR/server.env" "OM_ALLOW_DIRECT_SANDBOX")"
    case "$val" in
      1|true|TRUE|yes|YES) return 0 ;;
    esac
  fi
  return 1
}

check_bwrap_readiness() {
  if effective_allow_direct_sandbox; then
    warn "Direct sandbox enabled. Agent commands can execute directly as user '$SERVICE_USER'."
    return 0
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] Would probe bubblewrap (bwrap) availability and unprivileged namespaces as '$SERVICE_USER'"
    return 0
  fi

  if ! command -v bwrap >/dev/null 2>&1; then
    warn "bubblewrap ('bwrap') is NOT installed. om-server refuses to start without bwrap unless --allow-direct-sandbox is passed."
    warn "Install it first:  sudo apt-get install -y bubblewrap   (Debian/Ubuntu)"
    warn "                   sudo dnf install -y bubblewrap       (Fedora/RHEL/Rocky)"
    warn "                   sudo pacman -S bubblewrap            (Arch)"
    warn "Or re-run this script with --allow-direct-sandbox if running in an unprivileged container/VPS."
    return 1
  fi

  # Probe the same namespaces and minimal system binds BwrapSandbox::probe() requires
  # (avoids --ro-bind / / hitting unrelated unreadable submounts under / such as
  # /run/credentials or Docker mounts, while catching Ubuntu 24.04+ AppArmor userns
  # restrictions and container net/pid/uts/ipc/cgroup limits).
  local probe_cmd=(
    bwrap
    --die-with-parent
    --new-session
    --unshare-all
    --unshare-user
    --hostname om-sandbox
    --proc /proc
    --dev /dev
    --tmpfs /tmp
  )
  local true_bin=""
  true_bin="$(type -P true 2>/dev/null || true)"
  case "$true_bin" in
    /usr/*|/bin/*|/sbin/*)
      local sys_path link_target
      for sys_path in /usr /bin /sbin /lib /lib32 /lib64 /libx32; do
        if [ -L "$sys_path" ]; then
          link_target="$(readlink "$sys_path")"
          probe_cmd+=(--symlink "$link_target" "$sys_path")
        elif [ -d "$sys_path" ]; then
          probe_cmd+=(--ro-bind "$sys_path" "$sys_path")
        fi
      done
      if [ -r /etc/ld.so.cache ]; then
        probe_cmd+=(--ro-bind /etc/ld.so.cache /etc/ld.so.cache)
      fi
      probe_cmd+=(--chdir / -- "$true_bin")
      ;;
    *)
      probe_cmd+=(--ro-bind / / --chdir / -- "${true_bin:-true}")
      ;;
  esac

  local probe_ok=0
  local probe_err=""
  if id "$SERVICE_USER" >/dev/null 2>&1; then
    if command -v runuser >/dev/null 2>&1; then
      if probe_err="$(cd / && runuser -u "$SERVICE_USER" -- "${probe_cmd[@]}" 2>&1)"; then
        probe_ok=1
      fi
    elif command -v su >/dev/null 2>&1; then
      if probe_err="$(cd / && su -s /bin/sh "$SERVICE_USER" -c 'exec "$@"' _ "${probe_cmd[@]}" 2>&1)"; then
        probe_ok=1
      fi
    elif command -v setpriv >/dev/null 2>&1; then
      local uid gid
      uid="$(id -u "$SERVICE_USER")"
      gid="$(id -g "$SERVICE_USER")"
      if probe_err="$(cd / && setpriv --reuid="$uid" --regid="$gid" --clear-groups -- "${probe_cmd[@]}" 2>&1)"; then
        probe_ok=1
      fi
    else
      warn "Neither runuser, su, nor setpriv is available to probe bwrap as '$SERVICE_USER'."
    fi
  fi

  if [ "$probe_ok" -eq 1 ]; then
    ok "bubblewrap (bwrap) sandbox probe passed as '$SERVICE_USER'."
    return 0
  fi

  warn "bubblewrap ('bwrap') is installed, but creating an unprivileged sandbox failed for '$SERVICE_USER'!"
  if [ -n "$probe_err" ]; then
    warn "bwrap probe output: $(printf '%s' "$probe_err" | head -n 1)"
  fi
  if [ -r /proc/sys/kernel/apparmor_restrict_unprivileged_userns ] && \
     [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)" = "1" ]; then
    warn "Detected Ubuntu 24.04+ kernel.apparmor_restrict_unprivileged_userns=1."
    warn "Load an AppArmor profile granting userns to /usr/bin/bwrap (sudo apt-get install -y apparmor bubblewrap && sudo systemctl reload apparmor),"
    warn "or re-run this script with --allow-direct-sandbox if you trust this host."
  else
    warn "This container/kernel may block user/network/pid namespaces. Re-run with --allow-direct-sandbox if you trust this host."
  fi
  return 1
}

# ---------- Account & Directory Setup ----------
ensure_user_and_dirs() {
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] Ensure system group '$SERVICE_GROUP' and system user '$SERVICE_USER' (home=$DATA_DIR, nologin shell)"
    info "[dry-run] Create directories: $PREFIX/bin, $PREFIX/web, $CONFIG_DIR (0750), $DATA_DIR (0700)"
    return 0
  fi

  if ! getent group "$SERVICE_GROUP" >/dev/null 2>&1; then
    info "Creating system group '$SERVICE_GROUP'..."
    groupadd --system "$SERVICE_GROUP"
  fi

  local nologin_shell="/usr/sbin/nologin"
  if [ ! -x "$nologin_shell" ]; then
    if [ -x /sbin/nologin ]; then
      nologin_shell="/sbin/nologin"
    else
      nologin_shell="/bin/false"
    fi
  fi

  if ! id -u "$SERVICE_USER" >/dev/null 2>&1; then
    info "Creating system user '$SERVICE_USER'..."
    useradd --system \
      --gid "$SERVICE_GROUP" \
      --home-dir "$DATA_DIR" \
      --no-create-home \
      --shell "$nologin_shell" \
      --comment "OpenMirasim service account" \
      "$SERVICE_USER"
  fi

  install -d -m 0755 -o root -g root "$PREFIX" "$PREFIX/bin"
  install -d -m 0750 -o root -g "$SERVICE_GROUP" "$CONFIG_DIR"
  install -d -m 0700 -o "$SERVICE_USER" -g "$SERVICE_GROUP" "$DATA_DIR"
  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    install -d -m 0700 -o "$SERVICE_USER" -g "$SERVICE_GROUP" "$DATA_DIR/gui-profiles"
  fi
}

# ---------- Install Binaries & Web Assets ----------
PAYLOAD_BINS=()
resolve_payload_binaries() {
  local candidates=(om-server om-cli)
  if [ "$WITH_GATEWAY" -eq 1 ] || [ -x "$RESOLVED_BIN_DIR/om-gateway" ]; then
    candidates+=(om-gateway)
  fi
  if [ "$WITH_GUI_BRIDGE" -eq 1 ] || [ -x "$RESOLVED_BIN_DIR/om-gui-bridge" ]; then
    candidates+=(om-gui-bridge)
  fi

  local bin src
  for bin in "${candidates[@]}"; do
    src="$RESOLVED_BIN_DIR/$bin"
    # A dry run can describe a release or build that is not on disk yet.
    if [ "$DRY_RUN" -eq 1 ] || { [ -f "$src" ] && [ -r "$src" ]; }; then
      PAYLOAD_BINS+=("$bin")
    elif [ "$bin" = "om-server" ]; then
      die "Required binary missing or unreadable: $src"
    elif [ "$bin" = "om-gateway" ] && [ "$WITH_GATEWAY" -eq 1 ]; then
      die "Requested --with-gateway, but binary missing or unreadable: $src"
    elif [ "$bin" = "om-gui-bridge" ] && [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
      die "Requested --with-gui-bridge, but binary missing or unreadable: $src"
    else
      warn "Optional binary missing or unreadable, skipping: $bin"
    fi
  done
}

stage_web_assets() {
  if [ "$DRY_RUN" -eq 1 ] || [ "$WITH_WEB" -eq 0 ]; then
    return 0
  fi
  if [ -z "$RESOLVED_WEB_DIR" ]; then
    warn "Web UI assets not found; om-server will run without OM_STATIC_DIR unless configured manually."
    WITH_WEB=0
    return 0
  fi
  if [[ "$RESOLVED_WEB_DIR" -ef "$PREFIX/web" ]]; then
    [ -f "$PREFIX/web/index.html" ] || die "Installed Web UI is missing a usable index.html."
    info "Using Web UI static assets already installed at $PREFIX/web"
    return 0
  fi

  # Keep the same parent as the final tree for renames and relative symlinks.
  STAGED_WEB_DIR="$(mktemp -d "$PREFIX/.web-stage.XXXXXX")"
  TEMP_DIRS+=("$STAGED_WEB_DIR")
  cp -a -- "$RESOLVED_WEB_DIR/." "$STAGED_WEB_DIR/"
  chown -R root:root "$STAGED_WEB_DIR"
  chmod -R go-w,a+rX "$STAGED_WEB_DIR"
  [ -f "$STAGED_WEB_DIR/index.html" ] || die "Staged Web UI is missing a usable index.html."
}

install_payload() {
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] Stop running OpenMirasim services (if upgrading)"
    info "[dry-run] Install binaries from $RESOLVED_BIN_DIR to $PREFIX/bin: ${PAYLOAD_BINS[*]}"
    info "[dry-run] Symlink installed binaries into $BIN_LINK_DIR"
    if [ "$WITH_WEB" -eq 1 ]; then
      info "[dry-run] Sync Web UI static assets from ${RESOLVED_WEB_DIR:-<none>} to $PREFIX/web"
    fi
    return 0
  fi

  # Stop active services cleanly before replacing binaries (avoids ETXTBSY)
  # and remember them so upgrades restart every previously running unit.
  local unit
  if is_standard_unit_dir "$UNIT_DIR" && [ -d /run/systemd/system ]; then
    for unit in "$SERVER_UNIT" "$GATEWAY_UNIT" "$GUI_BRIDGE_UNIT"; do
      if systemctl is-active --quiet "$unit" 2>/dev/null; then
        info "Stopping active $unit before upgrade..."
        systemctl stop "$unit"
        STOPPED_UNITS+=("$unit")
      fi
    done
  fi

  mkdir -p "$BIN_LINK_DIR"
  local bin
  for bin in "${PAYLOAD_BINS[@]}"; do
    local src="$RESOLVED_BIN_DIR/$bin"
    install -m 0755 -o root -g root "$src" "$PREFIX/bin/$bin"
    ln -sfn "$PREFIX/bin/$bin" "$BIN_LINK_DIR/$bin"
    ok "Installed $PREFIX/bin/$bin (linked at $BIN_LINK_DIR/$bin)"
  done

  if [ -n "$STAGED_WEB_DIR" ]; then
    if [ -e "$PREFIX/web" ] || [ -L "$PREFIX/web" ]; then
      WEB_BACKUP_DIR="$(mktemp -d "$PREFIX/.web-backup.XXXXXX")"
      mv -T -- "$PREFIX/web" "$WEB_BACKUP_DIR/web"
    fi
    mv -T -- "$STAGED_WEB_DIR" "$PREFIX/web"
    # An absolute index symlink may have resolved through assets in the old tree.
    if [ ! -f "$PREFIX/web/index.html" ]; then
      mv -T -- "$PREFIX/web" "$STAGED_WEB_DIR"
      die "Installed Web UI is missing a usable index.html."
    fi
    if [ -n "$WEB_BACKUP_DIR" ]; then
      TEMP_DIRS+=("$WEB_BACKUP_DIR")
      WEB_BACKUP_DIR=""
    fi
    ok "Installed Web UI static assets to $PREFIX/web"
  fi
}

# ---------- Render & Write Env / Unit Files ----------
GUI_BRIDGE_SHARED_TOKEN=""
GATEWAY_HOST_SECRET=""
GATEWAY_HOST_DIGEST=""

write_managed_file() {
  local dest="$1"
  local mode="$2"
  local owner="$3"
  local group="$4"
  local content="$5"
  local preserve_if_exists="${6:-0}"

  if [ "$preserve_if_exists" -eq 1 ] && [ -f "$dest" ] && [ "$FORCE_CONFIG" -eq 0 ]; then
    info "Preserving existing configuration: $dest (use --force-config to overwrite)"
    return 0
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    printf '\n%s[dry-run] Would write %s (mode=%s owner=%s:%s):%s\n' "$C_BOLD" "$dest" "$mode" "$owner" "$group" "$C_RESET"
    printf '%s\n' "$content"
    return 0
  fi

  if [ "$preserve_if_exists" -eq 1 ] && [ -f "$dest" ] && [ "$FORCE_CONFIG" -eq 1 ]; then
    local backup="${dest}.bak.$(date +%Y%m%d%H%M%S)"
    cp -a "$dest" "$backup"
    warn "Backed up existing $dest to $backup"
  fi

  mkdir -p "$(dirname "$dest")"
  local tmp
  tmp="$(mktemp "${dest}.tmp.XXXXXX")"
  printf '%s\n' "$content" > "$tmp"
  chown "$owner:$group" "$tmp"
  chmod "$mode" "$tmp"
  mv -f "$tmp" "$dest"
  ok "Wrote $dest"
}

render_server_env() {
  local lines=()
  lines+=("# OpenMirasim Central Server environment configuration")
  lines+=("# Managed by install-systemd.sh — edit freely, then run:")
  lines+=("#   sudo systemctl restart openmirasim-server")
  lines+=("")
  lines+=("OM_BIND=$(quote_env_value "$BIND_ADDR")")
  lines+=("OM_DATA_DIR=$(quote_env_value "$DATA_DIR")")
  lines+=("OM_SPACE_NAME=$(quote_env_value "$SPACE_NAME")")
  lines+=("OM_OWNER_NAME=$(quote_env_value "$OWNER_NAME")")
  lines+=("OM_BOOTSTRAP_TOKEN_FILE=$(quote_env_value "$DATA_DIR/bootstrap-owner.token")")
  lines+=("RUST_LOG=info")

  if [ "$WITH_WEB" -eq 1 ]; then
    lines+=("OM_STATIC_DIR=$(quote_env_value "$PREFIX/web")")
  fi
  if [ -n "$ALLOWED_HOSTS" ]; then
    lines+=("OM_ALLOWED_HOSTS=$(quote_env_value "$ALLOWED_HOSTS")")
  else
    lines+=("# OM_ALLOWED_HOSTS=space.example.com,192.168.1.10")
  fi
  if [ -n "$CORS_ORIGIN" ]; then
    lines+=("OM_CORS_ORIGIN=$(quote_env_value "$CORS_ORIGIN")")
  fi
  if [ -n "$STATIC_TOKEN" ]; then
    lines+=("OM_TOKEN=$(quote_env_value "$STATIC_TOKEN")")
  else
    lines+=("# Pure RBAC device tokens (omt_...) are enabled by default.")
    lines+=("# First-run Owner token is written to OM_BOOTSTRAP_TOKEN_FILE (mode 0600).")
  fi

  if [ "$ALLOW_DIRECT_SANDBOX" -eq 1 ]; then
    lines+=("")
    lines+=("# Direct host execution mode (bubblewrap disabled)")
    lines+=("OM_ALLOW_DIRECT_SANDBOX=1")
    if ! is_loopback_bind "$BIND_ADDR"; then
      lines+=("OM_ALLOW_DIRECT_SANDBOX_LAN=1")
    fi
  else
    lines+=("")
    lines+=("# Bubblewrap sandbox is required by default (recommended for production Linux hosts)")
    lines+=("# OM_CGROUPS=system")
    lines+=("# OM_MEMORY_MAX_MB=4096")
    lines+=("# OM_CPU_QUOTA_PERCENT=200")
    lines+=("# OM_PIDS_MAX=512")
  fi

  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    lines+=("")
    lines+=("# Local Antigravity GUI bridge")
    lines+=("OM_GUI_BRIDGE_URL=$(quote_env_value "$(local_connect_url "$GUI_BRIDGE_BIND")")")
    lines+=("OM_GUI_BRIDGE_TOKEN=$(quote_env_value "$GUI_BRIDGE_SHARED_TOKEN")")
  fi

  lines+=("")
  lines+=("# Subscription pools (Claude Code, Codex, OpenAI/Anthropic-compatible APIs) are enabled")
  lines+=("# by default via loopback KeyProxy; credentials are encrypted using OM_CREDENTIAL_KEY")
  lines+=("# or an auto-generated 0600 key at $DATA_DIR/credential.key.")
  lines+=("# OM_CREDENTIAL_KEY=")
  lines+=("# Allow local/LAN HTTP OpenAI/Anthropic-compatible relays (Ollama, vLLM, New-API):")
  lines+=("# OM_ALLOW_PRIVATE_RELAY_UPSTREAMS=1")
  lines+=("")
  lines+=("# Optional static upstream LLM provider keys (subscription pools override per-space):")
  lines+=("# ANTHROPIC_API_KEY=")
  lines+=("# OPENAI_API_KEY=")
  lines+=("# DEEPSEEK_API_KEY=")
  lines+=("# OPENROUTER_API_KEY=")
  lines+=("")
  lines+=("# Optional private E2E relay gateway:")
  lines+=("# OM_GATEWAY_URL=wss://gateway.example.com")
  lines+=("# OM_GATEWAY_SECRET_FILE=$CONFIG_DIR/gateway-host.secret")
  lines+=("# OM_GATEWAY_CLIENT_TICKET=")

  local IFS=$'\n'
  printf '%s' "${lines[*]}"
}

upsert_env_var() {
  local dest="$1"
  local key="$2"
  local rendered_value="$3"
  local line="${key}=${rendered_value}"

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] Would set $line in existing $dest"
    return 0
  fi

  mkdir -p "$(dirname "$dest")"
  local tmp
  tmp="$(mktemp "${dest}.tmp.XXXXXX")"
  OM_UPSERT_KEY="$key" OM_UPSERT_LINE="$line" awk '
    BEGIN {
      k = ENVIRON["OM_UPSERT_KEY"]
      repl = ENVIRON["OM_UPSERT_LINE"]
      found = 0
    }
    $0 ~ ("^[ \t]*" k "=") {
      if (!found) {
        print repl
        found = 1
      }
      next
    }
    { print }
    END {
      if (!found) print repl
    }
  ' "$dest" > "$tmp"
  chown "root:$SERVICE_GROUP" "$tmp"
  chmod 0640 "$tmp"
  mv -f "$tmp" "$dest"
  ok "Updated $key in $dest"
}

render_server_unit() {
  local wants_target="network-online.target"
  local after_target="network-online.target"
  if [ "$WITH_GUI_BRIDGE" -eq 1 ] || [ -f "$UNIT_DIR/$GUI_BRIDGE_UNIT" ]; then
    wants_target="network-online.target ${GUI_BRIDGE_UNIT}"
    after_target="network-online.target ${GUI_BRIDGE_UNIT}"
  fi

  cat <<EOF
[Unit]
Description=OpenMirasim Central Server (om-server)
Documentation=https://github.com/${REPO}
Wants=${wants_target}
After=${after_target}

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_GROUP}
WorkingDirectory=${DATA_DIR}
Environment="HOME=${DATA_DIR}"
Environment="PATH=${PREFIX}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
EnvironmentFile=${CONFIG_DIR}/server.env
ExecStart=${PREFIX}/bin/om-server
Restart=on-failure
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=30
UMask=0077
LimitNOFILE=65536
TasksMax=4096
# Note: Do NOT add ProtectKernelTunables=yes, ProtectKernelModules=yes, PrivateTmp=yes,
# or NoNewPrivileges=yes here: bubblewrap (bwrap) requires an unmasked /proc to mount
# --proc /proc in unprivileged user namespaces, and Ubuntu 24.04+ AppArmor bwrap profile
# transitions fail under NoNewPrivileges. Isolation is enforced per-session by bwrap.
SyslogIdentifier=openmirasim-server

[Install]
WantedBy=multi-user.target
EOF
}

render_gateway_env() {
  cat <<EOF
# OpenMirasim Private E2E Relay Gateway (om-gateway)
# Put a TLS reverse proxy (Caddy/Nginx) in front of OM_GATEWAY_BIND for wss:// access.
OM_GATEWAY_BIND=$(quote_env_value "$GATEWAY_BIND")
OM_GATEWAY_HOST_SECRETS=$(quote_env_value "$GATEWAY_HOST_DIGEST")
OM_GATEWAY_MAX_STREAMS=256
OM_GATEWAY_CLIENT_RATE=120
OM_GATEWAY_CLIENT_CONCURRENT=64
# OM_GATEWAY_TRUST_FORWARDED_FOR=1
# OM_GATEWAY_CLIENT_TICKETS=
RUST_LOG=info
EOF
}

render_gateway_unit() {
  local protect_home_line="ProtectHome=yes"
  case "$PREFIX:$CONFIG_DIR" in
    /home/*|*/home/*|/root/*|*/root/*)
      protect_home_line="# ProtectHome omitted because prefix/config-dir is under /home or /root"
      ;;
  esac

  cat <<EOF
[Unit]
Description=OpenMirasim Encrypted Relay Gateway (om-gateway)
Documentation=https://github.com/${REPO}
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_GROUP}
WorkingDirectory=/
EnvironmentFile=${CONFIG_DIR}/gateway.env
ExecStart=${PREFIX}/bin/om-gateway
Restart=on-failure
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=15
UMask=0077
LimitNOFILE=65536
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
${protect_home_line}
ProtectKernelTunables=yes
ProtectKernelModules=yes
SyslogIdentifier=openmirasim-gateway

[Install]
WantedBy=multi-user.target
EOF
}

render_gui_bridge_env() {
  cat <<EOF
# OpenMirasim Isolated External GUI Bridge (om-gui-bridge)
OM_GUI_BRIDGE_BIND=$(quote_env_value "$GUI_BRIDGE_BIND")
OM_GUI_PROFILE_ROOT=$(quote_env_value "$DATA_DIR/gui-profiles")
OM_GUI_DRIVER=$(quote_env_value "$GUI_DRIVER")
OM_GUI_MAX_SESSIONS=4
OM_GUI_IDLE_TIMEOUT_SECS=1800
OM_GUI_BRIDGE_TOKEN=$(quote_env_value "$GUI_BRIDGE_SHARED_TOKEN")
# OM_ANTIGRAVITY_GUI_BIN=antigravity
# OM_GUI_PUBLIC_URL=https://gui.example.com
RUST_LOG=info
EOF
}

render_gui_bridge_unit() {
  cat <<EOF
[Unit]
Description=OpenMirasim External GUI Bridge (om-gui-bridge)
Documentation=https://github.com/${REPO}
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_GROUP}
WorkingDirectory=${DATA_DIR}
Environment="HOME=${DATA_DIR}"
Environment="PATH=${PREFIX}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
EnvironmentFile=${CONFIG_DIR}/gui-bridge.env
ExecStart=${PREFIX}/bin/om-gui-bridge
Restart=on-failure
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=20
UMask=0077
LimitNOFILE=16384
PrivateTmp=yes
SyslogIdentifier=openmirasim-gui-bridge

[Install]
WantedBy=multi-user.target
EOF
}

write_configs_and_units() {
  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    if [ -r "$CONFIG_DIR/gui-bridge.env" ] && [ "$FORCE_CONFIG" -eq 0 ]; then
      GUI_BRIDGE_SHARED_TOKEN="$(read_env_var "$CONFIG_DIR/gui-bridge.env" "OM_GUI_BRIDGE_TOKEN")"
    fi
    if [ -z "$GUI_BRIDGE_SHARED_TOKEN" ] && [ -r "$CONFIG_DIR/server.env" ] && [ "$FORCE_CONFIG" -eq 0 ]; then
      GUI_BRIDGE_SHARED_TOKEN="$(read_env_var "$CONFIG_DIR/server.env" "OM_GUI_BRIDGE_TOKEN")"
    fi
    if [ -z "$GUI_BRIDGE_SHARED_TOKEN" ]; then
      GUI_BRIDGE_SHARED_TOKEN="$(generate_hex_secret)"
    fi
  fi

  if [ "$WITH_GATEWAY" -eq 1 ]; then
    if [ -r "$CONFIG_DIR/gateway-host.secret" ] && [ "$FORCE_CONFIG" -eq 0 ]; then
      GATEWAY_HOST_SECRET="$(tr -d '\r\n' < "$CONFIG_DIR/gateway-host.secret")"
      GATEWAY_HOST_DIGEST="$(sha256_string "$GATEWAY_HOST_SECRET")"
    elif [ "$DRY_RUN" -eq 0 ] && [ -x "$PREFIX/bin/om-gateway" ]; then
      local out
      out="$("$PREFIX/bin/om-gateway" new-secret)"
      GATEWAY_HOST_SECRET="$(printf '%s\n' "$out" | tr -d '\r' | awk '/^secret:/ {print $2; exit}')"
      GATEWAY_HOST_DIGEST="$(printf '%s\n' "$out" | tr -d '\r' | awk '/^digest:/ {print $2; exit}')"
      if [ -z "$GATEWAY_HOST_SECRET" ] || [ -z "$GATEWAY_HOST_DIGEST" ]; then
        die "Failed to parse secret/digest from '$PREFIX/bin/om-gateway new-secret'."
      fi
    else
      GATEWAY_HOST_SECRET="$(generate_hex_secret)"
      GATEWAY_HOST_DIGEST="$(sha256_string "$GATEWAY_HOST_SECRET")"
    fi
  fi

  local server_env_existed=0
  if [ -f "$CONFIG_DIR/server.env" ]; then
    server_env_existed=1
  fi

  write_managed_file "$CONFIG_DIR/server.env" 0640 root "$SERVICE_GROUP" "$(render_server_env)" 1

  # When preserving an existing server.env during an upgrade/re-run, still apply
  # explicitly requested opt-in features (--allow-direct-sandbox / --with-gui-bridge)
  # without overwriting the user's custom settings, and warn on other ignored flags.
  if [ "$server_env_existed" -eq 1 ] && [ "$FORCE_CONFIG" -eq 0 ]; then
    if [ "$ALLOW_DIRECT_SANDBOX" -eq 1 ]; then
      local cur_direct cur_bind cur_lan
      cur_direct="$(read_env_var "$CONFIG_DIR/server.env" "OM_ALLOW_DIRECT_SANDBOX")"
      case "$cur_direct" in
        1|true|TRUE|yes|YES) ;;
        *) upsert_env_var "$CONFIG_DIR/server.env" "OM_ALLOW_DIRECT_SANDBOX" "1" ;;
      esac
      cur_bind="$(read_env_var "$CONFIG_DIR/server.env" "OM_BIND")"
      [ -z "$cur_bind" ] && cur_bind="$BIND_ADDR"
      if ! is_loopback_bind "$cur_bind"; then
        cur_lan="$(read_env_var "$CONFIG_DIR/server.env" "OM_ALLOW_DIRECT_SANDBOX_LAN")"
        case "$cur_lan" in
          1|true|TRUE|yes|YES) ;;
          *) upsert_env_var "$CONFIG_DIR/server.env" "OM_ALLOW_DIRECT_SANDBOX_LAN" "1" ;;
        esac
      fi
    fi

    if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
      local cur_gui_url cur_gui_tok
      cur_gui_url="$(read_env_var "$CONFIG_DIR/server.env" "OM_GUI_BRIDGE_URL")"
      cur_gui_tok="$(read_env_var "$CONFIG_DIR/server.env" "OM_GUI_BRIDGE_TOKEN")"
      if [ -z "$cur_gui_url" ]; then
        upsert_env_var "$CONFIG_DIR/server.env" "OM_GUI_BRIDGE_URL" "$(quote_env_value "$(local_connect_url "$GUI_BRIDGE_BIND")")"
      fi
      if [ -z "$cur_gui_tok" ]; then
        upsert_env_var "$CONFIG_DIR/server.env" "OM_GUI_BRIDGE_TOKEN" "$(quote_env_value "$GUI_BRIDGE_SHARED_TOKEN")"
      fi
    fi

    if [ "$BIND_SET" -eq 1 ] || [ "$SPACE_NAME_SET" -eq 1 ] || [ "$OWNER_NAME_SET" -eq 1 ] || \
       [ "$ALLOWED_HOSTS_SET" -eq 1 ] || [ "$CORS_ORIGIN_SET" -eq 1 ] || \
       [ "$STATIC_TOKEN_SET" -eq 1 ] || [ "$NO_WEB_SET" -eq 1 ]; then
      warn "Existing $CONFIG_DIR/server.env was preserved; pass --force-config or edit $CONFIG_DIR/server.env to change bind/host/token settings."
    fi
  fi

  write_managed_file "$UNIT_DIR/$SERVER_UNIT" 0644 root root "$(render_server_unit)" 0

  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    write_managed_file "$CONFIG_DIR/gui-bridge.env" 0640 root "$SERVICE_GROUP" "$(render_gui_bridge_env)" 1
    write_managed_file "$UNIT_DIR/$GUI_BRIDGE_UNIT" 0644 root root "$(render_gui_bridge_unit)" 0
  fi

  if [ "$WITH_GATEWAY" -eq 1 ]; then
    write_managed_file "$CONFIG_DIR/gateway-host.secret" 0640 root "$SERVICE_GROUP" "$GATEWAY_HOST_SECRET" 1
    write_managed_file "$CONFIG_DIR/gateway.env" 0640 root "$SERVICE_GROUP" "$(render_gateway_env)" 1
    write_managed_file "$UNIT_DIR/$GATEWAY_UNIT" 0644 root root "$(render_gateway_unit)" 0
  fi
}

# ---------- Enable, Start & Verify ----------
unit_in_list() {
  local needle="$1"
  shift
  local item
  for item in "$@"; do
    if [ "$item" = "$needle" ]; then
      return 0
    fi
  done
  return 1
}

enable_and_start_services() {
  local skip_server_enable="${1:-0}"
  local units=()
  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    units+=("$GUI_BRIDGE_UNIT")
  fi
  if [ "$WITH_GATEWAY" -eq 1 ]; then
    units+=("$GATEWAY_UNIT")
  fi
  # Re-include any companion service that was running before upgrade
  local prev
  for prev in "${STOPPED_UNITS[@]:-}"; do
    if [ -n "$prev" ] && [ "$prev" != "$SERVER_UNIT" ] && [ -f "$UNIT_DIR/$prev" ]; then
      if ! unit_in_list "$prev" "${units[@]:-}"; then
        units+=("$prev")
      fi
    fi
  done
  if [ "$skip_server_enable" -eq 0 ]; then
    units+=("$SERVER_UNIT")
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] systemctl daemon-reload"
    if [ "$NO_START" -eq 1 ]; then
      info "[dry-run] systemctl enable ${units[*]}"
    else
      info "[dry-run] systemctl enable --now ${units[*]}"
    fi
    return 0
  fi

  if [ ! -d /run/systemd/system ]; then
    warn "systemd is not running as PID 1; skipping systemctl daemon-reload / start."
    return 0
  fi

  if ! is_standard_unit_dir "$UNIT_DIR"; then
    if [ "$NO_START" -eq 1 ]; then
      info "Custom --unit-dir ($UNIT_DIR) is outside standard systemd search paths; skipping 'systemctl enable'."
    else
      warn "Custom --unit-dir ($UNIT_DIR) is outside standard systemd search paths; skipping 'systemctl enable/start'."
      warn "Copy units from $UNIT_DIR to /etc/systemd/system (or re-run with default --unit-dir) to activate them."
    fi
    return 0
  fi

  systemctl daemon-reload
  if [ "$skip_server_enable" -eq 1 ]; then
    # Restart any previously running companion units, but do not enable/start om-server
    # until bubblewrap is installed or --allow-direct-sandbox is opted in.
    local u
    for u in "${units[@]:-}"; do
      [ -n "$u" ] || continue
      systemctl restart "$u"
    done
    return 0
  fi

  if [ "$NO_START" -eq 1 ]; then
    systemctl enable "${units[@]}"
    ok "Enabled systemd units (not started because --no-start was set): ${units[*]}"
    return 0
  fi

  local u
  for u in "${units[@]}"; do
    systemctl enable "$u"
    systemctl restart "$u"
  done

  # Wait for om-server /healthz
  local effective_bind="$BIND_ADDR"
  if [ -r "$CONFIG_DIR/server.env" ]; then
    local cfg_bind
    cfg_bind="$(read_env_var "$CONFIG_DIR/server.env" "OM_BIND")"
    [ -n "$cfg_bind" ] && effective_bind="$cfg_bind"
  fi
  local hc_url
  hc_url="$(health_check_url "$effective_bind")"

  info "Waiting for $SERVER_UNIT to become healthy at $hc_url ..."
  local i healthy=0
  for i in $(seq 1 30); do
    if ! systemctl is-active --quiet "$SERVER_UNIT"; then
      break
    fi
    if command -v curl >/dev/null 2>&1; then
      if probe_healthz "$hc_url" 2; then
        healthy=1
        break
      fi
    elif command -v ss >/dev/null 2>&1; then
      local port
      port="$(extract_bind_port "$effective_bind")"
      if ss -tln 2>/dev/null | grep -qE ":${port}[[:space:]]"; then
        healthy=1
        break
      fi
    else
      sleep 1
      healthy=1
      break
    fi
    sleep 0.5
  done

  if [ "$healthy" -eq 1 ]; then
    ok "$SERVER_UNIT is active and healthy ($hc_url)!"
  else
    err "$SERVER_UNIT failed to become healthy. Recent logs:"
    journalctl -u "$SERVER_UNIT" -n 30 --no-pager >&2 || true
    exit 1
  fi
}

print_summary() {
  local effective_bind="$BIND_ADDR"
  if [ "$DRY_RUN" -eq 0 ] && [ -r "$CONFIG_DIR/server.env" ]; then
    local cfg_bind
    cfg_bind="$(read_env_var "$CONFIG_DIR/server.env" "OM_BIND")"
    [ -n "$cfg_bind" ] && effective_bind="$cfg_bind"
  fi
  printf '\n%s============================================================%s\n' "$C_BOLD" "$C_RESET"
  printf '%sOpenMirasim systemd Installation Complete%s\n' "$C_GREEN$C_BOLD" "$C_RESET"
  printf '%s============================================================%s\n' "$C_BOLD" "$C_RESET"
  printf '  Install prefix : %s\n' "$PREFIX"
  printf '  Config file    : %s/server.env\n' "$CONFIG_DIR"
  printf '  Data directory : %s\n' "$DATA_DIR"
  printf '  Listen address : %s\n' "$effective_bind"

  if is_loopback_bind "$effective_bind"; then
    printf '  Local Web/API  : %s\n' "$(local_connect_url "$effective_bind")"
  else
    local url
    for url in $(list_reachable_urls "$effective_bind"); do
      printf '  LAN Web/API    : %s\n' "$url"
    done
  fi

  if [ "$DRY_RUN" -eq 0 ] && [ -f "$DATA_DIR/bootstrap-owner.token" ]; then
    printf '\n  %sInitial Owner device token:%s\n' "$C_BOLD" "$C_RESET"
    printf '    sudo cat %s/bootstrap-owner.token\n' "$DATA_DIR"
  else
    printf '\n  Initial Owner token file (created on first start, mode 0600):\n'
    printf '    %s/bootstrap-owner.token\n' "$DATA_DIR"
  fi

  if [ "$WITH_GATEWAY" -eq 1 ]; then
    printf '\n  Gateway unit   : %s (%s)\n' "$GATEWAY_UNIT" "$GATEWAY_BIND"
    printf '  Host secret    : %s/gateway-host.secret\n' "$CONFIG_DIR"
  fi
  if [ "$WITH_GUI_BRIDGE" -eq 1 ]; then
    printf '\n  GUI Bridge     : %s (%s)\n' "$GUI_BRIDGE_UNIT" "$GUI_BRIDGE_BIND"
  fi

  local self_cmd="${0##*/}"
  case "$self_cmd" in
    bash|sh|-bash|-sh) self_cmd="bash install-systemd.sh" ;;
  esac

  cat <<EOF

  Useful commands:
    sudo systemctl status openmirasim-server
    sudo journalctl -u openmirasim-server -f
    sudo systemctl restart openmirasim-server
    sudo ${self_cmd} --status
    sudo ${self_cmd} --uninstall
EOF
}

# ---------- Main ----------
validate_inputs

case "$ACTION" in
  status)
    do_status
    exit 0
    ;;
  uninstall)
    do_uninstall
    exit 0
    ;;
  install)
    require_linux_systemd
    require_root
    resolve_source
    resolve_payload_binaries
    ensure_user_and_dirs
    bwrap_ready=1
    if ! check_bwrap_readiness; then
      bwrap_ready=0
    fi
    stage_web_assets
    install_payload
    write_configs_and_units
    skip_server_enable=0
    if [ "$bwrap_ready" -eq 0 ] && [ "$NO_START" -eq 0 ] && [ "$DRY_RUN" -eq 0 ]; then
      warn "Skipping automatic enable/start of $SERVER_UNIT because bubblewrap is not ready."
      warn "Install bubblewrap (then run: sudo systemctl enable --now $SERVER_UNIT), or re-run with --allow-direct-sandbox."
      skip_server_enable=1
    fi
    enable_and_start_services "$skip_server_enable"
    print_summary
    ;;
esac
