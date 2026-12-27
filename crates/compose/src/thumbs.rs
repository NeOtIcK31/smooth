//! Live pictures of other windows, drawn by the window manager on top of everything else in ours.
use smooth_motion::Spring;
use smooth_shapes::{rect, Rect};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::*;
use windows_numerics::Matrix3x2;

type Shared = unsafe extern "system" fn(HWND, HWND, u32, *const DWM_THUMBNAIL_PROPERTIES, *mut c_void, *mut *mut c_void, *mut isize) -> HRESULT;

/// Not in the documentation, but what the system's own window switcher is made of. Without it
/// the pictures still work, only their corners are square.
fn shared() -> Option<Shared> {
    unsafe {
        let f = GetProcAddress(GetModuleHandleW(w!("dwmapi.dll")).ok()?, PCSTR(147 as _))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Shared>(f))
    }
}

struct Tree {
    dev: IDCompositionDesktopDevice,
    host: IDCompositionVisual2,
    _target: IDCompositionTarget,
}

impl Tree {
    fn new(win: HWND) -> Option<Tree> {
        unsafe {
            (|| -> Result<Tree> {
                let dev: IDCompositionDesktopDevice = DCompositionCreateDevice2(None)?;
                let _target = dev.CreateTargetForHwnd(win, true)?;
                let host = dev.CreateVisual()?;
                _target.SetRoot(&host)?;
                Ok(Tree { dev, host, _target })
            })()
            .ok()
        }
    }
    fn valid(&self) -> bool {
        unsafe {
            match self.dev.cast::<IDCompositionDevice>() {
                Ok(d) => d.CheckDeviceState().is_ok_and(|ok| ok.as_bool()),
                Err(_) => true,
            }
        }
    }
}

pub struct Thumbs {
    win: HWND,
    tree: Option<Tree>,
    shown: Vec<Pic>,
    flights: Vec<WinFlight>,
    /// The last list applied on the current tree, including windows DWM refused to register.
    wanted: Vec<(isize, Rect)>,
}

struct WinFlight {
    source: isize,
    id: isize,
    page: IDCompositionVisual2,
    until: Instant,
}

struct Pic {
    source: isize,
    /// The place it was given, and the part of it that it fills.
    at: Rect,
    fills: Rect,
    k: f32,
    id: isize,
    /// Only with rounded corners.
    page: Option<IDCompositionVisual2>,
}

#[derive(Debug, PartialEq)]
enum Recovery {
    /// Committed cleanly, or nothing needed DirectComposition.
    Done,
    /// Device failed on first try: drop it, build a fresh one, and try rounded thumbnails again.
    Rebuild,
    /// Still failing after a rebuild: drop it and fall back to plain DWM thumbnails.
    Plain,
}

fn after_commit(ok: bool, rebuilt: bool) -> Recovery {
    if ok {
        Recovery::Done
    } else if !rebuilt {
        Recovery::Rebuild
    } else {
        Recovery::Plain
    }
}

fn settled(tree_valid: bool, wanted: &[(isize, Rect)], list: &[(isize, Rect)]) -> bool {
    tree_valid && wanted == list
}

