#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use gary_wm_layout::{
    Container, ContainerOrientation as CO, Direction as D, Gaps, Layout, LayoutMode as LM, Node,
    Orientation as O, Rotation, Workspace, WorkspaceSpec, fit, tiling_area,
};
use gary_wm_types::{Rect, Size, WindowId};

fn w(raw: u32) -> WindowId {
    WindowId::new(raw).unwrap()
}
fn ids(raw: &[u32]) -> Vec<WindowId> {
    raw.iter().map(|&i| w(i)).collect()
}
fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect::new(x, y, w, h)
}
fn fms(entries: &[(u32, Rect)]) -> BTreeMap<WindowId, Rect> {
    entries.iter().map(|&(i, f)| (w(i), f)).collect()
}
fn frame(ws: &Workspace, id: u32) -> Option<Rect> {
    ws.layout().frames.get(&w(id)).copied()
}
fn spec() -> WorkspaceSpec {
    WorkspaceSpec::new(r(0.0, 0.0, 1000.0, 600.0))
}
fn build(n: u32, s: WorkspaceSpec) -> Workspace {
    let mut ws = Workspace::new(s).unwrap();
    (1..=n).for_each(|i| ws.insert(w(i)));
    ws
}
fn ws_b(n: u32, w_: f64, h: f64) -> Workspace {
    build(n, spec().bounds(r(0.0, 0.0, w_, h)))
}
fn shape(c: &Container) -> String {
    let ax = match c.orientation() {
        CO::Horizontal => "h",
        CO::Vertical => "v",
        CO::Auto => "*",
    };
    let k = if c.mode() == LM::Accordion { "a" } else { "" };
    let ch: Vec<_> = c
        .children()
        .map(|n| match n {
            Node::Window(id) => id.to_string(),
            Node::Container(c) => shape(c),
        })
        .collect();
    format!("{k}{ax}[{}]", ch.join(" "))
}
#[track_caller]
fn eq_ratios(a: &[f64], e: &[f64]) {
    assert!(
        a.len() == e.len() && a.iter().zip(e).all(|(x, y)| (x - y).abs() <= 1e-9),
        "{a:?} vs {e:?}"
    );
}

#[test]
fn dwindle_remove_flatten_and_replace() {
    assert_eq!(shape(ws_b(1, 1000.0, 600.0).root()), "h[1]");
    assert_eq!(
        shape(ws_b(5, 1000.0, 600.0).root()),
        "h[1 v[2 h[3 v[4 5]]]]"
    );
    assert_eq!(shape(ws_b(2, 600.0, 1000.0).root()), "v[1 2]");
    assert_eq!(shape(ws_b(3, 1000.0, 500.0).root()), "h[1 2 3]");
    let mut s = ws_b(2, 3000.0, 500.0);
    s.focus(w(1));
    s.resize_by(300.0, None);
    s.insert(w(3));
    eq_ratios(&s.root().ratios(), &[0.4, 1.0 / 3.0, 0.4 * 2.0 / 3.0]);
    s.insert(w(1));
    assert_eq!(shape(s.root()), "h[1 3 2]");
    let mut s = build(4, spec());
    s.remove(w(2));
    assert_eq!(shape(s.root()), "h[1 3 4]");
    eq_ratios(&s.root().ratios(), &[0.5, 0.25, 0.25]);
    [1, 3, 4].into_iter().for_each(|id| s.remove(w(id)));
    assert_eq!((s.windows(), s.focused()), (vec![], None));
    let mut s = build(3, spec().default_layout(LM::Accordion));
    s.focus(w(2));
    s.set_mode(LM::Tiles);
    s.join(D::Right);
    s.flatten();
    assert_eq!(
        (shape(s.root()), s.focused()),
        ("ah[1 2 3]".into(), Some(w(2)))
    );
    s.set_default_layout(LM::Tiles);
    assert_eq!(s.root().mode(), LM::Tiles);
    let mut s = build(3, spec());
    s.focus(w(2));
    s.toggle_fullscreen();
    let before = frame(&s, 2);
    s.replace(w(2), w(9));
    assert_eq!(
        (shape(s.root()), s.fullscreen(), frame(&s, 9)),
        ("h[1 v[9 3]]".into(), Some(w(9)), before)
    );
}

