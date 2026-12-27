//! Where the islands of one screen go.
use crate::state::State;
use crate::ui::Ctx;
use crate::views::bar;
use smooth_compose::painter::Shared;
use smooth_core::config::{Edge, Island};
use smooth_core::layout::{anchored, fit_apps, grow, row, Item, Placed};
use smooth_core::{rect, Rect};

pub const GAP: f32 = 8.0;
pub const MARGIN: f32 = 8.0;
pub const EDGE_MARGIN: f32 = 4.0;
/// The strip kept free for the bar.
pub const STRIP: f32 = bar::PILL_H + EDGE_MARGIN * 2.0;

fn span(v: &[Item<Island>]) -> f32 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().map(|i| i.w).sum::<f32>() + GAP * (v.len() - 1) as f32
    }
}

/// Places in units of the interface, on a screen of `w`×`h` such units. Fills in `ctx.apps`.
/// Pins `Island::Pill` strictly to the center with left and right islands hugging it closely.
/// `grown`: an island that has turned into a panel of that size; the others make room for it.
pub fn islands(st: &State, sh: &Shared, ctx: &mut Ctx, grown: Option<(Island, (f32, f32))>) -> Vec<(Island, Rect)> {
    let order = &st.cfg.bar.order;
    let show_desktop = order.contains(&Island::ShowDesktop);
    let mid = order.iter().position(|i| *i == Island::Pill).unwrap_or(0);
    let measure = |i: &Island| Item { kind: *i, w: if *i == Island::Apps { 0.0 } else { bar::size(st, sh, *ctx, *i).0 } };
    let mut left: Vec<_> = order[..mid].iter().filter(|i| **i != Island::ShowDesktop).map(measure).filter(|i| i.kind != Island::Tray || i.w > 0.0).collect();
    let pill = Item { kind: Island::Pill, w: bar::size(st, sh, *ctx, Island::Pill).0 };
    let mut right: Vec<_> = order.get(mid + 1..).unwrap_or(&[]).iter().filter(|i| **i != Island::ShowDesktop).map(measure).filter(|i| i.kind != Island::Tray || i.w > 0.0).collect();

    let pill_x = ((ctx.w - pill.w) / 2.0).round().clamp(MARGIN, (ctx.w - MARGIN - pill.w).max(MARGIN));
    let left_budget = (pill_x - GAP - MARGIN).max(0.0);
    let right_budget = (ctx.w - MARGIN - (pill_x + pill.w + GAP)).max(0.0);
    let n = st.tasks_on(ctx.monitor).len();

    let trim_side = |side: &mut Vec<Item<Island>>, budget: f32, drop_left: bool, ctx: &mut Ctx| {
        if side.iter().any(|i| i.kind == Island::Apps) {
            loop {
                let others: f32 = side.iter().filter(|i| i.kind != Island::Apps).map(|i| i.w + GAP).sum();
                let (least, room) = (10.0 + bar::SLOT, (budget - others).max(0.0));
                ctx.apps = fit_apps(n, bar::SLOT, least, room);
                if ctx.apps >= n.min(4) && budget - others >= least {
                    break;
                }
                let out = if drop_left {
                    side.iter().position(|i| !i.kind.fixed())
                } else {
                    side.iter().rposition(|i| !i.kind.fixed())
                };
                let Some(idx) = out else { break };
                side.remove(idx);
            }
            for i in side.iter_mut().filter(|i| i.kind == Island::Apps) {
                i.w = bar::size(st, sh, *ctx, Island::Apps).0;
            }
        } else {
            while span(side) > budget {
                let out = if drop_left {
                    side.iter().position(|i| !i.kind.fixed())
                } else {
                    side.iter().rposition(|i| !i.kind.fixed())
                };
                let Some(idx) = out else { break };
                side.remove(idx);
            }
        }
    };

    trim_side(&mut left, left_budget, true, ctx);
    trim_side(&mut right, right_budget, false, ctx);

    let mut placed = anchored(&left, pill, &right, ctx.w, GAP, MARGIN);
    let out_of_bounds = placed.first().is_some_and(|p| p.x < MARGIN - 0.5) || placed.last().is_some_and(|p| p.x + p.w > ctx.w - MARGIN + 0.5);
    if out_of_bounds {
        // Very narrow screen: fall back to a centered row so fixed islands stay on screen.
        let mut all = Vec::with_capacity(left.len() + 1 + right.len());
        all.extend(left.iter().copied());
        all.push(pill);
        all.extend(right.iter().copied());
        let others: f32 = all.iter().filter(|i| i.kind != Island::Apps).map(|i| i.w + GAP).sum();
        let (least, room) = (10.0 + bar::SLOT, (ctx.w - MARGIN * 2.0 - others).max(0.0));
        ctx.apps = fit_apps(n, bar::SLOT, least, room);
        for i in all.iter_mut().filter(|i| i.kind == Island::Apps) {
            i.w = bar::size(st, sh, *ctx, Island::Apps).0;
        }
        placed = row(&all, ctx.w, GAP);
    }

    if show_desktop {
        let corner_x = (ctx.w - MARGIN - bar::H).floor();
        if placed.last().is_none_or(|p| p.x + p.w + GAP <= corner_x + 0.5) {
            placed.push(Placed { kind: Island::ShowDesktop, x: corner_x, w: bar::H });
        }
    }

    if let Some((i, s)) = grown {
        let hold = if i == Island::Pill {
            0.5
        } else if left.iter().any(|x| x.kind == i) {
            1.0
        } else {
            0.0
        };
        placed = grow(&placed, i, s.0, hold, ctx.w, GAP, MARGIN);
    }
    let bottom = st.cfg.bar.edge == Edge::Bottom;
    let line = if bottom { ctx.h - EDGE_MARGIN - bar::PILL_H / 2.0 } else { EDGE_MARGIN + bar::PILL_H / 2.0 };
    let place = |p: Placed<Island>| {
        let rest = if p.kind == Island::Pill { bar::PILL_H } else { bar::H };
        let h = match grown {
            Some((i, s)) if i == p.kind => s.1,
            _ if p.kind == Island::Pill => bar::pill_height(st),
            _ => bar::H,
        };
        // Panels grow away from the edge.
        (p.kind, rect(p.x, if bottom { line + rest / 2.0 - h } else { line - rest / 2.0 }, p.w, h))
    };
    placed.into_iter().map(place).collect()
}

