//! Standalone draggable native window for Settings.
use crate::state::{Page, State, What};
use crate::surface::{Cx, Place, Surface};
use crate::ui::{Ctx, Spot};
use crate::views::settings;
use crate::win;
use smooth_compose::parts::Lens;
use smooth_compose::{Backdrop, Gfx, GlassStyle};
use smooth_core::{rect, Rect};
use smooth_motion::Motion;
use smooth_platform::util::Monitor;
use std::rc::Rc;
use std::time::Instant;
use windows::core::{Interface, Result};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::ContainerVisual;

pub struct SettingsWin {
    pub hwnd: isize,
    pub page: Page,
    pub scale: f32,
    pub ctx: Ctx,
    pub size: (f32, f32),
    gfx: Rc<Gfx>,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    style: GlassStyle,
    lens: Lens,
    pub surface: Surface,
}

impl Drop for SettingsWin {
    fn drop(&mut self) {
        win::destroy(self.hwnd);
    }
}

/// Whether `(x, y)` lies in the draggable window chrome (header strip or sidebar).
pub fn drag_region(x: f32, y: f32) -> bool {
    y <= 62.0 || x <= 216.0
}

fn metrics(st: &State, m: &Monitor) -> (f32, f32, f32, i32, i32) {
    let scale = m.scale * st.cfg.general.size.factor();
    let w = settings::W.min((m.w as f32 / scale - 24.0).max(320.0));
    let h = settings::H.min((m.h as f32 / scale - 90.0).max(240.0));
    let pw = (w * scale).round() as i32;
    let ph = (h * scale).round() as i32;
    (scale, w, h, pw, ph)
}

impl SettingsWin {
    pub fn new(gfx: &Rc<Gfx>, st: &State, m: &Monitor, page: Page, motion: Motion, solid: bool) -> Result<Self> {
        let (scale, w, h, pw, ph) = metrics(st, m);
        let x = m.x + (m.w - pw) / 2;
        let y = m.y + (m.h - ph) / 2 - (12.0 * scale).round() as i32;
        let title = format!("{} — {}", smooth_core::i18n::tr("Settings"), smooth_core::APP);
        let hwnd = win::settings_window(x, y, pw, ph, &title, st.pal.dark)?;
        let c = &gfx.compositor;
        let target = unsafe { c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(smooth_platform::util::hwnd(hwnd), false)? };
        let root = c.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let backdrop = if solid { Backdrop::Solid } else { Backdrop::Live };
        let style = GlassStyle::new(gfx, backdrop, scale, 0.0)?;
        let lens = Lens::new(gfx)?;
        let ctx = Ctx { apps: 0, monitor: m.id, w, h };
        let cx = Cx { gfx, st, motion, ctx, scale, lens: &lens };
        let surface = Surface::new(&cx, &style, (pw as f32, ph as f32), &What::Settings(page), rect(0.0, 0.0, w, h), (0.0, 0.0))?;
        root.Children()?.InsertAtTop(&surface.glass.root)?;
        surface.glass.show()?;
        Ok(SettingsWin { hwnd, page, scale, ctx, size: (w, h), gfx: gfx.clone(), _target: target, root, style, lens, surface })
    }

    pub fn local_point(&self, sx: i32, sy: i32) -> (f32, f32) {
        let (ox, oy) = win::window_origin(self.hwnd);
        ((sx - ox) as f32 / self.scale, (sy - oy) as f32 / self.scale)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Place> {
        self.surface.page.hit(x, y)
    }

    pub fn spot(&self, p: Place) -> Option<(&Spot, Rect)> {
        let s = self.surface.page.spot(p)?;
        let r = self.surface.page.place(p)?;
        Some((s, r))
    }

    pub fn in_drag_area(&self, x: f32, y: f32) -> bool {
        drag_region(x, y)
    }

    pub fn with<R>(&mut self, st: &State, motion: Motion, f: impl FnOnce(&Cx, &mut Surface) -> R) -> R {
        let cx = Cx { gfx: &self.gfx, st, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        f(&cx, &mut self.surface)
    }

    pub fn refresh(&mut self, st: &State, motion: Motion, dirty: u32) -> Result<()> {
        let page = self.page;
        let (w, h) = self.size;
        let cx = Cx { gfx: &self.gfx, st, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        self.surface.update(&cx, &What::Settings(page), rect(0.0, 0.0, w, h), dirty, None)
    }

    pub fn restyle(&mut self, st: &State, motion: Motion, solid: bool) -> Result<()> {
        win::set_dark(self.hwnd, st.pal.dark);
        let title = format!("{} — {}", smooth_core::i18n::tr("Settings"), smooth_core::APP);
        win::set_title(self.hwnd, &title);
        let backdrop = if solid { Backdrop::Solid } else { Backdrop::Live };
        self.style = GlassStyle::new(&self.gfx, backdrop, self.scale, 0.0)?;
        let cx = Cx { gfx: &self.gfx, st, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        self.surface.redo(&cx, &self.style)
    }

    pub fn rescale(&mut self, st: &State, m: &Monitor, motion: Motion, solid: bool) -> Result<()> {
        let (scale, w, h, pw, ph) = metrics(st, m);
        let (ox, oy) = win::window_origin(self.hwnd);
        let x = ox.clamp(m.x, (m.x + m.w - pw).max(m.x));
        let y = oy.clamp(m.y, (m.y + m.h - ph).max(m.y));
        win::resize_window(self.hwnd, x, y, pw, ph);
        self.scale = scale;
        self.size = (w, h);
        self.ctx = Ctx { apps: 0, monitor: m.id, w, h };
        let backdrop = if solid { Backdrop::Solid } else { Backdrop::Live };
        self.style = GlassStyle::new(&self.gfx, backdrop, self.scale, 0.0)?;
        self.lens = Lens::new(&self.gfx)?;
        let cx = Cx { gfx: &self.gfx, st, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let next = Surface::new(&cx, &self.style, (pw as f32, ph as f32), &What::Settings(self.page), rect(0.0, 0.0, w, h), (0.0, 0.0))?;
        next.glass.show()?;
        let old = std::mem::replace(&mut self.surface, next);
        let _ = self.root.Children().and_then(|c| c.Remove(&old.glass.root));
        self.root.Children()?.InsertAtTop(&self.surface.glass.root)?;
        Ok(())
    }

    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        self.surface.tick(now)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn drag_region_covers_header_and_sidebar_only() {
        assert!(super::drag_region(400.0, 20.0));
        assert!(super::drag_region(100.0, 300.0));
        assert!(!super::drag_region(400.0, 200.0));
        assert!(!super::drag_region(800.0, 500.0));
    }
}
