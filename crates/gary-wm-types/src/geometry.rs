const QBIT: u64 = 1 << 51;
const DNAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);

fn nans(a: f64, b: f64) -> Option<f64> {
    let q = |x: f64| f64::from_bits(x.to_bits() | QBIT);
    let s = |x: f64| x.is_nan() && x.to_bits() & QBIT == 0;
    match (s(a), s(b), a.is_nan(), b.is_nan()) {
        (true, ..) => Some(q(a)),
        (_, true, ..) => Some(q(b)),
        (.., true, _) => Some(a),
        (.., true) => Some(b),
        _ => None,
    }
}
fn fp(a: f64, b: f64, r: f64) -> f64 {
    nans(a, b).unwrap_or(if r.is_nan() { DNAN } else { r })
}
fn add(a: f64, b: f64) -> f64 {
    fp(a, b, a + b)
}
fn sub(a: f64, b: f64) -> f64 {
    fp(a, b, a - b)
}
fn mm(a: f64, b: f64, min: bool) -> f64 {
    let id = if min {
        f64::INFINITY
    } else {
        f64::NEG_INFINITY
    };
    let q = |x: f64| x.is_nan() && x.to_bits() & QBIT != 0;
    let (a, b) = match (q(a), q(b)) {
        (true, false) => (id, b),
        (false, true) => (a, id),
        _ => (a, b),
    };
    if let Some(nan) = nans(a, b) {
        return nan;
    }
    if a == 0.0 && b == 0.0 {
        let (na, nb) = (a.is_sign_negative(), b.is_sign_negative());
        return if (min && (na || nb)) || (!min && na && nb) {
            -0.0
        } else {
            0.0
        };
    }
    if min == (a < b) { a } else { b }
}

macro_rules! pair {
    ($name:ident, $a:ident, $b:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Default)]
        pub struct $name {
            pub $a: f64,
            pub $b: f64,
        }
        impl $name {
            pub const ZERO: Self = Self::new(0.0, 0.0);
            pub const fn new($a: f64, $b: f64) -> Self {
                Self { $a, $b }
            }
        }
    };
}
pair!(Point, x, y);
pair!(Size, width, height);

impl Size {
    pub fn grown_to(self, o: Self) -> Self {
        let m = crate::swift::max;
        Self::new(m(self.width, o.width), m(self.height, o.height))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}
impl Rect {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const NULL: Self = Self::new(f64::INFINITY, f64::INFINITY, 0.0, 0.0);
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let (origin, size) = (Point::new(x, y), Size::new(width, height));
        Self { origin, size }
    }
    pub fn is_null(self) -> bool {
        self.origin.x == f64::INFINITY || self.origin.y == f64::INFINITY
    }
    pub fn is_empty(self) -> bool {
        self.is_null() || self.size.width == 0.0 || self.size.height == 0.0
    }
    pub fn standardized(self) -> Self {
        if self.is_null() {
            return Self::NULL;
        }
        Self::new(self.min_x(), self.min_y(), self.width(), self.height())
    }
    pub fn min_x(self) -> f64 {
        add(self.origin.x, mm(self.size.width, 0.0, true))
    }
    pub fn min_y(self) -> f64 {
        add(self.origin.y, mm(self.size.height, 0.0, true))
    }
    pub fn max_x(self) -> f64 {
        add(self.width(), self.min_x())
    }
    pub fn max_y(self) -> f64 {
        add(self.height(), self.min_y())
    }
    pub fn mid_x(self) -> f64 {
        add(
            nans(self.width(), 0.5).unwrap_or(self.width() * 0.5),
            self.min_x(),
        )
    }
    pub fn mid_y(self) -> f64 {
        add(
            nans(self.height(), 0.5).unwrap_or(self.height() * 0.5),
            self.min_y(),
        )
    }
    pub fn width(self) -> f64 {
        self.size.width.abs()
    }
    pub fn height(self) -> f64 {
        self.size.height.abs()
    }
    fn combine(self, o: Self, u: bool) -> (f64, f64, f64, f64) {
        let (x, y) = (
            mm(self.min_x(), o.min_x(), u),
            mm(self.min_y(), o.min_y(), u),
        );
        let (rx, ry) = (
            mm(self.max_x(), o.max_x(), !u),
            mm(self.max_y(), o.max_y(), !u),
        );
        (x, y, sub(rx, x), sub(ry, y))
    }
    pub fn intersection(self, o: Self) -> Self {
        if self.is_null() || o.is_null() {
            return Self::NULL;
        }
        let (x, y, w, h) = self.combine(o, false);
        if w >= 0.0 && h >= 0.0 {
            Self::new(x, y, w, h)
        } else {
            Self::NULL
        }
    }
    pub fn union(self, o: Self) -> Self {
        if self.is_null() {
            return o;
        }
        if o.is_null() {
            return self;
        }
        let (x, y, w, h) = self.combine(o, true);
        Self::new(x, y, w, h)
    }
    pub fn inset_by(self, dx: f64, dy: f64) -> Self {
        if self.is_null() {
            return self;
        }
        let r = self.standardized();
        let w = fp(r.size.width, dx, (-2.0f64).mul_add(dx, r.size.width));
        let h = fp(r.size.height, dy, (-2.0f64).mul_add(dy, r.size.height));
        if w < 0.0 || h < 0.0 {
            return Self::NULL;
        }
        Self::new(add(dx, r.origin.x), add(dy, r.origin.y), w, h)
    }
    pub fn integral(self) -> Self {
        if self.is_null() {
            return self;
        }
        let q = |v: f64| f64::from_bits(v.to_bits() | QBIT);
        let rnd = |v: f64, f: fn(f64) -> f64| if v.is_nan() { q(v) } else { f(v) };
        let (x, y) = (rnd(self.min_x(), f64::floor), rnd(self.min_y(), f64::floor));
        let (rx, ry) = (rnd(self.max_x(), f64::ceil), rnd(self.max_y(), f64::ceil));
        Self::new(x, y, sub(rx, x), sub(ry, y))
    }
    pub fn contains_point(self, p: Point) -> bool {
        let in_x = p.x >= self.min_x() && p.x < self.max_x();
        !self.is_empty() && in_x && p.y >= self.min_y() && p.y < self.max_y()
    }
    pub fn contains_rect(self, o: Self) -> bool {
        let x = self.min_x() <= o.min_x() && o.max_x() <= self.max_x();
        let y = self.min_y() <= o.min_y() && o.max_y() <= self.max_y();
        o.is_null() || (!self.is_null() && x && y)
    }
    pub fn is_close(self, o: Self, tol: f64) -> bool {
        let c = |a: f64, b: f64| (a - b).abs() <= tol;
        let x = c(self.min_x(), o.min_x()) && c(self.max_x(), o.max_x());
        x && c(self.min_y(), o.min_y()) && c(self.max_y(), o.max_y())
    }
}
impl PartialEq for Rect {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.standardized(), other.standardized());
        a.origin == b.origin && a.size == b.size
    }
}
