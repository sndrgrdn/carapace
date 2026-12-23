# Gary WM (Blood)

Blood-native macOS tiling window manager port of `/Users/sander/Developer/gary-wm`, built on Blood `0.0.19`, `pkg/verify`, `pkg/toml`, `pkg/regex`, and `pkg/gary_wm/macos` (`native/*.m` ARC C23). Leaves System Integrity Protection (SIP) enabled.

## Read the domain first

- Read [`docs/architecture/blood-architecture.md`](docs/architecture/blood-architecture.md) for the workspace layout, package DAG, capability boundaries, state machines, `pkg/verify` plan, and `@budget` targets.
- Read [`docs/parity-matrix.md`](docs/parity-matrix.md) for 1-to-1 feature parity requirements against `/Users/sander/Developer/gary-wm`.
- Use canonical vocabulary from [`GLOSSARY.md`](GLOSSARY.md). Avoid every `_Avoid_` term.
- Run `blood guide` for syntax/laws, `blood guide std` for typed stdlib signatures, and `blood guide list` for all topics.

## Reference sources (read-only)

- **Rust Gary WM oracle:** `/Users/sander/Developer/gary-wm` (behavior, edge cases, config schema, macOS quirks, regression tests). Do NOT modify `/Users/sander/Developer/gary-wm`.
- **Blood reference repo:** `/Users/sander/Developer/gary-blood` (Blood `0.0.19` workspace, ARC C23 `native/*.m`, `pkg/verify`, `@budget`, `justfile` conventions). Do NOT modify `/Users/sander/Developer/gary-blood`.
- **Anomaly Blood checkouts:** `/Users/sander/.cache/checkouts/github.com/anomalyco/{blood,crypt,casket,thorn,bpack}`. Verify stdlib and builtin package APIs live with `blood map --sig`, `blood show --docs`, or `blood guide <topic>` rather than guessing from memory.

## Enforce rules at the highest layer

1. **Types, effects, and manifests:** Pure packages (`gary_wm.{types,layout,frames,config,commands,core}`) declare `caps: []` with no `ffi`. Omit `caps:` on root executable packages (`apps/gary_wm_daemon`, `apps/gary_wm_cli`) when providing local FFI services via `allow_ffi: true` deps (declare `ffi: Ffi { symbols: [] }` when calling `provide { std.os.Libc }`). Do not depend on external `pkg/objc` or `pkg/ui/inbox/darwin` (Blood `0.0.19` blocks external deps requiring `std.Unsafe`). Keep all Objective-C in `pkg/gary_wm/macos/native/*.m`. Zero `unsafe` in `.blood`.
2. **Explicit state machines:** Model every phased machine (`M0`–`M35` and `Connection`) as an `enum` (or struct of `enum`s) carrying only the data valid in that state, with a total exhaustive `step` (no `_` wildcard over internal enums), effects returned as data, and `check_invariants(self) -> Result<(), InvariantViolation>`.
3. **Determinism:** No wall clock, monotonic clock, environment, randomness, threads, or sleep in pure packages (`caps: []`). Use `std.OrderedMap` or sorted `Vec` wherever iteration order is observable. Use `std.SecureMap` (`with_key(SipKey)` in pure code) for untrusted external keys.
4. **Static checks:** Keep `blood-lint.json` at `{"lexicon": true}`. Compile Objective-C `.m` files with `-std=c23 -Wall -Wextra -Wshadow -fobjc-arc -Werror`. Resolve SkyLight SPI dynamically via `dlopen(RTLD_NOLOAD)` + `dlsym` so `otool -L` lists only `/System/Library/Frameworks/*` and `/usr/lib/*`.
5. **Executable judges:** Prove state machines and invariants with `pkg/verify` (`Spec.explore`, `Spec.refine_out`, `Spec.liveness_of`, `verify.explore_dpor`, `ReachTracker`, and mandatory fail-first `verify.breaks` mutation gates). Gate hot paths with `@budget(max_heap_allocs: 0)` private test wrappers. Test `pkg/gary_wm/macos` with `--asan` and `--ubsan`.
6. **Live-system safety:** A real window manager (`GaryWM.app`) may be running on this machine. Never launch `gary-wm-daemon`, move/resize/focus/minimize/close windows, post input events, switch Spaces, or touch `$TMPDIR/gary-wm.sock`, `~/.config/gary/wm.toml`, `~/Library/Logs/gary-wm.log`, or the live recovery journal unless explicitly asked by the user. All default tests are hermetic and use temporary directories.

## Blood workflow and conventions

- Inner loop: `blood test path/to/file_tests.blood` (or `blood test -k 'name'`).
- Finish gate: `blood check && blood test && blood lint pkg/gary_wm apps/` (plus `just build` and `just otool-check` when binaries change).
- Mark exports and exported fields `pub`, hidden items and fields `priv`. Mark binary-package test helpers `priv fn` to avoid `unwired_export`.
- Write `//` and `///` comments only (`/* */` is refused). Omit trailing `;`.
- Prefer borrowing/moving APIs over silent clones (`get_view`, `keys_view`, `values_view`, `: view str`, `std.mem.take`/`replace`).
- Mark tiny cross-unit geometry/math leaves `@inline(always)`. Never put `@budget` on exported cross-unit leaves (private/test wrappers only).
- Guard `is_nan()` before `.to_i32()` and `.to_u32()` (Blood saturating float casts map `NaN` to `0`).
- Never pass a Blood `mut` local's address to retained or async C/ObjC callbacks; allocate callback contexts in C/ObjC. Declare C slice parameters as `(const T* ptr, uint64_t len)`.
- Never `fork()` without `exec()` on macOS; use `posix_spawn` with `CLOEXEC_DEFAULT` (`16394i16`).
- Call `std.sys.Process.ignore_sigpipe()` at daemon startup. Retry `EINVAL` on Darwin `std.os.unix_accept`.
- Never call `str.clear()` in pure tests (demotes `Pure` tests to `HostEffectful`); assign `""` or reuse `std.bytes.Bytes.clear()`.
