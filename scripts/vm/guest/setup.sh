#!/bin/bash
# Prepares a fresh guest for live carapace checks. Runs inside the VM only, sent by scripts/vm-setup.sh over ssh:
#   bash -s -- <expected macOS major> <bundle id>... < setup.sh
# Grants the permissions carapace and the check scripts need, sets the Dock up for
# Spaces work, keeps the guest awake, and builds the helper tools from ~/carapace-vm/tools/*.swift.
set -u
[ "$(sysctl -n kern.hv_vmm_present 2>/dev/null)" = 1 ] || { echo "refusing: not inside a virtual machine" >&2; exit 97; }

major="${1:?expected macOS major version}"
shift
bundle_ids=("$@")
fail=0
say() { echo "guest: $*"; }

version="$(sw_vers -productVersion)"
if [ "${version%%.*}" != "$major" ]; then
  echo "guest runs macOS $version, not $major: use an image of macOS $major (CARAPACE_VM_IMAGE)" >&2
  exit 1
fi
say "macOS $version ($(sw_vers -buildVersion)), $(uname -m)"
for tool in python3 swiftc sqlite3; do
  if ! xcrun --find "$tool" >/dev/null 2>&1 && ! command -v "$tool" >/dev/null 2>&1; then
    echo "guest has no $tool: the image needs the Xcode command line tools (use a base image, not vanilla)" >&2
    exit 1
  fi
done

# sudo without a prompt where the image allows it; else the password on standard input.
sudo_() {
  if sudo -n true 2>/dev/null; then sudo "$@"; else echo "${CARAPACE_VM_PASSWORD:-admin}" | sudo -S "$@"; fi
}

# Permissions: the ssh session's responsible process (sshd-keygen-wrapper) for everything a check posts or reads,
# and each app bundle for Accessibility and input monitoring. The system TCC database; tccd reloads it.
tcc=/Library/Application\ Support/com.apple.TCC/TCC.db
wrapper=/usr/libexec/sshd-keygen-wrapper
rows=""
for service in kTCCServiceAccessibility kTCCServiceScreenCapture kTCCServicePostEvent kTCCServiceListenEvent; do
  rows+="INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, flags, last_modified) VALUES ('$service', '$wrapper', 1, 2, 4, 1, 0, strftime('%s','now'));"
done
# osascript is checked as itself, not as the ssh session (the image already grants it System Events).
for client in "$wrapper" /usr/bin/osascript; do
  for target in com.apple.systemevents com.apple.TextEdit com.apple.finder; do
    rows+="INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, indirect_object_identifier_type, indirect_object_identifier, flags, last_modified) VALUES ('kTCCServiceAppleEvents', '$client', 1, 2, 4, 1, 0, '$target', 0, strftime('%s','now'));"
  done
done
rows+="INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, flags, last_modified) VALUES ('kTCCServiceAccessibility', '/usr/bin/osascript', 1, 2, 4, 1, 0, strftime('%s','now'));"
for id in "${bundle_ids[@]}"; do
  for service in kTCCServiceAccessibility kTCCServiceListenEvent kTCCServicePostEvent; do
    rows+="INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, flags, last_modified) VALUES ('$service', '$id', 0, 2, 4, 1, 0, strftime('%s','now'));"
  done
done
# tccd may hold the database for a moment: wait for its lock, and try a few times.
written=0
for _ in 1 2 3 4 5; do
  if sudo_ sqlite3 "$tcc" ".timeout 10000" "$rows"; then written=1; break; fi
  sleep 2
done
if [ "$written" = 1 ]; then
  granted="$(sudo_ sqlite3 "$tcc" ".timeout 10000" "SELECT count(*) FROM access WHERE client = '$wrapper' AND auth_value = 2;")"
  say "TCC rows for the ssh session: $granted"
  sudo_ killall tccd 2>/dev/null
else
  echo "could not write the TCC database (is System Integrity Protection on in this image?)" >&2
  fail=1
fi

# No first-launch update prompt (Sparkle) over the windows the checks drive.
for id in "${bundle_ids[@]}"; do
  defaults write "$id" SUEnableAutomaticChecks -bool false
  defaults write "$id" SUHasLaunchedBefore -bool true
done

# Spaces in a fixed order, no switch to an app's Space on activation; then restart the Dock.
defaults write com.apple.dock mru-spaces -bool false
defaults write com.apple.dock workspaces-auto-swoosh -bool false
killall Dock 2>/dev/null
sleep 4

# Awake, no screen saver, no restored windows in the apps the checks drive.
sudo_ pmset -a sleep 0 displaysleep 0 disksleep 0 >/dev/null
defaults -currentHost write com.apple.screensaver idleTime -int 0
for app in com.apple.TextEdit com.apple.Safari com.apple.finder; do
  defaults write "$app" NSQuitAlwaysKeepsWindows -bool false
  defaults write "$app" ApplePersistenceIgnoreState -bool true
done
# Nothing reopens at login (a Finder window would take half the screen from the checks' windows).
defaults write com.apple.loginwindow TALLogoutSavesState -bool false
defaults write com.apple.loginwindow LoginwindowLaunchesRelaunchApps -bool false
# TextEdit opens plain text documents, not the open panel.
defaults write com.apple.TextEdit RichText -int 0
defaults write com.apple.TextEdit NSShowAppCentricOpenPanelInsteadOfUntitledFile -bool false

# The helper tools: keys, click, drag.
mkdir -p ~/carapace-vm/bin
for source in ~/carapace-vm/tools/*.swift; do
  [ -e "$source" ] || continue
  name="$(basename "$source" .swift)"
  if swiftc -O "$source" -o ~/carapace-vm/bin/"$name" 2>&1 | grep -i error; then
    fail=1
  else
    say "built $name"
  fi
done

# Logged in to the GUI (the image logs admin in automatically)?
if [ "$(stat -f %Su /dev/console)" != "$(id -un)" ]; then
  echo "no GUI session for $(id -un): turn on automatic login in the image" >&2
  fail=1
fi
say "done"
exit "$fail"