#[test]
fn tiles_gaps_rounding_and_tiling_area() {
    let expected = fms(&[
        (1, r(0.0, 0.0, 500.0, 600.0)),
        (2, r(500.0, 0.0, 500.0, 300.0)),
        (3, r(500.0, 300.0, 250.0, 300.0)),
        (4, r(750.0, 300.0, 250.0, 150.0)),
        (5, r(750.0, 450.0, 250.0, 150.0)),
    ]);
    assert_eq!(build(5, spec()).layout().frames, expected);
    let gapped = build(
        4,
        spec()
            .bounds(r(0.0, 0.0, 1010.0, 610.0))
            .gaps(Gaps::all(10.0)),
    );
    let exp_g = fms(&[
        (1, r(10.0, 10.0, 490.0, 590.0)),
        (2, r(510.0, 10.0, 490.0, 290.0)),
        (3, r(510.0, 310.0, 240.0, 290.0)),
        (4, r(760.0, 310.0, 240.0, 290.0)),
    ]);
    assert_eq!(gapped.layout().frames, exp_g);
    let asym = Gaps {
        horizontal: 20.0,
        vertical: 10.0,
        ..Gaps::ZERO
    };
    let exp_a = fms(&[
        (1, r(0.0, 0.0, 500.0, 610.0)),
        (2, r(520.0, 0.0, 500.0, 300.0)),
        (3, r(520.0, 310.0, 500.0, 300.0)),
    ]);
    assert_eq!(
        build(3, spec().bounds(r(0.0, 0.0, 1020.0, 610.0)).gaps(asym))
            .layout()
            .frames,
        exp_a
    );
    let mut s = ws_b(3, 3000.0, 500.0);
    s.set_bounds(r(0.0, 0.0, 1000.0, 500.0)).unwrap();
    let f = s.layout().frames;
    assert_eq!(
        [f[&w(1)].width(), f[&w(2)].width(), f[&w(3)].width()],
        [333.0, 334.0, 333.0]
    );
    assert_eq!(
        (f[&w(1)].max_x(), f[&w(2)].max_x()),
        (f[&w(2)].min_x(), f[&w(3)].min_x())
    );
    let (df, norm) = (r(0.0, 0.0, 1728.0, 1117.0), r(0.0, 33.0, 1728.0, 1084.0));
    assert_eq!(
        tiling_area(df, r(0.0, 33.0, 1728.0, 1017.0), false),
        r(0.0, 33.0, 1728.0, 1017.0)
    );
    assert_eq!(tiling_area(df, r(0.0, 33.0, 1728.0, 1017.0), true), norm);
    assert_eq!(tiling_area(df, r(4.0, 33.0, 1724.0, 1084.0), true), norm);
    let off = tiling_area(
        r(1728.0, -200.0, 2560.0, 1440.0),
        r(1728.0, -175.0, 2560.0, 1345.0),
        true,
    );
    assert_eq!(off, r(1728.0, -175.0, 2560.0, 1415.0));
}