impl Thumbs {
    pub fn new(win: isize) -> Thumbs {
        Thumbs { win: HWND(win as _), tree: None, shown: vec![], flights: vec![], wanted: vec![] }
    }
    /// Whether the composition device, if created, is still valid.
    pub fn healthy(&self) -> bool {
        self.tree.as_ref().is_none_or(Tree::valid)
    }
    fn tree(&mut self) -> Option<&Tree> {
        if !self.healthy() {
            self.tree = None;
        }
        if self.tree.is_none() {
            self.tree = Tree::new(self.win);
        }
        self.tree.as_ref()
    }
    /// Whether this exact list has already been applied on a healthy device.
    pub fn shows(&self, list: &[(isize, Rect)]) -> bool {
        settled(self.healthy(), &self.wanted, list)
    }
    /// Drop the composition device so the next preview builds a fresh one after a display or DWM reset.
    pub fn recover(&mut self) {
        self.clear();
        self.clear_flights();
        self.tree = None;
    }
    pub fn has_flights(&self) -> bool {
        !self.flights.is_empty()
    }
    /// Remove any active window minimize/restore flights immediately.
    pub fn clear_flights(&mut self) {
        if self.flights.is_empty() {
            return;
        }
        for f in std::mem::take(&mut self.flights) {
            unsafe {
                let _ = DwmUnregisterThumbnail(f.id);
                if let Some(t) = &self.tree {
                    let _ = t.host.RemoveVisual(&f.page);
                }
            }
        }
        if let Some(t) = &self.tree {
            if !t.valid() || unsafe { t.dev.Commit() }.is_err() {
                self.tree = None;
            }
        }
    }
    /// Remove any active window flight for `src` immediately (e.g. atomic hand-off on restore end).
    pub fn remove_flight(&mut self, src: isize) -> bool {
        let Some(idx) = self.flights.iter().position(|f| f.source == src) else {
            return false;
        };
        let f = self.flights.remove(idx);
        unsafe {
            let _ = DwmUnregisterThumbnail(f.id);
            if let Some(t) = &self.tree {
                let _ = t.host.RemoveVisual(&f.page);
            }
        }
        if let Some(t) = &self.tree {
            if !t.valid() || unsafe { t.dev.Commit() }.is_err() {
                self.tree = None;
            }
        }
        true
    }
    /// Remove finished window flights and return the next deadline, if any.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if self.flights.is_empty() {
            return None;
        }
        let before = self.flights.len();
        let mut i = 0;
        while i < self.flights.len() {
            if now >= self.flights[i].until {
                let f = self.flights.remove(i);
                unsafe {
                    let _ = DwmUnregisterThumbnail(f.id);
                    if let Some(t) = &self.tree {
                        let _ = t.host.RemoveVisual(&f.page);
                    }
                }
            } else {
                i += 1;
            }
        }
        if self.flights.len() != before {
            if let Some(t) = &self.tree {
                if !t.valid() || unsafe { t.dev.Commit() }.is_err() {
                    self.tree = None;
                }
            }
        }
        self.flights.iter().map(|f| f.until).min()
    }
    /// Animate a live DWM thumbnail of `src` along a Smooth spring between `window` and `icon`
    /// (coordinates are physical pixels relative to our overlay window).
    #[allow(clippy::too_many_arguments)]
    pub fn fly(&mut self, src: isize, window: Rect, maximized: bool, icon: Rect, minimize: bool, spring: Spring, settle: Duration, duration: Duration, reveal: Duration, radius: f32) -> Option<Instant> {
        if duration.is_zero() || window.w <= 1.0 || window.h <= 1.0 {
            return None;
        }
        if !self.healthy() {
            self.recover();
        }
        // Replace any in-flight animation for the same window.
        let mut removed = false;
        let mut i = 0;
        while i < self.flights.len() {
            if self.flights[i].source == src {
                let f = self.flights.remove(i);
                unsafe {
                    let _ = DwmUnregisterThumbnail(f.id);
                    if let Some(t) = &self.tree {
                        let _ = t.host.RemoveVisual(&f.page);
                    }
                }
                removed = true;
            } else {
                i += 1;
            }
        }
        while self.flights.len() >= 8 {
            let f = self.flights.remove(0);
            unsafe {
                let _ = DwmUnregisterThumbnail(f.id);
                if let Some(t) = &self.tree {
                    let _ = t.host.RemoveVisual(&f.page);
                }
            }
            removed = true;
        }

        let win = self.win;
        let source = HWND(src as _);
        let shared_fn = shared()?;
        let size = unsafe {
            let plain = DwmRegisterThumbnail(win, source).ok()?;
            let sz = DwmQueryThumbnailSourceSize(plain).unwrap_or_default();
            let _ = DwmUnregisterThumbnail(plain);
            sz
        };
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        let src_rc = source_crop((size.cx, size.cy), window, maximized);
        let (vis_w, vis_h) = ((src_rc.right - src_rc.left) as f32, (src_rc.bottom - src_rc.top) as f32);
        let k_small = (icon.w / vis_w).min(icon.h / vis_h).max(0.01);
        let small = icon.center(vis_w * k_small, vis_h * k_small);
        let (from, to) = if minimize { (window, small) } else { (small, window) };

        let _ = self.tree()?;
        let t = self.tree.as_ref()?;
        let dest = RECT { left: 0, top: 0, right: vis_w as i32, bottom: vis_h as i32 };
        const ENABLE_3D: u32 = 0x400_0000;
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | ENABLE_3D,
            rcDestination: dest,
            rcSource: src_rc,
            opacity: 255,
            fVisible: true.into(),
            ..Default::default()
        };
        let (mut raw_v, mut id) = (std::ptr::null_mut(), 0isize);
        let created = unsafe { shared_fn(win, source, 2, &props, t.dev.as_raw(), &mut raw_v, &mut id) };
        if created.is_err() || raw_v.is_null() {
            return None;
        }
        let v_unk = unsafe { IUnknown::from_raw(raw_v) };
        let built = (|| -> Result<IDCompositionVisual2> {
            unsafe {
                let v: IDCompositionVisual2 = v_unk.cast()?;
                let page = t.dev.CreateVisual()?;
                let clip = t.dev.CreateRectangleClip()?;
                clip.SetLeft2(0.0)?;
                clip.SetTop2(0.0)?;
                clip.SetRight2(vis_w)?;
                clip.SetBottom2(vis_h)?;
                let q = if maximized { 0.0 } else { radius };
                clip.SetTopLeftRadiusX2(q)?;
                clip.SetTopLeftRadiusY2(q)?;
                clip.SetTopRightRadiusX2(q)?;
                clip.SetTopRightRadiusY2(q)?;
                clip.SetBottomLeftRadiusX2(q)?;
                clip.SetBottomLeftRadiusY2(q)?;
                clip.SetBottomRightRadiusX2(q)?;
                clip.SetBottomRightRadiusY2(q)?;
                page.SetClip(&clip)?;

                let move_dur = settle.min(duration);
                let scale = t.dev.CreateScaleTransform()?;
                let sx = spring_anim(&t.dev, from.w / vis_w, to.w / vis_w, spring, move_dur)?;
                let sy = spring_anim(&t.dev, from.h / vis_h, to.h / vis_h, spring, move_dur)?;
                scale.SetScaleX(&sx)?;
                scale.SetScaleY(&sy)?;

                let translate = t.dev.CreateTranslateTransform()?;
                let tx = spring_anim(&t.dev, from.x, to.x, spring, move_dur)?;
                let ty = spring_anim(&t.dev, from.y, to.y, spring, move_dur)?;
                translate.SetOffsetX(&tx)?;
                translate.SetOffsetY(&ty)?;

                let arr: [Option<IDCompositionTransform>; 2] = [Some(scale.cast()?), Some(translate.cast()?)];
                let group = t.dev.CreateTransformGroup(&arr)?;
                page.SetTransform(&group)?;

                let effect = t.dev.CreateEffectGroup()?;
                let op = opacity_anim(&t.dev, minimize, duration, reveal)?;
                effect.SetOpacity(&op)?;
                page.SetEffect(&effect)?;

                page.AddVisual(&v, false, None)?;
                t.host.AddVisual(&page, true, None)?;
                t.dev.Commit()?;
                Ok(page)
            }
        })();
        match built {
            Ok(page) => {
                let until = Instant::now() + duration + Duration::from_millis(24);
                self.flights.push(WinFlight { source: src, id, page, until });
                Some(until)
            }
            Err(_) => {
                unsafe {
                    let _ = DwmUnregisterThumbnail(id);
                }
                if removed {
                    let _ = unsafe { t.dev.Commit() };
                }
                None
            }
        }
    }
    /// Show exactly these windows at these places, in pixels of our window. Each is fitted inside its place.
    pub fn show(&mut self, list: &[(isize, Rect)], radius: f32) {
        if !self.healthy() {
            self.recover();
        }
        if self.wanted == list {
            return;
        }
        self.apply(list, radius, true);
        let mut rebuilt = false;
        loop {
            let ok = self.tree.as_ref().is_none_or(|t| unsafe { t.dev.Commit() }.is_ok());
            match after_commit(ok, rebuilt) {
                Recovery::Done => break,
                Recovery::Rebuild => {
                    rebuilt = true;
                    self.recover();
                    self.apply(list, radius, true);
                }
                Recovery::Plain => {
                    self.recover();
                    self.apply(list, radius, false);
                    break;
                }
            }
        }
        self.wanted.clear();
        self.wanted.extend_from_slice(list);
    }
    fn apply(&mut self, list: &[(isize, Rect)], radius: f32, rounded: bool) {
        let mut old = std::mem::take(&mut self.shown);
        for (source, at) in list {
            // Starting over makes it blink, so one that has only moved is moved. Rounding to whole
            // pixels may have changed its size by one.
            let same = |p: &Pic| p.source == *source && (p.at.w - at.w).abs() < 1.5 && (p.at.h - at.h).abs() < 1.5;
            let pic = match old.iter().position(same) {
                Some(i) => Some(old.remove(i).moved(*at)),
                None => self.add(*source, *at, radius, rounded),
            };
            self.shown.extend(pic);
        }
        for p in old {
            self.drop_pic(p);
        }
    }
    /// Whether any of these windows is on show.
    pub fn any(&self, list: &[(isize, Rect)]) -> bool {
        self.shown.iter().any(|p| list.iter().any(|l| l.0 == p.source))
    }
    pub fn clear(&mut self) {
        self.wanted.clear();
        if self.shown.is_empty() {
            if !self.healthy() {
                self.tree = None;
            }
            return;
        }
        for p in std::mem::take(&mut self.shown) {
            self.drop_pic(p);
        }
        if let Some(t) = &self.tree {
            if !t.valid() || unsafe { t.dev.Commit() }.is_err() {
                self.tree = None;
            }
        }
    }
    fn drop_pic(&self, p: Pic) {
        unsafe {
            let _ = DwmUnregisterThumbnail(p.id);
            if let (Some(v), Some(t)) = (p.page, &self.tree) {
                let _ = t.host.RemoveVisual(&v);
            }
        }
    }
    fn add(&mut self, src: isize, at: Rect, radius: f32, rounded: bool) -> Option<Pic> {
        let win = self.win;
        let source = HWND(src as _);
        unsafe {
            let plain = DwmRegisterThumbnail(win, source).ok()?;
            let size = DwmQueryThumbnailSourceSize(plain).unwrap_or_default();
            if size.cx <= 0 || size.cy <= 0 {
                let _ = DwmUnregisterThumbnail(plain);
                return None;
            }
            let (w, h) = (size.cx as f32, size.cy as f32);
            let k = (at.w / w).min(at.h / h).min(1.0);
            let q = at.center((w * k).round(), (h * k).round());
            let q = rect(q.x.round(), q.y.round(), q.w, q.h);
            let whole = RECT { left: 0, top: 0, right: size.cx, bottom: size.cy };
            if rounded {
                if let (Some(f), Some(t)) = (shared(), self.tree()) {
                    const ENABLE_3D: u32 = 0x400_0000;
                    let p = DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | ENABLE_3D,
                        rcDestination: whole,
                        rcSource: whole,
                        opacity: 255,
                        fVisible: true.into(),
                        ..Default::default()
                    };
                    let (mut v, mut id) = (std::ptr::null_mut(), 0isize);
                    if f(win, source, 2, &p, t.dev.as_raw(), &mut v, &mut id).is_ok() && !v.is_null() {
                        let v = IUnknown::from_raw(v);
                        if let Ok(page) = place(t, &v, q, k, (w, h), radius) {
                            let _ = DwmUnregisterThumbnail(plain);
                            return Some(Pic { source: src, at, fills: q, k, id, page: Some(page) });
                        }
                        let _ = DwmUnregisterThumbnail(id);
                    }
                }
            }
            let p = Pic { source: src, at, fills: q, k, id: plain, page: None };
            p.put();
            Some(p)
        }
    }
}

