use gary_wm_types::swift;
use gary_wm_types::{Point, Rect};
use tear_host::Failure;

fn bits(r: Rect) -> [u64; 4] {
    [
        r.origin.x.to_bits(),
        r.origin.y.to_bits(),
        r.size.width.to_bits(),
        r.size.height.to_bits(),
    ]
}

fn eqf(a: Rect, b: Rect) -> bool {
    (a.is_null() && b.is_null()) || a == b
}

fn float_from_kind(kind: u8) -> f64 {
    match kind % 8 {
        0 => 0.0,
        1 => -0.0,
        2 => f64::NAN,
        3 => f64::INFINITY,
        4 => f64::NEG_INFINITY,
        5 => -42.5,
        6 => 1.0,
        _ => 1e12,
    }
}

pub(super) fn check_rect_algebra(
    rect_a: [i16; 4],
    rect_b: [i16; 4],
    delta: [i16; 2],
    null_a: bool,
    bug_enabled: bool,
) -> Result<(), Failure> {
    let [ax, ay, aw, ah] = rect_a;
    let [bx, by, bw, bh] = rect_b;
    let [dx, dy] = delta;
    let a = if null_a {
        Rect::NULL
    } else {
        Rect::new(
            f64::from(ax) / 4.0,
            f64::from(ay) / 4.0,
            f64::from(aw) / 4.0,
            f64::from(ah) / 4.0,
        )
    };
    let b = Rect::new(
        f64::from(bx) / 4.0,
        f64::from(by) / 4.0,
        f64::from(bw) / 4.0,
        f64::from(bh) / 4.0,
    );
    let s = a.standardized();
    if !a.is_null()
        && !(s == a && eqf(s.standardized(), s) && s.size.width >= 0.0 && s.size.height >= 0.0)
    {
        return Err(Failure::assert(
            "rect-standardize",
            format!("bad standardize: {a:?} -> {s:?}"),
        ));
    }
    if !eqf(a.intersection(b), b.intersection(a)) || !a.intersection(Rect::NULL).is_null() {
        return Err(Failure::assert(
            "rect-intersection-commutes",
            format!("intersection mismatch: {a:?}, {b:?}"),
        ));
    }
    if !a.contains_rect(Rect::NULL) || bits(a.union(Rect::NULL)) != bits(a) {
        return Err(Failure::assert(
            "rect-null-identity",
            format!("null identity failed for {a:?}"),
        ));
    }
    if !a.union(b).contains_rect(a) {
        return Err(Failure::assert(
            "rect-union-contains",
            format!("union failed to contain {a:?}"),
        ));
    }
    let ins = a.inset_by(f64::from(dx) / 4.0, f64::from(dy) / 4.0);
    if !(ins.is_null()
        || eqf(
            ins.inset_by(-f64::from(dx) / 4.0, -f64::from(dy) / 4.0),
            a.standardized(),
        ))
    {
        return Err(Failure::assert(
            "rect-inset-roundtrip",
            format!("inset roundtrip failed: {a:?}"),
        ));
    }
    let integral = a.integral();
    if !(a.is_null() || (integral.contains_rect(a) && eqf(integral.integral(), integral))) {
        return Err(Failure::assert(
            "rect-integral",
            format!("integral failed: {a:?} -> {integral:?}"),
        ));
    }
    let p = Point::new(f64::from(bx) / 4.0, f64::from(by) / 4.0);
    let expected =
        !a.is_empty() && p.x >= a.min_x() && p.x < a.max_x() && p.y >= a.min_y() && p.y < a.max_y();
    if a.contains_point(p) != expected {
        return Err(Failure::assert(
            "rect-contains-point",
            format!("contains_point mismatch for {a:?}, {p:?}"),
        ));
    }
    if bug_enabled {
        return Err(Failure::assert(
            "tcc-planted-bug",
            "planted bug triggered in rect algebra",
        ));
    }
    Ok(())
}

pub(super) fn check_swift_float(kind_a: u8, kind_b: u8) -> Result<(), Failure> {
    let (f1, f2) = (float_from_kind(kind_a), float_from_kind(kind_b));
    let mx = if f2 >= f1 { f2 } else { f1 };
    let mn = if f2 < f1 { f2 } else { f1 };
    if swift::max(f1, f2).to_bits() != mx.to_bits() || swift::min(f1, f2).to_bits() != mn.to_bits()
    {
        return Err(Failure::assert(
            "swift-minmax-bits",
            format!("min/max mismatch for {f1:?}, {f2:?}"),
        ));
    }
    Ok(())
}