#[test]
fn accordion_fullscreen_and_stacking() {
    let mut s = build(3, spec().default_layout(LM::Accordion));
    s.focus(w(2));
    let l = s.layout();
    let exp = fms(&[
        (1, r(0.0, 0.0, 970.0, 600.0)),
        (2, r(30.0, 0.0, 940.0, 600.0)),
        (3, r(30.0, 0.0, 970.0, 600.0)),
    ]);
    assert_eq!((l.frames.clone(), l.order.clone()), (exp, ids(&[2, 1, 3])));
    assert!(
        l.has_overlaps()
            && l.raises(&ids(&[2, 3, 1])).is_empty()
            && l.raises(&ids(&[3, 2, 1])) == ids(&[2])
    );
    let mut s = build(
        2,
        spec()
            .bounds(r(0.0, 0.0, 600.0, 1000.0))
            .default_layout(LM::Accordion),
    );
    s.focus(w(1));
    assert_eq!(
        s.layout().frames,
        fms(&[
            (1, r(0.0, 0.0, 600.0, 970.0)),
            (2, r(0.0, 30.0, 600.0, 970.0))
        ])
    );
    let mut s = build(
        3,
        spec()
            .bounds(r(0.0, 0.0, 1010.0, 610.0))
            .gaps(Gaps::all(10.0)),
    );
    let tiled = s.layout().frames;
    s.set_fullscreen_width(0.5).unwrap();
    s.focus(w(2));
    s.toggle_fullscreen();
    assert_eq!(
        (frame(&s, 2), s.layout().order[0]),
        (Some(r(258.0, 10.0, 495.0, 590.0)), w(2))
    );
    assert_eq!(frame(&s, 1), tiled.get(&w(1)).copied());
    s.toggle_fullscreen();
    assert_eq!(s.layout().frames, tiled);
    let mut lone = build(
        1,
        spec()
            .bounds(r(0.0, 0.0, 1010.0, 610.0))
            .gaps(Gaps::all(10.0)),
    );
    lone.set_lone_window_width(Some(0.75)).unwrap();
    assert_eq!(frame(&lone, 1), Some(r(134.0, 10.0, 743.0, 590.0)));
    lone.toggle_fullscreen();
    assert_eq!(frame(&lone, 1), Some(r(10.0, 10.0, 990.0, 590.0)));
    let l = build(3, spec()).layout();
    assert!(!l.has_overlaps() && l.excluding(Some(w(2))).order == ids(&[3, 1]));
    let lay = |fs: &[(u32, Rect)], ord: &[u32]| Layout::new(fms(fs), ids(ord));
    let (a, b, c) = (
        r(0.0, 0.0, 100.0, 100.0),
        r(200.0, 0.0, 100.0, 100.0),
        r(50.0, 0.0, 100.0, 100.0),
    );
    let dis = lay(&[(1, a), (2, b), (3, a), (4, b)], &[1, 2, 3, 4]);
    assert_eq!(
        (
            dis.raises(&ids(&[1, 4, 3, 2])),
            dis.raises(&ids(&[2, 1, 4, 3]))
        ),
        (ids(&[2, 1]), vec![])
    );
    assert!(
        lay(
            &[(1, a), (2, c), (3, r(100.0, 0.0, 100.0, 100.0))],
            &[1, 2, 3]
        )
        .raises(&ids(&[1, 3, 2]))
        .is_empty()
    );
    assert_eq!(
        lay(&[(1, a), (2, c)], &[9, 1, 2]).raises(&ids(&[2, 9, 1])),
        ids(&[1])
    );
}

