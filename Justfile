build:
    cargo build --workspace

# Formatting, code shape, clippy and every test.
check *args:
    scripts/check {{args}}

# Every test, then the isolated bundling regressions (mocked builds and signing, nothing launched).
test *args:
    #!/usr/bin/env bash
    set -euo pipefail
    if cargo nextest --version >/dev/null 2>&1; then
        cargo nextest run --workspace --all-features --no-tests=pass {{args}}
        cargo test --workspace --doc --all-features
    else
        cargo test --workspace --all-features {{args}}
    fi
    python3 -m unittest discover -s scripts/tests -v

# Run the Tear property and state-machine suite in tools/tear-models/.
tear *args:
    scripts/tear.sh {{args}}

# Build and sign build/GaryWM.app: an Apple Silicon release build, or `just bundle --debug` for a debug bundle.
bundle *flags:
    scripts/bundle.sh {{flags}}

# Build, Developer-ID sign, notarize, staple, and verify dist/GaryWM-<version>.zip and dist/gary-wm.rb.
package-release version:
    scripts/package-release.sh {{quote(version)}}

# Cut a notarized GitHub release and update the Homebrew tap cask.
release version:
    scripts/release.sh {{quote(version)}}

# Debug bundle, replace any running Gary WM, and run attached so logs stream here.
# Disposable machine or VM only: it kills and replaces Gary WM on this Mac. Never on a desk Mac.
run: kill
    scripts/bundle.sh --debug
    ./build/GaryWM.app/Contents/MacOS/gary-wm

# Quit every bundled Gary WM on this machine. Disposable machine or VM only, never a desk Mac.
kill:
    pkill -f "GaryWM.app/Contents/MacOS/gary-wm" || true

# Build the macOS 27 Tart VM (GARY_WM_VM) and its clean snapshot. See docs/development.md.
vm-setup:
    scripts/vm-setup.sh

# Put the VM back to its clean snapshot.
vm-reset:
    scripts/vm-reset.sh

# Stop the VM.
vm-stop:
    scripts/vm-stop.sh

# Bundle the app, copy it into the VM and launch it there; the log comes back to tmp/vm/logs/.
vm-install:
    scripts/vm-install.sh

# The live checklist in the VM: PASS, FAIL, or MANUAL per step, with evidence. steps: like 1-20 or 1,3,6-7.
vm-check steps="1-21":
    scripts/vm-check.sh {{quote(steps)}}

# Install build/GaryWM.app into ~/Applications and symlink the CLI into ~/.local/bin (matches Gary's install).
install: bundle
    #!/usr/bin/env bash
    set -euo pipefail
    running=false
    if pkill -f "$HOME/Applications/GaryWM.app/Contents/MacOS/gary-wm-daemon"; then
        running=true
        for _ in $(seq 1 50); do
            pgrep -f "$HOME/Applications/GaryWM.app/Contents/MacOS/gary-wm-daemon" >/dev/null || break
            sleep 0.1
        done
    fi
    rm -rf ~/Applications/GaryWM.app
    mkdir -p ~/Applications ~/.local/bin
    cp -R build/GaryWM.app ~/Applications/GaryWM.app
    ln -sf ~/Applications/GaryWM.app/Contents/MacOS/gary-wm ~/.local/bin/gary-wm
    ls -l ~/.local/bin/gary-wm
    if $running; then open -g ~/Applications/GaryWM.app && echo "restarted Gary WM"; fi
