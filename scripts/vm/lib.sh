# shellcheck shell=bash disable=SC2034
# (SC2034: the variables here are used by the scripts that source this file.)
# Shared by scripts/vm-*.sh: which VM, which tart, the project's own SSH key, and the ssh, scp and tart
# wrappers that honour CARAPACE_VM_DRY_RUN. Source it; do not run it.
#
# Environment:
#   CARAPACE_VM           the working VM (default macos-27-dev)
#   CARAPACE_VM_CLEAN     its clean snapshot, a tart clone (default <CARAPACE_VM>-clean)
#   CARAPACE_VM_IMAGE     the image vm-setup clones (default local macos-27.3-ci if present, else Cirrus macOS 27)
#   CARAPACE_VM_USER      the guest's user (default admin, as in the Cirrus Labs images)
#   CARAPACE_VM_PASSWORD  its password, used once to install the key when tart's guest agent is missing
#   CARAPACE_VM_CPU, CARAPACE_VM_MEMORY  set by vm-setup (default 4 cores, 8192 MB)
#   TART                 the tart binary; else `tart` on PATH; else a tart.app in the usual places
#   CARAPACE_VM_DRY_RUN=1 print the tart, ssh and scp commands instead of running them
#
# Safety: every command that changes a VM (run, stop, delete, set) checks that the VM was made by these
# scripts (a marker in tmp/vm/owned/), so other VMs on the machine are never touched, whatever their name.
# Nothing here reads ~/.ssh: the key pair and known_hosts live in tmp/vm/, which git ignores, and ssh runs
# with -F /dev/null so no user ssh config applies.

VM_REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VM_NAME="${CARAPACE_VM:-macos-27-dev}"
VM_CLEAN="${CARAPACE_VM_CLEAN:-$VM_NAME-clean}"
# Prefer the shared local macos-27.3-ci base VM when present; else pull Cirrus Labs' macOS 27 base image.
VM_IMAGE="${CARAPACE_VM_IMAGE:-}"
VM_MACOS_MAJOR=27
VM_USER="${CARAPACE_VM_USER:-admin}"
VM_CPU="${CARAPACE_VM_CPU:-4}"
VM_MEMORY="${CARAPACE_VM_MEMORY:-8192}"
VM_STATE="$VM_REPO/tmp/vm"
VM_KEY="$VM_STATE/id_ed25519"
VM_KNOWN="$VM_STATE/known_hosts-$VM_NAME"
VM_DRY="${CARAPACE_VM_DRY_RUN:-0}"
# The address dry runs pretend the VM has (TEST-NET-1, never routed).
VM_DRY_IP=192.0.2.10

vm_log() { echo "[$(date +%H:%M:%S)] $*" >&2; }
vm_die() { vm_log "error: $*"; exit 1; }
vm_dry() { [[ "$VM_DRY" == 1 ]]; }

# Prints a command as it would be typed.
vm_show() {
  local out="+" arg
  for arg in "$@"; do out+=" $(printf '%q' "$arg")"; done
  echo "$out" >&2
}

# Runs a command, or prints it in a dry run.
vm_run() {
  if vm_dry; then vm_show "$@"; return 0; fi
  "$@"
}

vm_tart_bin() {
  if [[ -n "${TART:-}" ]]; then echo "$TART"; return; fi
  if command -v tart >/dev/null 2>&1; then command -v tart; return; fi
  local candidate
  for candidate in \
    "/Applications/tart.app/Contents/MacOS/tart" \
    "$HOME/Applications/tart.app/Contents/MacOS/tart" \
    "$VM_REPO/tmp/vm/tart.app/Contents/MacOS/tart"; do
    if [[ -x "$candidate" ]]; then echo "$candidate"; return; fi
  done
  if vm_dry; then echo tart; return; fi
  vm_die "no tart: set TART, put tart on PATH, or install tart.app"
}
VM_TART="$(vm_tart_bin)"
if [[ -z "$VM_IMAGE" ]]; then
  if [[ -x "$VM_TART" ]] && "$VM_TART" list --quiet 2>/dev/null | grep -qxF -- "macos-27.3-ci"; then
    VM_IMAGE="macos-27.3-ci"
  else
    VM_IMAGE="ghcr.io/cirruslabs/macos-golden-gate-base:latest"
  fi