#[test]
fn focus_move_join_swap_split_resize_and_minimums() {
    let mut s = build(3, spec());
    assert_eq!(
        (s.neighbor(w(2), D::Left), s.neighbor(w(3), D::Up)),
        (Some(w(1)), Some(w(2)))
    );
    assert!(
        !s.focus_toward(D::Right, false)
            && s.focus_toward(D::Right, true)
            && s.focused() == Some(w(1))
    );
    assert_eq!(s.edge_window(D::Left), Some(w(1)));
    for (id, row) in [
        (1, ["h[1 v[2 3]]", "v[2 3 1]", "v[1 2 3]", "v[2 3 1]"]),
        (2, ["h[1 2 3]", "h[1 3 2]", "v[2 h[1 3]]", "h[1 v[3 2]]"]),
        (3, ["h[1 3 2]", "h[1 2 3]", "h[1 v[3 2]]", "v[h[1 2] 3]"]),
    ] {
        for (dir, exp) in [D::Left, D::Right, D::Up, D::Down].into_iter().zip(row) {
            let mut s = build(3, spec());
            s.focus(w(id));
            s.move_focused(dir);
            assert_eq!((shape(s.root()), s.focused()), (exp.into(), Some(w(id))));
        }
    }
    let mut s = build(3, spec().default_layout(LM::Accordion));
    assert!(s.move_focused(D::Right) && shape(s.root()) == "h[ah[1 2] 3]");
    assert!(s.move_focused(D::Left) && shape(s.root()) == "ah[1 2 3]");
    let mut s = ws_b(3, 3000.0, 500.0);
    s.focus(w(2));
    assert!(s.join(D::Right) && shape(s.root()) == "h[1 v[2 3]]");
    let mut s = build(3, spec());
    assert!(s.swap(w(1), w(3)) && !s.swap(w(1), w(1)) && !s.swap(w(1), w(99)));
    let mut s = build(3, spec());
    assert!(s.split(w(1), w(3), D::Down) && shape(s.root()) == "h[v[1 3] 2]");
    assert!(s.split(w(2), w(1), D::Left) && shape(s.root()) == "h[3 1 2]");
    let mut s = build(2, spec());
    s.focus(w(1));
    assert!(s.resize_by(100.0, None) && frame(&s, 1) == Some(r(0.0, 0.0, 600.0, 600.0)));
    s.resize_by(5000.0, None);
    eq_ratios(&s.root().ratios(), &[0.9, 0.1]);
    assert!(!s.resize_by(50.0, None));
    let mut s = ws_b(11, 1512.0, 982.0);
    s.flatten();
    assert!(!s.resize_by(50.0, None) && !s.resize_by(-20.0, None));
    let mut g = build(2, spec());
    g.focus(w(1));
    g.insert(w(3));
    g.focus(w(2));
    g.insert(w(4));
    assert!(g.resize_to(
        w(1),
        Size::new(600.0, 400.0),
        &BTreeSet::from([D::Right, D::Down])
    ));
    assert_eq!(
        (frame(&g, 1), frame(&g, 3)),
        (
            Some(r(0.0, 0.0, 600.0, 400.0)),
            Some(r(0.0, 400.0, 600.0, 200.0))
        )
    );
    assert_eq!(frame(&g, 2), Some(r(600.0, 0.0, 400.0, 300.0)));
    g.toggle_fullscreen();
    assert!(!g.resize_to(w(1), Size::new(300.0, 300.0), &BTreeSet::from([D::Right])));
    let mut s = build(3, spec());
    s.set_auto_orient_accordions(true);
    s.set_mode(LM::Accordion);
    assert_eq!(
        (shape(s.root()), s.container_axis_of(w(3))),
        ("h[1 a*[2 3]]".into(), Some(O::Vertical))
    );
    assert!(s.resize_by(200.0, None) && s.container_axis_of(w(3)) == Some(O::Horizontal));
    s.set_minimum_sizes(BTreeMap::from([(w(1), Size::new(450.0, 0.0))]))
        .unwrap();
    assert_eq!(s.container_axis_of(w(3)), Some(O::Vertical));
    assert_eq!(
        fit(&[1000.0, 1000.0, 1000.0], &[2000.0, 800.0, 0.0], 3000.0),
        vec![2000.0, 800.0, 200.0]
    );
    let row = Container::new(
        CO::Horizontal,
        LM::Tiles,
        vec![Node::Window(w(3)), Node::Window(w(4))],
    )
    .unwrap();
    let col = Container::new(
        CO::Vertical,
        LM::Tiles,
        vec![Node::Container(row), Node::Window(w(5))],
    )
    .unwrap();
    let ch = vec![Node::Window(w(1)), Node::Window(w(2)), Node::Container(col)];
    let mut root = Container::new(CO::Horizontal, LM::Tiles, ch).unwrap();
    root.set_ratios(&[0.33, 0.33, 0.34]).unwrap();
    let (mut lay, box_) = (Layout::default(), r(8.0, 38.0, 1008.0, 664.0));
    root.lay_out(
        box_,
        Gaps::all(8.0),
        30.0,
        &BTreeMap::from([(w(3), Size::new(475.0, 0.0))]),
        &mut lay,
    );
    assert!(
        lay.frames
            .values()
            .all(|f| box_.contains_rect(*f) && f.width() >= 100.0)
    );
}