impl Pic {
    fn moved(mut self, at: Rect) -> Pic {
        self.fills = self.fills.offset(at.x - self.at.x, at.y - self.at.y);
        self.at = at;
        self.put();
        self
    }
    fn put(&self) {
        let q = self.fills;
        unsafe {
            let _ = match &self.page {
                Some(v) => v.SetTransform2(&Matrix3x2 { M11: self.k, M12: 0.0, M21: 0.0, M22: self.k, M31: q.x, M32: q.y }),
                None => {
                    let to = RECT { left: q.x as i32, top: q.y as i32, right: q.right() as i32, bottom: q.bottom() as i32 };
                    let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION, rcDestination: to, fVisible: true.into(), ..Default::default() };
                    DwmUpdateThumbnailProperties(self.id, &p)
                }
            };
        }
    }
}

fn place(t: &Tree, v: &IUnknown, at: Rect, k: f32, size: (f32, f32), radius: f32) -> Result<IDCompositionVisual2> {
    unsafe {
        let v: IDCompositionVisual2 = v.cast()?;
        let clip = t.dev.CreateRectangleClip()?;
        clip.SetLeft2(0.0)?;
        clip.SetTop2(0.0)?;
        clip.SetRight2(size.0)?;
        clip.SetBottom2(size.1)?;
        let q = radius / k;
        clip.SetTopLeftRadiusX2(q)?;
        clip.SetTopLeftRadiusY2(q)?;
        clip.SetTopRightRadiusX2(q)?;
        clip.SetTopRightRadiusY2(q)?;
        clip.SetBottomLeftRadiusX2(q)?;
        clip.SetBottomLeftRadiusY2(q)?;
        clip.SetBottomRightRadiusX2(q)?;
        clip.SetBottomRightRadiusY2(q)?;
        let page = t.dev.CreateVisual()?;
        page.SetTransform2(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: at.x, M32: at.y })?;
        page.SetClip(&clip)?;
        page.AddVisual(&v, false, None)?;
        t.host.AddVisual(&page, false, None)?;
        Ok(page)
    }
}