fi

vm_tart() { vm_run "$VM_TART" "$@"; }

# Read-only tart queries run even in a dry run when tart exists (they change nothing); else they answer
# nothing.
vm_tart_query() {
  if vm_dry && ! [[ -x "$VM_TART" ]]; then return 0; fi
  "$VM_TART" "$@"
}

vm_owned() { [[ -f "$VM_STATE/owned/$1" ]]; }
vm_claim() {
  if vm_dry; then vm_show touch "$VM_STATE/owned/$1"; return; fi
  mkdir -p "$VM_STATE/owned" && touch "$VM_STATE/owned/$1"
}
vm_unclaim() {
  if vm_dry; then vm_show rm -f "$VM_STATE/owned/$1"; return; fi
  rm -f "$VM_STATE/owned/$1"
}

# Whether a VM of this name exists. The list is read whole before it is searched (no pipe that could end
# early), and a tart that cannot list is an error, never "no such VM": the ownership check below rests on it.
vm_exists() {
  local names
  names="$(vm_tart_query list --quiet 2>/dev/null)" || vm_die "tart could not list the VMs"
  grep -qxF -- "$1" <<<"$names"
}

vm_running() {
  vm_tart_query list --format json 2>/dev/null | python3 -c '
import json, sys
try:
    vms = json.load(sys.stdin)
except ValueError:
    sys.exit(1)
up = lambda v: v.get("State") == "running" or v.get("Running") is True
sys.exit(0 if any(v.get("Name") == sys.argv[1] and up(v) for v in vms) else 1)
' "$1" 2>/dev/null
}

# Refuses a VM these scripts did not make.
vm_require_owned() {
  if vm_exists "$1" && ! vm_owned "$1"; then
    vm_die "a VM named $1 exists but was not made by these scripts; it is left alone. Set CARAPACE_VM to another name."
  fi
}

vm_stop() {
  local name="$1"
  vm_require_owned "$name"
  if vm_dry || vm_running "$name"; then
    vm_log "stopping $name"
    vm_tart stop "$name" --timeout 60 || true
  fi
}

vm_delete() {
  local name="$1"
  vm_require_owned "$name"
  if vm_dry || vm_exists "$name"; then
    vm_stop "$name"
    vm_log "deleting $name"
    vm_tart delete "$name"
  fi
  vm_unclaim "$name"
}

vm_key() {
  if [[ -f "$VM_KEY" ]]; then return; fi
  if vm_dry; then vm_show ssh-keygen -q -t ed25519 -N '' -C carapace-vm -f "$VM_KEY"; return; fi
  mkdir -p "$VM_STATE"
  ssh-keygen -q -t ed25519 -N '' -C carapace-vm -f "$VM_KEY"
  vm_log "made the project's VM key $VM_KEY"
}

VM_SSH_OPTS=(-F /dev/null -i "$VM_KEY" -o IdentitiesOnly=yes -o BatchMode=yes
  -o UserKnownHostsFile="$VM_KNOWN" -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=accept-new
  -o ConnectTimeout=10 -o ServerAliveInterval=15 -o LogLevel=ERROR)

vm_ip() {
  if vm_dry; then echo "$VM_DRY_IP"; return; fi
  "$VM_TART" ip "$VM_NAME" --wait "${1:-5}"
}

# Runs a command in the guest: vm_ssh <ip> <command...>. Standard input is passed on.
vm_ssh() {
  local ip="$1"; shift
  vm_run ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" "$@"
}