#[test]
fn recent_layout_fixes() {
    let mut acc_lone = build(1, spec().default_layout(LM::Accordion));
    assert!(!acc_lone.move_focused(D::Up));
    assert_eq!(shape(acc_lone.root()), "ah[1]");
    let mut tiles_lone = build(1, spec());
    assert!(!tiles_lone.move_focused(D::Down));
    assert_eq!(shape(tiles_lone.root()), "h[1]");

    let mut merge_now = build(2, spec().auto_orient_accordions(true));
    merge_now.move_focused(D::Up);
    merge_now.insert(w(3));
    assert_eq!(shape(merge_now.root()), "v[h[2 3] 1]");
    merge_now.set_orientation(CO::Vertical);
    assert_eq!(shape(merge_now.root()), "v[2 3 1]");
    merge_now.set_mode(LM::Accordion);
    assert_eq!(shape(merge_now.root()), "av[2 3 1]");

    let mut merge_later = build(2, spec().auto_orient_accordions(true));
    merge_later.move_focused(D::Up);
    merge_later.insert(w(3));
    merge_later.insert(w(4));
    merge_later.focus(w(3));
    merge_later.join(D::Left);
    merge_later.set_orientation(CO::Vertical);
    assert_eq!(shape(merge_later.root()), "v[h[v[2 3] 4] 1]");
    merge_later.remove(w(4));
    assert_eq!(shape(merge_later.root()), "v[2 3 1]");
    merge_later.set_mode(LM::Accordion);
    assert_eq!(shape(merge_later.root()), "av[2 3 1]");

    let mut dwindle_grid = build(3, spec());
    dwindle_grid.focus(w(1));
    dwindle_grid.insert(w(4));
    assert_eq!(shape(dwindle_grid.root()), "h[v[1 4] v[2 3]]");
    dwindle_grid.flatten();
    assert_eq!(shape(dwindle_grid.root()), "h[1 4 2 3]");

    let mut auto_nbr = build(
        2,
        spec()
            .bounds(r(0.0, 0.0, 500.0, 500.0))
            .auto_orient_accordions(true)
            .default_layout(LM::Accordion),
    );
    auto_nbr.insert(w(3));
    auto_nbr.move_focused(D::Left);
    auto_nbr.focus(w(2));
    auto_nbr.resize_by(10.0, Some(O::Horizontal));
    assert_eq!(
        auto_nbr.neighbor(w(1), D::Right),
        auto_nbr.neighbor(w(1), D::Right)
    );
    let mut square = build(
        2,
        spec()
            .bounds(r(0.0, 0.0, 500.0, 480.0))
            .gaps(Gaps::all(0.0))
            .accordion_padding(30.0)
            .auto_orient_accordions(true)
            .default_layout(LM::Accordion),
    );
    square.insert(w(3));
    square.focus(w(1));
    square.set_layout(Some(LM::Tiles), Some(CO::Horizontal));
    square.focus(w(2));
    square.set_layout(Some(LM::Accordion), Some(CO::Auto));
    square.resize_by(200.0, None);
    let mut inner_auto = build(
        2,
        spec()
            .bounds(r(0.0, 0.0, 1000.0, 600.0))
            .auto_orient_accordions(true),
    );
    inner_auto.set_mode(LM::Accordion);
    inner_auto.focus(w(1));
    inner_auto.insert(w(3));
    assert!(inner_auto.root().len() >= 2);

    let mut auto_wide = Workspace::new(spec().bounds(r(0.0, 0.0, 600.0, 1000.0))).unwrap();
    auto_wide.insert(w(1));
    auto_wide.insert(w(2));
    auto_wide.insert(w(3));
    auto_wide.focus(w(2));
    auto_wide.join(D::Down);
    auto_wide.set_orientation(CO::Auto);
    auto_wide.focus(w(1));
    auto_wide.resize_by(100.0, Some(O::Vertical));
    assert_eq!(auto_wide.container_axis_of(w(2)), Some(O::Horizontal));
    assert_eq!(auto_wide.neighbor(w(2), D::Right), Some(w(3)));
    assert_eq!(auto_wide.neighbor(w(2), D::Down), None);

    let before_drag = auto_wide.root().ratios();
    let cur = auto_wide.tiled_layout().frames[&w(1)];
    assert!(auto_wide.resize_to(
        w(1),
        Size::new(cur.width(), cur.height() - 100.0),
        &BTreeSet::from([D::Down]),
    ));
    let sub_ratios = match auto_wide.root().child(1) {
        Some(Node::Container(c)) => c.ratios(),
        _ => panic!("expected inner container"),
    };
    assert_eq!(sub_ratios, vec![0.5, 0.5]);
    assert_ne!(auto_wide.root().ratios(), before_drag);

    let six = build(
        6,
        spec()
            .bounds(r(0.0, 0.0, 1021.0, 600.0))
            .gaps(Gaps::all(8.0)),
    );
    let mut six_flat = six;
    six_flat.flatten();
    let f6 = six_flat.layout().frames;
    for pair in [w(1), w(2), w(3), w(4), w(5), w(6)].windows(2) {
        assert_eq!(f6[&pair[1]].min_x() - f6[&pair[0]].max_x(), 8.0);
    }

    let mut frac_min = build(2, spec().bounds(r(0.0, 0.0, 1001.0, 600.0)));
    frac_min
        .set_minimum_sizes(BTreeMap::from([(w(1), Size::new(300.0, 0.0))]))
        .unwrap();
    frac_min.focus(w(2));
    frac_min.insert(w(3));
    frac_min
        .set_minimum_sizes(BTreeMap::from([(w(1), Size::new(300.0, 0.0))]))
        .unwrap();
    let mut half_short = build(3, spec().bounds(r(0.0, 0.0, 1001.0, 600.0)));
    half_short.flatten();
    half_short
        .set_minimum_sizes(BTreeMap::from([(w(1), Size::new(334.0, 0.0))]))
        .unwrap();
    assert!(half_short.layout().frames[&w(1)].width() >= 334.0);

    let frac_node = Node::Window(w(1));
    assert_eq!(
        frac_node.minimum_extent(
            O::Horizontal,
            0.0,
            0.0,
            0.0,
            &BTreeMap::from([(w(1), Size::new(300.2, 0.0))])
        ),
        301.0
    );

    let tiles_a = build(2, spec());
    let mut tiles_b = tiles_a.clone();
    tiles_b.focus(w(1));
    assert_eq!(tiles_b.focused(), Some(w(1)));
    assert!(!tiles_b.layout().requires_pass(&tiles_a.layout()));
    let acc_a = build(2, spec().default_layout(LM::Accordion));
    let mut acc_b = acc_a.clone();
    acc_b.focus(w(1));
    assert_eq!(acc_b.focused(), Some(w(1)));
    assert!(acc_b.layout().requires_pass(&acc_a.layout()));
}

