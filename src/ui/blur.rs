//! Real blur behind the glass notch (plan.md 11.9): `ext_background_effect_v1`,
//! which cosmic-comp offers, sent on GTK's own Wayland connection for the
//! notch's surface. The blur region follows the pill; rounded corners are
//! approximated with thin strips. Without the protocol, `Blur::new` returns
//! `None` and the glass fill is simply more opaque.

use gtk::prelude::*;
use gdk_wayland::prelude::*;
use wayland_client::protocol::{wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

/// A pill in surface coordinates: x, y, width, height, bottom radius, top radius.
pub type Pill = (i32, i32, i32, i32, i32, i32);

pub struct Blur {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    compositor: WlCompositor,
    effect: ExtBackgroundEffectSurfaceV1,
    last: Option<Option<Pill>>,
}

#[derive(Default)]
struct State {
    manager: Option<(u32, u32)>,
    blur: bool,
}

impl Blur {
    /// Sets up blur for `window`'s surface (it must be realized).
    pub fn new(window: &gtk::Window) -> Option<Blur> {
        let surface = window.surface()?.downcast::<gdk_wayland::WaylandSurface>().ok()?;
        let display = surface.display().downcast::<gdk_wayland::WaylandDisplay>().ok()?;
        let wl_surface = surface.wl_surface()?;
        let compositor = display.wl_compositor()?;
        let wl_display = display.wl_display()?;
        let conn = Connection::from_backend(wl_display.backend().upgrade()?);
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let registry = wl_display.get_registry(&qh, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).ok()?;
        let (name, version) = state.manager?;
        let manager: ExtBackgroundEffectManagerV1 = registry.bind(name, version.min(1), &qh, ());
        queue.roundtrip(&mut state).ok()?; // capabilities
        if !state.blur {
            manager.destroy();
            return None;
        }
        let effect = manager.get_background_effect(&wl_surface, &qh, ());
        Some(Blur { conn, queue, state, compositor, effect, last: None })
    }

    /// Blurs behind `pill` (None: nothing). Takes effect with GTK's next commit.
    pub fn set(&mut self, pill: Option<Pill>) {
        if self.last == Some(pill) {
            return;
        }
        self.last = Some(pill);
        let qh = self.queue.handle();
        match pill {
            None => self.effect.set_blur_region(None),
            Some(p) => {
                let region = self.compositor.create_region(&qh, ());
                for (x, y, w, h) in strips(p) {
                    region.add(x, y, w, h);
                }
                self.effect.set_blur_region(Some(&region));
                region.destroy();
            }
        }
        let _ = self.queue.dispatch_pending(&mut self.state);
        let _ = self.conn.flush();
    }
}

/// Rectangles covering a pill with rounded corners, top and bottom.
fn strips((x, y, w, h, br, tr): Pill) -> Vec<(i32, i32, i32, i32)> {
    let mut out = Vec::new();
    let br = br.clamp(0, (w / 2).min(h / 2));
    let tr = tr.clamp(0, (w / 2).min(h / 2));
    let inset = |r: i32, d: i32| -> i32 {
        // How far the curve is from the side, d px in from the straight part.
        let r = r as f32;
        let d = d as f32 + 0.5;
        (r - (r * r - (r - d).powi(2)).max(0.0).sqrt()).round() as i32
    };
    const STEP: i32 = 2;
    let mut row = 0;
    while row < tr {
        let i = inset(tr, row);
        out.push((x + i, y + row, w - 2 * i, STEP.min(tr - row)));
        row += STEP;
    }
    let mid = h - tr - br;
    if mid > 0 {
        out.push((x, y + tr, w, mid));
    }
    let mut row = 0;
    while row < br {
        let i = inset(br, br - 1 - row);
        let hh = STEP.min(br - row);
        out.push((x + i, y + h - br + row, w - 2 * i, hh));
        row += STEP;
    }
    out
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(s: &mut Self, _: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev
            && interface == ExtBackgroundEffectManagerV1::interface().name
        {
            s.manager = Some((name, version));
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for State {
    fn event(s: &mut Self, _: &ExtBackgroundEffectManagerV1, ev: ext_background_effect_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = ev {
            s.blur = flags.into_result().is_ok_and(|f| f.contains(ext_background_effect_manager_v1::Capability::Blur));
        }
    }
}

wayland_client::delegate_noop!(State: ignore ExtBackgroundEffectSurfaceV1);
wayland_client::delegate_noop!(State: ignore WlRegion);
wayland_client::delegate_noop!(State: ignore WlCompositor);

use wayland_client::Proxy;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_cover_the_pill_without_spilling() {
        let s = strips((10, 0, 200, 100, 24, 0));
        let area: i32 = s.iter().map(|r| r.2 * r.3).sum();
        assert!(area < 200 * 100 && area > 200 * 100 - 24 * 24);
        assert!(s.iter().all(|&(x, y, w, h)| x >= 10 && x + w <= 210 && y >= 0 && y + h <= 100));
        // The bottom row is the narrowest.
        let last = s.last().unwrap();
        assert!(last.2 < 200 - 24);
    }
}
