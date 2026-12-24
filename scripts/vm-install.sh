#!/usr/bin/env bash
# Builds the app bundle, copies it into $CARAPACE_VM (default macos-27-dev; booted if stopped), launches it there with
# `open` (as Finder would), waits for `STATUS:READY` in the guest's ~/Library/Logs/carapace.log, and fetches that
# log back to tmp/vm/logs/. The app never runs on this machine.
#
#   scripts/vm-install.sh                      # builds a debug bundle with scripts/bundle.sh --debug
#   CARAPACE_APP=build/Carapace.app scripts/vm-install.sh   # an existing bundle, not rebuilt
#   CARAPACE_BUNDLE_ARGS= scripts/vm-install.sh   # a release (Apple Silicon) bundle
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=vm/lib.sh
source "$(dirname "$0")/vm/lib.sh"

app="${CARAPACE_APP:-}"
if [[ -z "$app" ]]; then
  # Signed ad hoc unless IDENTITY says otherwise: a bundle for the VM needs no keychain identity, and the
  # guest's grants are by bundle id.
  # shellcheck disable=SC2086
  vm_run env IDENTITY="${IDENTITY:--}" "$VM_REPO/scripts/bundle.sh" ${CARAPACE_BUNDLE_ARGS---debug}
  app="$VM_REPO/build/Carapace.app"
fi
vm_dry || [[ -d "$app" ]] || vm_die "no app bundle at $app"

IP="$(vm_up)"
vm_ssh "$IP" "$VM_GUEST_GUARD; pkill -f '[C]arapace.app/Contents/MacOS/'; sleep 1; rm -rf ~/Applications/Carapace.app; mkdir -p ~/Applications ~/Library/Logs; : > ~/Library/Logs/carapace.log"
vm_put_tree "$IP" "$app" Applications
if [[ "$(basename "$app")" != Carapace.app ]]; then
  vm_ssh "$IP" "mv ~/Applications/$(printf '%q' "$(basename "$app")") ~/Applications/Carapace.app"
fi
vm_ssh "$IP" "$VM_GUEST_GUARD; open ~/Applications/Carapace.app; for i in \$(seq 1 30); do grep -q 'STATUS:READY' ~/Library/Logs/carapace.log 2>/dev/null && { echo 'guest: STATUS:READY after '\$i' s'; exit 0; }; sleep 1; done; echo 'guest: no STATUS:READY within 30 s' >&2; exit 1" ||
  status=$?
vm_run mkdir -p "$VM_STATE/logs"
log="$VM_STATE/logs/$VM_NAME-install-$(vm_timestamp).log"
vm_get "$IP" Library/Logs/carapace.log "$log" || true
vm_log "launched Carapace.app in $VM_NAME at $IP; its log: ${log#"$VM_REPO"/}"
exit "${status:-0}"
