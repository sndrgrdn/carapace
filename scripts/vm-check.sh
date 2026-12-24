#!/usr/bin/env bash
# The live checklist in $CARAPACE_VM (default macos-27-dev): installs the app bundle (scripts/vm-install.sh), copies
# scripts/vm/check.py and the helper tools' sources into the guest and runs it there over ssh. Each step prints
# PASS, FAIL, or MANUAL with its evidence; the JSON report and the app's log come back to tmp/vm/reports/.
#
#   scripts/vm-check.sh [steps]           # steps like 1-21 (the default) or 1,3,6-7
#   CARAPACE_VM_RESET=1 scripts/vm-check.sh  # from the clean snapshot (recommended: the checks change the guest)
#   CARAPACE_SKIP_INSTALL=1 scripts/vm-check.sh 10   # against the bundle already installed
#   CARAPACE_PANIC_APP=/Users/admin/Applications/carapace-panic.app scripts/vm-check.sh 9   # a bundle in the guest
set -uo pipefail
# shellcheck source-path=SCRIPTDIR source=vm/lib.sh
source "$(dirname "$0")/vm/lib.sh"

steps="${1:-1-21}"
[[ "$steps" =~ ^[0-9,-]+$ ]] || vm_die "steps are numbers, commas and ranges: $steps"

if [[ "${CARAPACE_VM_RESET:-0}" == 1 ]]; then "$VM_REPO/scripts/vm-reset.sh" || exit 1; fi
if [[ "${CARAPACE_SKIP_INSTALL:-0}" != 1 ]]; then "$VM_REPO/scripts/vm-install.sh" || vm_log "install reported a problem; checking anyway"; fi
IP="$(vm_up)" || exit 1

vm_put "$IP" carapace-vm "$VM_REPO/scripts/vm/check.py"
vm_put "$IP" carapace-vm/tools "$VM_REPO"/scripts/vm/tools/*.swift
panic=()
if [[ -n "${CARAPACE_PANIC_APP:-}" ]]; then panic=(--panic-app "$(printf '%q' "$CARAPACE_PANIC_APP")"); fi
vm_ssh "$IP" "$VM_GUEST_GUARD; python3 -u ~/carapace-vm/check.py --app ~/Applications/Carapace.app --steps $steps --json /tmp/carapace-check.json ${panic[*]}"
status=$?

stamp="$(vm_timestamp)"
vm_run mkdir -p "$VM_STATE/reports"
vm_get "$IP" /tmp/carapace-check.json "$VM_STATE/reports/$VM_NAME-check-$stamp.json" || true
vm_get "$IP" Library/Logs/carapace.log "$VM_STATE/reports/$VM_NAME-check-$stamp.log" || true
vm_log "report: tmp/vm/reports/$VM_NAME-check-$stamp.json (exit $status)"
exit "$status"