#[test]
fn layout_arc_excluding_shares_cache_and_matches_excluding() {
    let mut ws = build(4, spec());
    let cached = ws.layout_arc();

    let none = ws.layout_arc_excluding(None);
    assert!(std::sync::Arc::ptr_eq(&cached, &none));
    assert_eq!(*none, ws.layout().excluding(None));
    assert!(none.container_rects().next().is_none());

    let absent = ws.layout_arc_excluding(Some(w(99)));
    assert!(std::sync::Arc::ptr_eq(&cached, &absent));
    assert_eq!(*absent, ws.layout().excluding(Some(w(99))));

    let present = ws.layout_arc_excluding(Some(w(2)));
    assert!(!std::sync::Arc::ptr_eq(&cached, &present));
    assert_eq!(*present, ws.layout().excluding(Some(w(2))));
    assert_eq!(*present, ws.layout().into_excluding(Some(w(2))));
    assert!(!present.frames.contains_key(&w(2)));
    assert!(!present.order.contains(&w(2)));
    assert!(present.container_rects().next().is_none());

    ws.focus(w(3));
    ws.toggle_fullscreen();
    let fs_excl = ws.layout_arc_excluding(Some(w(3)));
    assert_eq!(*fs_excl, ws.layout().excluding(Some(w(3))));
    assert!(!fs_excl.frames.contains_key(&w(3)));
    assert!(!fs_excl.order.contains(&w(3)));

    let empty = Workspace::new(spec()).unwrap();
    let empty_arc = empty.layout_arc();
    assert!(std::sync::Arc::ptr_eq(
        &empty_arc,
        &empty.layout_arc_excluding(None)
    ));
    assert!(std::sync::Arc::ptr_eq(
        &empty_arc,
        &empty.layout_arc_excluding(Some(w(1)))
    ));
}

