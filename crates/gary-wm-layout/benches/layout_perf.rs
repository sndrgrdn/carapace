#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::hint::black_box;

use gary_wm_layout::{Gaps, LayoutMode, Workspace, WorkspaceSpec, fit};
use gary_wm_types::{Direction, Rect, Size, WindowId};

#[expect(clippy::disallowed_methods, reason = "benchmark harness timing")]
fn now() -> std::time::Instant {
    std::time::Instant::now()
}

struct Stats {
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    samples: usize,
    iters_per_sample: u64,
}

fn measure(samples: usize, iters_per_sample: u64, mut f: impl FnMut()) -> Stats {
    for _ in 0..3 {
        for _ in 0..iters_per_sample.min(64) {
            f();
        }
    }
    let mut per_op = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = now();
        for _ in 0..iters_per_sample {
            f();
        }
        let elapsed_ns = start.elapsed().as_nanos();
        let ns_per_op =
            u64::try_from(elapsed_ns / u128::from(iters_per_sample)).unwrap_or(u64::MAX);
        per_op.push(ns_per_op);
    }
    per_op.sort_unstable();
    let at = |pct: usize| -> u64 {
        let idx = ((samples.saturating_mul(pct)) / 100).min(samples.saturating_sub(1));
        per_op.get(idx).copied().unwrap_or(0)
    };
    Stats {
        p50_ns: at(50),
        p95_ns: at(95),
        p99_ns: at(99),
        samples,
        iters_per_sample,
    }
}

fn wid(raw: u32) -> WindowId {
    WindowId::new(raw).unwrap_or(WindowId::MAX)
}

fn build_nested_12() -> Option<(Workspace, BTreeMap<WindowId, Size>)> {
    let spec = WorkspaceSpec::new(Rect::new(0.0, 33.0, 2560.0, 1407.0))
        .gaps(Gaps::all(8.0))
        .accordion_padding(24.0)
        .auto_orient_accordions(true)
        .default_layout(LayoutMode::Tiles);
    let mut ws = Workspace::new(spec).ok()?;
    for i in 1..=12 {
        ws.insert(wid(i));
    }
    let _ = ws.split(wid(2), wid(11), Direction::Down);
    let _ = ws.split(wid(5), wid(12), Direction::Right);
    ws.focus(wid(8));
    ws.set_mode(LayoutMode::Accordion);
    ws.focus(wid(1));
    let mut mins = BTreeMap::new();
    for i in [1u32, 3, 6, 9, 11] {
        mins.insert(
            wid(i),
            Size::new(320.0 + f64::from(i) * 15.0, 240.0 + f64::from(i) * 10.0),
        );
    }
    ws.set_minimum_sizes(mins.clone()).ok()?;
    Some((ws, mins))
}

fn print_row(name: &str, s: &Stats) {
    println!(
        "{name:<40} p50={:>8} ns/op  p95={:>8} ns/op  p99={:>8} ns/op  (samples={}, iters={})",
        s.p50_ns, s.p95_ns, s.p99_ns, s.samples, s.iters_per_sample
    );
}

fn main() {
    let Some((ws, mins)) = build_nested_12() else {
        eprintln!("failed to construct benchmark workspace");
        return;
    };
    let mut ws_mut = ws.clone();

    let s_layout_hit = measure(40, 200, || {
        black_box(ws.layout());
    });

    let bounds_a = Rect::new(0.0, 33.0, 2560.0, 1407.0);
    let bounds_b = Rect::new(0.0, 33.0, 2559.0, 1407.0);
    let mut toggle = false;
    let s_layout_cold = measure(40, 100, || {
        toggle = !toggle;
        let _ok = ws_mut
            .set_bounds(if toggle { bounds_b } else { bounds_a })
            .is_ok();
        black_box(ws_mut.layout());
    });

    let mut ws_min_same = ws.clone();
    let s_min_same = measure(40, 200, || {
        black_box(ws_min_same.set_minimum_sizes(mins.clone()).is_ok());
    });

    let mut mins_alt = mins.clone();
    mins_alt.insert(wid(1), Size::new(340.0, 255.0));
    let mut ws_min_chg = ws.clone();
    let mut flip = false;
    let s_min_chg = measure(40, 200, || {
        flip = !flip;
        let next = if flip { mins_alt.clone() } else { mins.clone() };
        black_box(ws_min_chg.set_minimum_sizes(next).is_ok());
    });

    let sizes_12 = [
        120.0, 80.0, 240.0, 90.0, 300.0, 75.0, 260.0, 180.0, 110.0, 250.0, 95.0, 200.0,
    ];
    let mins_12 = [
        220.0, 180.0, 100.0, 170.0, 100.0, 160.0, 100.0, 100.0, 150.0, 100.0, 140.0, 100.0,
    ];
    let s_fit = measure(40, 500, || {
        black_box(fit(
            black_box(&sizes_12),
            black_box(&mins_12),
            black_box(2000.0),
        ));
    });

    let s_excl_none = measure(40, 200, || {
        let l = ws.layout();
        black_box(l.excluding(None));
    });

    let s_arc_excl_none = measure(40, 1000, || {
        black_box(ws.layout_arc_excluding(None));
    });

    let absent_id = wid(999);
    let s_arc_excl_absent = measure(40, 1000, || {
        black_box(ws.layout_arc_excluding(Some(absent_id)));
    });

    let present_id = wid(6);
    let s_arc_excl_present = measure(40, 200, || {
        black_box(ws.layout_arc_excluding(Some(present_id)));
    });

    let s_invariants = measure(40, 100, || {
        black_box(ws.check_invariants().is_ok());
    });

    println!("=== gary-wm-layout microbenchmarks (12-window nested tree) ===");
    print_row("workspace_layout_cached_hit", &s_layout_hit);
    print_row("workspace_layout_cold", &s_layout_cold);
    print_row("workspace_set_minimum_sizes_unchanged", &s_min_same);
    print_row("workspace_set_minimum_sizes_changed", &s_min_chg);
    print_row("fit_12_constrained", &s_fit);
    print_row("layout_excluding_none", &s_excl_none);
    print_row("workspace_layout_arc_excluding_none", &s_arc_excl_none);
    print_row("workspace_layout_arc_excluding_absent", &s_arc_excl_absent);
    print_row(
        "workspace_layout_arc_excluding_present",
        &s_arc_excl_present,
    );
    print_row("workspace_check_invariants", &s_invariants);
}