# Runs a local script file in the guest under bash: vm_ssh_script <ip> <file> [args...]. VM_REMOTE_ENV, when
# set, is prefixed to the remote command (NAME=value words, already quoted).
vm_ssh_script() {
  local ip="$1" file="$2"; shift 2
  local remote="${VM_REMOTE_ENV:-} bash -s --" arg
  for arg in "$@"; do remote+=" $(printf '%q' "$arg")"; done
  if vm_dry; then vm_show ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" "$remote" "<" "$file"; return 0; fi
  # shellcheck disable=SC2029  # the remote command is built here on purpose
  ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" "$remote" <"$file"
}

# Copies local files into the guest: vm_put <ip> <guest dir> <files...>.
vm_put() {
  local ip="$1" dir="$2"; shift 2
  vm_ssh "$ip" "mkdir -p $dir"
  vm_run scp -q "${VM_SSH_OPTS[@]}" "$@" "$VM_USER@$ip:$dir/"
}

# Copies a guest file back: vm_get <ip> <guest path> <local path>.
vm_get() {
  vm_run scp -q "${VM_SSH_OPTS[@]}" "$VM_USER@$1:$2" "$3"
}

# Copies a directory (an app bundle) into the guest, keeping symlinks and signatures: vm_put_tree <ip> <local
# dir> <guest parent dir>.
vm_put_tree() {
  local ip="$1" src="$2" dest="$3"
  if vm_dry; then
    vm_show tar -C "$(dirname "$src")" -cf - "$(basename "$src")" "|" ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" \
      "mkdir -p $dest && tar -C $dest -xf -"
    return
  fi
  # shellcheck disable=SC2029  # the guest directory is expanded here on purpose
  tar -C "$(dirname "$src")" -cf - "$(basename "$src")" |
    ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" "mkdir -p $dest && tar -C $dest -xf -"
}

# Waits until SSH with the project's key answers; prints nothing.
vm_wait_ssh() {
  local ip="$1" i
  if vm_dry; then vm_show ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$ip" true; return; fi
  for i in $(seq 1 60); do
    if ssh "${VM_SSH_OPTS[@]}" -o ConnectTimeout=5 "$VM_USER@$ip" true 2>/dev/null; then
      vm_log "ssh up after ${i} tries"
      return
    fi
    sleep 5
  done
  vm_die "no ssh to $ip after 5 minutes"
}

# Boots the VM headless unless it runs; prints its address once SSH answers.
vm_up() {
  vm_require_owned "$VM_NAME"
  if ! vm_dry && ! vm_exists "$VM_NAME"; then
    vm_die "no VM $VM_NAME: run scripts/vm-setup.sh (or scripts/vm-reset.sh when $VM_CLEAN exists)"
  fi
  if vm_dry || ! vm_running "$VM_NAME"; then
    vm_log "booting $VM_NAME headless (console log: tmp/vm/$VM_NAME.run.log)"
    if vm_dry; then
      vm_show nohup "$VM_TART" run --no-graphics --no-audio --no-clipboard "$VM_NAME" ">" "$VM_STATE/$VM_NAME.run.log" "2>&1" "&"
    else
      mkdir -p "$VM_STATE"
      nohup "$VM_TART" run --no-graphics --no-audio --no-clipboard "$VM_NAME" >"$VM_STATE/$VM_NAME.run.log" 2>&1 &
      disown
    fi
  fi
  local ip
  ip="$(vm_ip 300)" || vm_die "$VM_NAME has no address after 5 minutes"
  vm_wait_ssh "$ip"
  echo "$ip"
}

# The guest-side guard every guest script runs first: refuse to run anywhere but in a VM. Expanded in the guest.
# shellcheck disable=SC2016
VM_GUEST_GUARD='[ "$(sysctl -n kern.hv_vmm_present 2>/dev/null)" = 1 ] || { echo "refusing: not inside a virtual machine" >&2; exit 97; }'

vm_timestamp() { date +%Y%m%d-%H%M%S; }
