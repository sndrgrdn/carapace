#!/usr/bin/env bash
# Stops $CARAPACE_VM (default macos-27-dev) if it runs. Only a VM these scripts made.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=vm/lib.sh
source "$(dirname "$0")/vm/lib.sh"

vm_stop "$VM_NAME"
vm_log "$VM_NAME stopped"
