#!/usr/bin/env bash
# Puts $CARAPACE_VM (default macos-27-dev) back to its clean snapshot ($CARAPACE_VM-clean, made by scripts/vm-setup.sh):
# stops it, deletes it and clones the snapshot again (copy-on-write, a few seconds). Leaves it stopped; the
# other vm-* scripts boot it when they need it.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=vm/lib.sh
source "$(dirname "$0")/vm/lib.sh"

vm_require_owned "$VM_CLEAN"
if ! vm_dry && ! { vm_exists "$VM_CLEAN" && vm_owned "$VM_CLEAN"; }; then
  vm_die "no clean snapshot $VM_CLEAN: run scripts/vm-setup.sh first"
fi
vm_delete "$VM_NAME"
vm_tart clone "$VM_CLEAN" "$VM_NAME"
vm_claim "$VM_NAME"
vm_log "$VM_NAME is a fresh clone of $VM_CLEAN"