#[test]
fn large_containers_and_deep_trees_spill_scratch_buffers_cleanly() {
    let mut flat = build(
        40,
        spec()
            .bounds(r(0.0, 0.0, 4000.0, 1000.0))
            .gaps(Gaps::all(4.0)),
    );
    flat.flatten();
    let mut mins = BTreeMap::new();
    for i in (1u32..=40).step_by(3) {
        mins.insert(w(i), Size::new(140.0, 120.0));
    }
    flat.set_minimum_sizes(mins).unwrap();
    assert_eq!(flat.check_invariants(), Ok(()));
    let flat_layout = flat.layout();
    assert_eq!(flat_layout.frames.len(), 40);
    assert_eq!(flat_layout.order.len(), 40);
    for i in (1u32..=40).step_by(3) {
        assert!(flat_layout.frames[&w(i)].width() >= 140.0);
    }

    let sizes_40 = [80.0; 40];
    let mut mins_40 = [50.0; 40];
    for m in mins_40.iter_mut().step_by(4) {
        *m = 130.0;
    }
    let fitted = fit(&sizes_40, &mins_40, 3200.0);
    assert_eq!(fitted.len(), 40);
    assert!((fitted.iter().sum::<f64>() - 3200.0).abs() <= 1e-6);
    for (&got, &min) in fitted.iter().zip(&mins_40) {
        assert!(got + 1e-9 >= min);
    }

    let mut deep = build(
        40,
        spec()
            .bounds(r(0.0, 0.0, 2560.0, 1440.0))
            .gaps(Gaps::all(6.0))
            .auto_orient_accordions(true),
    );
    deep.focus(w(20));
    deep.set_mode(LM::Accordion);
    deep.set_minimum_sizes(BTreeMap::from([
        (w(1), Size::new(300.0, 200.0)),
        (w(20), Size::new(250.0, 180.0)),
        (w(40), Size::new(120.0, 120.0)),
    ]))
    .unwrap();
    assert_eq!(deep.check_invariants(), Ok(()));
    let tiled = deep.tiled_layout();
    assert_eq!(tiled.frames.len(), 40);
    assert_eq!(tiled.order.len(), 40);
    assert!(tiled.container_rect(&[]).is_some());
}

#[test]
fn rotate_workspace_preserves_nested_splits_and_invariants() {
    let mut empty = build(0, spec());
    assert!(!empty.rotate(Rotation::Clockwise));
    let mut one = build(1, spec());
    one.toggle_fullscreen();
    assert!(!one.rotate(Rotation::Clockwise));
    assert_eq!(one.fullscreen(), Some(w(1)));

    // 2 on top (A | B), 1 on bottom (C) -> 90° CW puts C tall on left and A / B stacked on right.
    let mut ws = build(2, spec());
    ws.set_orientation(CO::Vertical);
    ws.focus(w(1));
    ws.insert(w(3));
    // Root is v[h[1 3] 2] (top half has 1 | 3, bottom half has 2).
    assert_eq!(shape(ws.root()), "v[h[1 3] 2]");
    let start = ws.root().clone();

    assert!(ws.rotate(Rotation::Clockwise));
    assert_eq!(shape(ws.root()), "h[2 v[1 3]]");
    assert_eq!(ws.focused(), Some(w(3)));
    assert!(ws.check_invariants().is_ok());

    // CW followed by CCW is exact identity.
    assert!(ws.rotate(Rotation::CounterClockwise));
    assert_eq!(ws.root(), &start);
    assert!(ws.check_invariants().is_ok());

    // 4x CW visits all four quadrants and returns to start.
    assert!(ws.rotate(Rotation::Clockwise));
    assert_eq!(shape(ws.root()), "h[2 v[1 3]]");
    assert!(ws.rotate(Rotation::Clockwise));
    assert_eq!(shape(ws.root()), "v[2 h[3 1]]");
    assert!(ws.rotate(Rotation::Clockwise));
    assert_eq!(shape(ws.root()), "h[v[3 1] 2]");
    assert!(ws.rotate(Rotation::Clockwise));
    assert_eq!(ws.root(), &start);

    // 4x CCW also returns to start.
    assert!(ws.rotate(Rotation::CounterClockwise));
    assert_eq!(shape(ws.root()), "h[v[3 1] 2]");
    for _ in 0..3 {
        assert!(ws.rotate(Rotation::CounterClockwise));
    }
    assert_eq!(ws.root(), &start);

    // 2 stacked windows flip to side-by-side and back.
    let mut pair = build(2, spec());
    pair.set_orientation(CO::Vertical);
    assert_eq!(shape(pair.root()), "v[1 2]");
    assert!(pair.rotate(Rotation::Clockwise));
    assert_eq!(shape(pair.root()), "h[2 1]");
    assert!(pair.rotate(Rotation::CounterClockwise));
    assert_eq!(shape(pair.root()), "v[1 2]");
}