fn source_crop(src: (i32, i32), target: Rect, maximized: bool) -> RECT {
    let ex_w = (src.0 as f32 - target.w).round() as i32;
    let ex_h = (src.1 as f32 - target.h).round() as i32;
    if (1..=32).contains(&ex_w) || (1..=32).contains(&ex_h) {
        let dx = (ex_w.max(0) / 2).min(16);
        let (top, bottom) = if maximized {
            let t = (ex_h.max(0) / 2).min(16);
            (t, ex_h.max(0).min(32) - t)
        } else {
            (0, ex_h.max(0).min(24))
        };
        RECT { left: dx, top, right: (src.0 - dx).max(dx + 1), bottom: (src.1 - bottom).max(top + 1) }
    } else {
        RECT { left: 0, top: 0, right: src.0, bottom: src.1 }
    }
}

fn hermite_coeffs(y0: f32, v0: f32, y1: f32, v1: f32, h: f32) -> (f32, f32, f32, f32) {
    let c0 = y0;
    let c1 = v0;
    let c2 = (3.0 * (y1 - y0) / h - 2.0 * v0 - v1) / h;
    let c3 = (2.0 * (y0 - y1) / h + v0 + v1) / (h * h);
    (c0, c1, c2, c3)
}

fn spring_anim(dev: &IDCompositionDesktopDevice, from: f32, to: f32, spring: Spring, duration: Duration) -> Result<IDCompositionAnimation> {
    let anim = unsafe { dev.CreateAnimation()? };
    let dur = duration.as_secs_f32().max(0.01);
    const SEGMENTS: usize = 16;
    let h = dur / SEGMENTS as f32;
    let (mut y0, mut v0) = spring.sample(from, 0.0, to, 0.0);
    for i in 0..SEGMENTS {
        let t0 = i as f32 * h;
        let t1 = (i + 1) as f32 * h;
        let (y1, v1) = spring.sample(from, 0.0, to, t1);
        let (c0, c1, c2, c3) = hermite_coeffs(y0, v0, y1, v1, h);
        unsafe { anim.AddCubic(t0 as f64, c0, c1, c2, c3)? };
        y0 = y1;
        v0 = v1;
    }
    unsafe { anim.End(dur as f64, to)? };
    Ok(anim)
}

