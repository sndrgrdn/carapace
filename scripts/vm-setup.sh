#!/usr/bin/env bash
# Builds the live-test VM from scratch: clones the macOS 27 image into $CARAPACE_VM (default macos-27-dev), boots it
# headless, installs the project's own SSH key (tmp/vm/id_ed25519), grants the permissions carapace needs, sets
# up the Dock and the helper tools, then shuts it down and keeps a clean snapshot ($CARAPACE_VM-clean) that
# scripts/vm-reset.sh restores. Replaces both VMs if these scripts made them; refuses any other VM.
#
#   scripts/vm-setup.sh            # or: just vm-setup
#   CARAPACE_VM_DRY_RUN=1 scripts/vm-setup.sh   # print the commands only
#
# Needs: tart, about 60 GB free for the image and the two clones (clones share blocks on APFS), network
# for the first image pull. See docs/development.md.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=vm/lib.sh
source "$(dirname "$0")/vm/lib.sh"

vm_log "VM $VM_NAME, clean snapshot $VM_CLEAN, image $VM_IMAGE, tart $VM_TART"
vm_require_owned "$VM_NAME"
vm_require_owned "$VM_CLEAN"
vm_key

vm_delete "$VM_CLEAN"
vm_delete "$VM_NAME"

vm_log "cloning $VM_IMAGE (the first pull downloads the image)"
vm_tart clone "$VM_IMAGE" "$VM_NAME"
vm_claim "$VM_NAME"
vm_tart set "$VM_NAME" --cpu "$VM_CPU" --memory "$VM_MEMORY"
# A new VM has new host keys: forget the old ones.
vm_run rm -f "$VM_KNOWN"

# Boot and install the key: through tart's guest agent when the image has it, else once by password.
if vm_dry; then
  vm_show nohup "$VM_TART" run --no-graphics --no-clipboard "$VM_NAME" ">" "$VM_STATE/$VM_NAME.run.log" "2>&1" "&"
else
  mkdir -p "$VM_STATE"
  nohup "$VM_TART" run --no-graphics --no-clipboard "$VM_NAME" >"$VM_STATE/$VM_NAME.run.log" 2>&1 &
  disown
fi
IP="$(vm_ip 300)" || vm_die "$VM_NAME has no address after 5 minutes"
vm_log "address $IP"

pub="$(cat "$VM_KEY.pub" 2>/dev/null || echo 'ssh-ed25519 DRYRUN carapace-vm')"
install_key="mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && (grep -qxF '$pub' ~/.ssh/authorized_keys || echo '$pub' >> ~/.ssh/authorized_keys) && chmod 600 ~/.ssh/authorized_keys"
agent=0
if vm_dry; then
  vm_tart exec "$VM_NAME" /bin/zsh -lc "$install_key"
  agent=1
else
  for i in $(seq 1 24); do
    if "$VM_TART" exec "$VM_NAME" /usr/bin/true >/dev/null 2>&1; then
      vm_log "guest agent up after $i tries"
      "$VM_TART" exec "$VM_NAME" /bin/zsh -lc "$install_key"
      agent=1
      break
    fi
    sleep 5
  done
fi
if [[ "$agent" == 0 ]]; then
  vm_log "no guest agent: installing the key over ssh with the image's password"
  askpass="$VM_STATE/askpass.sh"
  # shellcheck disable=SC2016  # expanded when ssh runs the helper
  printf '#!/bin/sh\nprintf "%%s\\n" "${CARAPACE_VM_PASSWORD:-admin}"\n' >"$askpass"
  chmod 700 "$askpass"
  for i in $(seq 1 60); do
    if SSH_ASKPASS="$askpass" SSH_ASKPASS_REQUIRE=force DISPLAY=none \
      ssh -F /dev/null -o UserKnownHostsFile="$VM_KNOWN" -o GlobalKnownHostsFile=/dev/null \
      -o StrictHostKeyChecking=accept-new -o PreferredAuthentications=password,keyboard-interactive \
      -o ConnectTimeout=5 -o LogLevel=ERROR "$VM_USER@$IP" "$install_key" </dev/null; then
      break
    fi
    [[ "$i" == 60 ]] && vm_die "could not install the key by password"
    sleep 5
  done
fi
vm_wait_ssh "$IP"

# The guest's own preparation.
vm_put "$IP" carapace-vm/tools "$VM_REPO"/scripts/vm/tools/*.swift
bundle_id="$(plutil -extract CFBundleIdentifier raw -o - "$VM_REPO/Resources/Info.plist")"
VM_REMOTE_ENV="CARAPACE_VM_PASSWORD=$(printf '%q' "${CARAPACE_VM_PASSWORD:-admin}")" \
  vm_ssh_script "$IP" "$VM_REPO/scripts/vm/guest/setup.sh" "$VM_MACOS_MAJOR" "$bundle_id" ||
  vm_die "the guest setup failed (see above); $VM_NAME is left running for a look"

# Record what the image was, for the report.
if ! vm_dry; then
  {
    echo "image: $VM_IMAGE"
    "$VM_TART" list --source oci --format json 2>/dev/null | python3 -c '
import json, sys
for v in json.load(sys.stdin):
    if "golden-gate" in v.get("Name", "") or "@sha256" in v.get("Name", ""): print("cached:", v["Name"])
' || true
    ssh "${VM_SSH_OPTS[@]}" "$VM_USER@$IP" 'sw_vers; xcrun swiftc --version 2>&1 | head -1'
  } >"$VM_STATE/$VM_NAME.image.txt"
  vm_log "image details: tmp/vm/$VM_NAME.image.txt"
fi

# Shut down cleanly, then keep the prepared VM as the clean snapshot.
vm_ssh "$IP" 'sudo -n shutdown -h now >/dev/null 2>&1 || true' || true
if ! vm_dry; then
  for _ in $(seq 1 24); do vm_running "$VM_NAME" || break; sleep 5; done
fi
vm_stop "$VM_NAME"
vm_tart clone "$VM_NAME" "$VM_CLEAN"
vm_claim "$VM_CLEAN"
vm_log "done: $VM_NAME is prepared and stopped; $VM_CLEAN is its clean snapshot"
