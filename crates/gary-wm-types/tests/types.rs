use gary_wm_types::swift::text::{self, CharacterSet};
use gary_wm_types::{
    ContainerOrientation, Direction, Orientation, Pid, Rect, Size, SpaceId, WindowId, swift,
};

fn bits(r: Rect) -> [u64; 4] {
    [r.origin.x, r.origin.y, r.size.width, r.size.height].map(f64::to_bits)
}

#[test]
fn edges() {
    assert!(WindowId::new(0).is_none() && SpaceId::new(0).is_none() && Pid::new(-1).is_none());
    assert!(WindowId::raw(None) == 0 && WindowId::raw(WindowId::new(7)) == 7);
    assert_eq!(size_of::<Option<WindowId>>(), size_of::<u32>());
    let id = WindowId::new(12).unwrap();
    assert_eq!(format!("{id} {id:?}"), "12 WindowId(12)");
    for d in Direction::ALL {
        assert!(d.opposite().opposite() == d && d.opposite().orientation() == d.orientation());
        assert_ne!(d.opposite().is_forward(), d.is_forward());
    }
    let co = ContainerOrientation::from(Orientation::Vertical.opposite());
    assert_eq!(co, ContainerOrientation::Horizontal);
    let (a, mz) = (Rect::new(0.0, 0.0, 10.0, 10.0), 0x8000_0000_0000_0000u64);
    let snan = f64::from_bits(0x7ff0_0000_0000_0001);
    assert_eq!(bits(Rect::new(0.0, 0.0, -0.0, -0.0).standardized()), [0; 4]);
    assert_eq!(Rect::new(-0.0, 0.0, -0.0, 0.0).min_x().to_bits(), mz);
    let sr = bits(Rect::new(1.0, 0.0, snan, 0.0).standardized());
    assert_eq!(sr, [0x7ff8_0000_0000_0001, 0, snan.to_bits(), 0]);
    let ny = Rect::new(1.0, f64::INFINITY, -2.0, -2.0);
    assert!(ny.is_null() && bits(ny.standardized()) == bits(Rect::NULL));
    assert!(bits(ny.inset_by(1.0, 1.0)) == bits(ny) && bits(ny.integral()) == bits(ny));
    let w = Rect::new(0.0, 0.0, f64::INFINITY, 1.0).inset_by(f64::MAX, 0.0);
    assert_eq!(w.size.width, f64::INFINITY);
    let t = a.intersection(Rect::new(10.0, 0.0, 10.0, 10.0));
    assert!(t.is_empty() && !t.is_null() && a.is_close(Rect::new(1.0, -2.0, 10.0, 12.0), 2.0));
    let g = Size::new(0.0, -0.0).grown_to(Size::new(-0.0, 0.0));
    assert_eq!((g.width.to_bits(), g.height.to_bits()), (mz, 0));
    for (v, s) in [
        (1e16, "1e+16"),
        (1e-4, "0.0001"),
        (1e-5, "1e-05"),
        (-0.0, "-0.0"),
        (f64::NEG_INFINITY, "-inf"),
        (f64::NAN, "nan"),
    ] {
        assert_eq!(swift::describe(v), s);
    }
    let dr = swift::describe_rect(Rect::new(1.0, f64::NAN, -2.0, 1e16));
    assert_eq!(dr, "(1.0, nan, -2.0, 1e+16)");
    assert!(CharacterSet::Whitespaces.contains('\u{200B}'));
    assert!(!text::scalar_is_whitespace('\u{200B}'));
    assert_eq!(
        text::trimming(" \u{301}x\u{200B}", CharacterSet::Whitespaces),
        "\u{301}x"
    );
    assert!(text::equal("caf\u{e9}", "cafe\u{301}") && text::less("a\u{1039}", "a\u{1039}\u{93C}"));
    assert!(text::lowercased("\u{130}") == "i\u{307}" && text::first_index("ab=c", "=") == Some(2));
}
