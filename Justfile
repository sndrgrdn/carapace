lock:
    blood pkg lock

load:
    blood load .

check:
    blood check

test *args:
    blood test {{args}}

lint *args='pkg/gary_wm apps/':
    blood lint {{args}}

build:
    mkdir -p build
    blood build gary_wm_cli.main --release --lto=thin --opt=s -o build/gary-wm
    blood build gary_wm_daemon.main --release --lto=thin --opt=s -o build/gary-wm-daemon

build-dev:
    mkdir -p build
    blood build gary_wm_cli.main --dev -o build/gary-wm
    blood build gary_wm_daemon.main --dev -o build/gary-wm-daemon

otool-check: build
    @for bin in build/gary-wm build/gary-wm-daemon; do \
        bad=$(otool -L "$bin" | tail -n +2 | awk '{ print $1 }' | grep -Ev '^(/System/Library/|/usr/lib/)' || true); \
        if [ -n "$bad" ]; then echo "disallowed dylib in $bin: $bad"; exit 1; fi; \
    done
    @echo "ok: otool-check (system libraries only)"

verify: check test lint

asan-macos:
    blood test --asan pkg/gary_wm/macos

ubsan-macos:
    blood test --ubsan pkg/gary_wm/macos

scrub-test:
    BLOOD_RT_SCRUB=1 BLOOD_RT_NOCACHE=1 blood test

# Build and sign build/GaryWM.app: release with thin LTO, or `just bundle --debug` for a dev bundle.
bundle *flags:
    scripts/bundle.sh {{flags}}

# Install build/GaryWM.app into ~/Applications and symlink the CLI into ~/.local/bin (matches Rust Gary WM).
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