/// Keep the whole row clear, even when a notification makes the pill taller.
pub fn popover(st: &State, ctx: Ctx, from: Rect, size: (f32, f32)) -> Rect {
    let gap = if st.cfg.bar.magnify { 16.0 } else { 10.0 };
    let inset = EDGE_MARGIN + bar::pill_height(st) + gap;
    let w = size.0.min((ctx.w - 2.0 * MARGIN).max(1.0));
    let h = size.1.min((ctx.h - inset - MARGIN).max(1.0));
    let x = (from.cx() - w / 2.0).clamp(MARGIN, (ctx.w - w - MARGIN).max(MARGIN));
    let y = if st.cfg.bar.edge == Edge::Bottom { ctx.h - inset - h } else { inset };
    rect(x, y, w, h)
}

/// A panel of size `s` that floats next to `from`, away from the edge.
pub fn above(st: &State, ctx: Ctx, from: Rect, s: (f32, f32), gap: f32) -> Rect {
    let x = (from.cx() - s.0 / 2.0).clamp(MARGIN, (ctx.w - s.0 - MARGIN).max(MARGIN));
    let bottom = ctx.h - EDGE_MARGIN - bar::PILL_H;
    let y = if st.cfg.bar.edge == Edge::Bottom { from.y.min(bottom + 3.0) - gap - s.1 } else { from.bottom().max(EDGE_MARGIN + bar::PILL_H - 3.0) + gap };
    rect(x, y.clamp(MARGIN, (ctx.h - s.1 - MARGIN).max(MARGIN)), s.0, s.1)
}
/// A menu at a point: beside the pointer, or next to the bar, never off the screen.
pub fn at(st: &State, ctx: Ctx, x: f32, y: f32, s: (f32, f32)) -> Rect {
    let bottom = st.cfg.bar.edge == Edge::Bottom;
    if if bottom { y > ctx.h - STRIP } else { y < STRIP } {
        return above(st, ctx, rect(x, if bottom { ctx.h - STRIP } else { STRIP }, 0.0, 0.0), s, 4.0);
    }
    let top = if y + s.1 > ctx.h - MARGIN { y - s.1 } else { y };
    rect(x.clamp(MARGIN, (ctx.w - s.0 - MARGIN).max(MARGIN)), top.clamp(MARGIN, (ctx.h - s.1 - MARGIN).max(MARGIN)), s.0, s.1)
}
pub fn middle(ctx: Ctx, s: (f32, f32)) -> Rect {
    rect(((ctx.w - s.0) / 2.0).round(), ((ctx.h - s.1) / 2.0 - 12.0).max(MARGIN).round(), s.0, s.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_compose::Gfx;
    fn screen(w: f32, h: f32) -> (Ctx, State) {
        let look = smooth_platform::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None };
        (Ctx { apps: 0, monitor: 0, w, h }, State::new(Default::default(), look))
    }
    fn shared() -> Shared {
        Gfx::fonts().unwrap()
    }
    #[test]
    fn tray_only_takes_space_for_visible_pins() {
        let sh = shared();
        let (mut ctx, mut st) = screen(1920.0, 1080.0);
        let original = islands(&st, &sh, &mut ctx, None);
        st.cfg.bar.toggle_tray_pin("app:chat:1");
        assert_eq!(islands(&st, &sh, &mut ctx, None), original);
        let mut icon = smooth_platform::tray::Icon::default();
        icon.pin_key = "app:chat:1".into();
        icon.image = Some(smooth_platform::image::Pixels { w: 1, h: 1, bgra: vec![255; 4] }.into());
        st.tray.push(icon);
        let shown = islands(&st, &sh, &mut ctx, None);
        assert!(shown.iter().any(|(i, r)| *i == Island::Tray && r.w > 0.0));
        st.tray[0].hidden = true;
        assert_eq!(islands(&st, &sh, &mut ctx, None), original);
        st.tray[0].hidden = false;
        assert_eq!(islands(&st, &sh, &mut ctx, None), shown);
        for i in 2..=30 {
            let mut other = st.tray[0].clone();
            other.pin_key = format!("app:chat:{i}");
            st.cfg.bar.toggle_tray_pin(&other.pin_key);
            st.tray.push(other);
        }
        let width = bar::size(&st, &sh, ctx, Island::Tray).0;
        assert!(width > 42.0 && width <= ctx.w * 0.2);
    }

    #[test]
    fn neighbours_make_room_for_an_open_panel() {
        let sh = shared();
        for (w, h) in [(1920.0, 1080.0), (2560.0, 1440.0), (1366.0, 768.0), (1080.0, 1920.0)] {
            for grown in [None, Some((Island::Pill, (456.0, 700.0))), Some((Island::Status, (384.0, 500.0)))] {
                let (mut ctx, st) = screen(w, h);
                let v = islands(&st, &sh, &mut ctx, grown);
                assert!(v.iter().any(|i| i.0 == Island::Pill));
                if let Some((i, s)) = grown {
                    let r = v.iter().find(|x| x.0 == i).unwrap().1;
                    assert_eq!((r.w, r.h), s);
                }
                for (i, r) in &v {
                    assert!(r.x >= 0.0 && r.right() <= w && r.y >= 0.0 && r.bottom() <= h, "{i:?} {r:?} on {w}x{h}");
                }
            }
        }
    }
    #[test]
    fn popovers_clear_the_bar_on_both_edges() {
        let sh = shared();
        for (w, h) in [(1920.0, 1080.0), (1366.0, 768.0), (800.0, 600.0), (540.0, 960.0)] {
            let (mut ctx, mut st) = screen(w, h);
            for edge in [Edge::Bottom, Edge::Top] {
                st.cfg.bar.edge = edge;
                let row = islands(&st, &sh, &mut ctx, None);
                for (_, from) in &row {
                    for size in [(640.0, 740.0), (800.0, 478.0), (384.0, 500.0)] {
                        let r = popover(&st, ctx, *from, size);
                        assert!(r.x >= MARGIN && r.right() <= w - MARGIN && r.y >= MARGIN && r.bottom() <= h - MARGIN, "{r:?} on {w}x{h}");
                        for (_, island) in &row {
                            match edge {
                                Edge::Bottom => assert!(r.bottom() + 10.0 <= island.y),
                                Edge::Top => assert!(r.y >= island.bottom() + 10.0),
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn start_and_search_share_an_anchor() {
        let (ctx, mut st) = screen(1920.0, 1080.0);
        st.cfg.bar.magnify = false;
        let button = rect(902.0, 1033.0, 36.0, 32.0);
        for size in [(640.0, 615.0), (800.0, 478.0)] {
            let r = popover(&st, ctx, button, size);
            assert_eq!((r.w, r.h), size);
            assert_eq!(r.cx(), button.cx());
            assert_eq!(r.bottom(), ctx.h - EDGE_MARGIN - bar::PILL_H - 10.0);
        }
    }
    #[test]
    fn pill_stays_centered_regardless_of_left_and_right_zones() {
        let sh = shared();
        let (mut ctx, mut st) = screen(1920.0, 1080.0);
        st.cfg.bar.order = vec![Island::Status, Island::Cpu, Island::Memory, Island::Pill, Island::Apps];
        let v1 = islands(&st, &sh, &mut ctx, None);
        let p1_idx = v1.iter().position(|i| i.0 == Island::Pill).unwrap();
        let pill1 = v1[p1_idx].1;
        assert!((pill1.cx() - ctx.w / 2.0).abs() <= 1.0, "{pill1:?}");
        assert!((v1[p1_idx - 1].1.right() + GAP - pill1.x).abs() <= 1.0, "{:?} vs {pill1:?}", v1[p1_idx - 1]);
        assert!((pill1.right() + GAP - v1[p1_idx + 1].1.x).abs() <= 1.0, "{pill1:?} vs {:?}", v1[p1_idx + 1]);

        st.cfg.bar.order = vec![Island::Pill, Island::Apps, Island::Status, Island::Disk, Island::Network];
        let v2 = islands(&st, &sh, &mut ctx, None);
        let pill2 = v2.iter().find(|i| i.0 == Island::Pill).unwrap().1;
        assert!((pill2.cx() - ctx.w / 2.0).abs() <= 1.0, "{pill2:?}");
        assert_eq!(pill1.cx(), pill2.cx());
        assert!((pill2.right() + GAP - v2[1].1.x).abs() <= 1.0, "{pill2:?} vs {:?}", v2[1]);
    }
    #[test]
    fn the_button_for_the_desktop_goes_to_the_corner() {
        let sh = shared();
        let (mut ctx, mut st) = screen(1536.4, 864.0);
        let before = islands(&st, &sh, &mut ctx, None);
        st.cfg.bar.order.push(Island::ShowDesktop);
        let after = islands(&st, &sh, &mut ctx, None);
        let (i, r) = after.last().copied().unwrap();
        assert_eq!((i, r.w, r.h), (Island::ShowDesktop, bar::H, bar::H));
        assert!((ctx.w - MARGIN - 1.0..=ctx.w - MARGIN).contains(&r.right()));
        assert_eq!(
            after.iter().find(|x| x.0 == Island::Pill).unwrap().1,
            before.iter().find(|x| x.0 == Island::Pill).unwrap().1,
            "the pill does not move when ShowDesktop is added"
        );
        // It gives way to a panel that needs its place.
        for (w, stays) in [(300.0, true), (1500.0, false)] {
            let v = islands(&st, &sh, &mut ctx, Some((Island::Pill, (w, 500.0))));
            assert_eq!(v.iter().any(|(i, _)| *i == Island::ShowDesktop), stays);
        }
    }
    #[test]
    fn a_full_bar_gives_up_widgets_before_apps() {
        let sh = shared();
        let mut st = screen(0.0, 0.0).1;
        // One that may stand apart from the row has a test of its own.
        st.cfg.bar.order = Island::ALL.iter().copied().filter(|i| *i != Island::ShowDesktop).collect();
        for w in [1920.0, 1366.0, 1080.0, 800.0] {
            let mut ctx = screen(w, 900.0).0;
            let v = islands(&st, &sh, &mut ctx, None);
            for must in [Island::Pill, Island::Status, Island::Apps] {
                assert!(v.iter().any(|i| i.0 == must), "{must:?} on {w}");
            }
            for pair in v.windows(2) {
                assert!(pair[0].1.right() + GAP <= pair[1].1.x + 1.0, "overlap on {w}: {pair:?}");
            }
            assert!(v.first().unwrap().1.x >= MARGIN && v.last().unwrap().1.right() <= w - MARGIN + 1.0, "out of bounds on {w}: {v:?}");
        }
    }
    #[test]
    fn panels_and_menus_stay_on_the_screen() {
        let (ctx, st) = screen(1366.0, 768.0);
        for x in [0.0, 700.0, 1366.0] {
            let r = above(&st, ctx, rect(x, 720.0, 40.0, 40.0), (400.0, 600.0), 10.0);
            assert!(r.x >= MARGIN && r.right() <= ctx.w - MARGIN && r.y >= MARGIN && r.bottom() < 720.0);
            let r = at(&st, ctx, x, 767.0, (200.0, 300.0));
            assert!(r.x >= MARGIN && r.right() <= ctx.w - MARGIN && r.bottom() <= ctx.h);
        }
    }
}
