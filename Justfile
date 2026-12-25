lock:
    blood pkg lock

load:
    blood load .

check:
    blood check

test *args:
    blood test {{args}}

lint *args='pkg/carapace apps/':
    blood lint {{args}}

build:
    mkdir -p build
    BLOOD_CPU="${BLOOD_CPU:-apple-m1}" blood build carapace_cli.main --release --lto=full --opt=s -o build/carapace
    BLOOD_CPU="${BLOOD_CPU:-apple-m1}" blood build carapace_daemon.main --release --lto=full --opt=s -o build/carapace-daemon

build-dev:
    mkdir -p build
    blood build carapace_cli.main --dev -o build/carapace
    blood build carapace_daemon.main --dev -o build/carapace-daemon

otool-check: build
    @for bin in build/carapace build/carapace-daemon; do \
        bad=$(otool -L "$bin" | tail -n +2 | awk '{ print $1 }' | grep -Ev '^(/System/Library/|/usr/lib/)' || true); \
        if [ -n "$bad" ]; then echo "disallowed dylib in $bin: $bad"; exit 1; fi; \
    done
    @echo "ok: otool-check (system libraries only)"

verify: check test lint

asan-macos:
    blood test --asan pkg/carapace/macos

ubsan-macos:
    blood test --ubsan pkg/carapace/macos

scrub-test:
    BLOOD_RT_SCRUB=1 BLOOD_RT_NOCACHE=1 blood test

# Build and sign build/Carapace.app: release with thin LTO, or `just bundle --debug` for a dev bundle.
bundle *flags:
    scripts/bundle.sh {{flags}}

# Install build/Carapace.app into ~/Applications and symlink the CLI into ~/.local/bin.
install: bundle
    #!/usr/bin/env bash
    set -euo pipefail
    running=false
    if pkill -f "$HOME/Applications/Carapace.app/Contents/MacOS/carapace-daemon"; then
        running=true
        for _ in $(seq 1 50); do
            pgrep -f "$HOME/Applications/Carapace.app/Contents/MacOS/carapace-daemon" >/dev/null || break
            sleep 0.1
        done
    fi
    rm -rf ~/Applications/Carapace.app
    mkdir -p ~/Applications ~/.local/bin
    cp -R build/Carapace.app ~/Applications/Carapace.app
    ln -sf ~/Applications/Carapace.app/Contents/MacOS/carapace ~/.local/bin/carapace
    ls -l ~/.local/bin/carapace
    if $running; then open -g ~/Applications/Carapace.app && echo "restarted Carapace"; fi