fn opacity_anim(dev: &IDCompositionDesktopDevice, minimize: bool, duration: Duration, _reveal: Duration) -> Result<IDCompositionAnimation> {
    let anim = unsafe { dev.CreateAnimation()? };
    let dur = duration.as_secs_f32().max(0.05);
    unsafe {
        if minimize {
            let fade_start = dur * 0.42;
            let h = dur - fade_start;
            anim.AddCubic(0.0, 1.0, 0.0, 0.0, 0.0)?;
            let (c0, c1, c2, c3) = hermite_coeffs(1.0, 0.0, 0.0, 0.0, h);
            anim.AddCubic(fade_start as f64, c0, c1, c2, c3)?;
        } else {
            let rise = 0.040f32.min(dur * 0.2);
            let (r0, r1, r2, r3) = hermite_coeffs(0.0, 0.0, 1.0, 0.0, rise);
            anim.AddCubic(0.0, r0, r1, r2, r3)?;
            anim.AddCubic(rise as f64, 1.0, 0.0, 0.0, 0.0)?;
            anim.End(dur as f64, 1.0)?;
            return Ok(anim);
        }
        anim.End(dur as f64, 0.0)?;
    }
    Ok(anim)
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.clear();
        self.clear_flights();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_failure_rebuilds_once_then_falls_back_to_plain() {
        assert_eq!(after_commit(true, false), Recovery::Done);
        assert_eq!(after_commit(true, true), Recovery::Done);
        assert_eq!(after_commit(false, false), Recovery::Rebuild);
        assert_eq!(after_commit(false, true), Recovery::Plain);
    }

    #[test]
    fn settled_list_requires_a_healthy_device_and_matching_targets() {
        let a = [(1, rect(0.0, 0.0, 100.0, 60.0))];
        let b = [(2, rect(0.0, 0.0, 100.0, 60.0))];
        assert!(settled(true, &a, &a));
        assert!(!settled(false, &a, &a), "a lost device must rebuild even for the same list");
        assert!(!settled(true, &a, &b));
        assert!(!settled(true, &[], &a));
    }

    #[test]
    fn hermite_coeffs_match_endpoints_and_tangents() {
        let (y0, v0, y1, v1, h) = (12.0, -3.5, 48.0, 2.0, 0.25);
        let (c0, c1, c2, c3) = hermite_coeffs(y0, v0, y1, v1, h);
        let p = |t: f32| c0 + c1 * t + c2 * t * t + c3 * t * t * t;
        let dp = |t: f32| c1 + 2.0 * c2 * t + 3.0 * c3 * t * t;
        assert!((p(0.0) - y0).abs() < 1e-4);
        assert!((p(h) - y1).abs() < 1e-4);
        assert!((dp(0.0) - v0).abs() < 1e-4);
        assert!((dp(h) - v1).abs() < 1e-4);
    }

    #[test]
    fn source_crop_strips_invisible_win11_borders() {
        let max_rc = source_crop((1936, 1042), rect(0.0, 54.0, 1920.0, 1026.0), true);
        assert_eq!((max_rc.left, max_rc.top, max_rc.right, max_rc.bottom), (8, 8, 1928, 1034));

        let norm_rc = source_crop((1214, 807), rect(100.0, 100.0, 1200.0, 800.0), false);
        assert_eq!((norm_rc.left, norm_rc.top, norm_rc.right, norm_rc.bottom), (7, 0, 1207, 800));

        let exact_rc = source_crop((1920, 1026), rect(0.0, 54.0, 1920.0, 1026.0), true);
        assert_eq!((exact_rc.left, exact_rc.top, exact_rc.right, exact_rc.bottom), (0, 0, 1920, 1026));
    }
}
