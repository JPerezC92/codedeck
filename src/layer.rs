//! Shows the bubble as a layer-shell surface on Umbriel, the way docks and
//! panels are shown.
//!
//! Umbriel frames every ordinary window with a border and a shadow that follow
//! the window's rectangle, and a client cannot decline them. A layer surface
//! gets neither, so only the circle is drawn. The compositor does not move
//! layer surfaces either, so dragging is done here through the margins.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::floating;

const NAMESPACE: &str = "codedeck-bubble";

/// Limited to Umbriel because `drag_to` relies on it: while a button is held,
/// Umbriel reports the pointer relative to where the surface was at the press.
/// Compositors that report it relative to where the surface is now would make
/// the bubble oscillate.
pub fn available() -> bool {
    floating::is_umbriel() && gtk::init().is_ok() && gtk4_layer_shell::is_supported()
}

/// Top left corner of the bubble inside one monitor.
#[derive(Clone)]
struct Spot {
    monitor: gdk::Monitor,
    x: i32,
    y: i32,
}

pub struct Placement {
    window: gtk::ApplicationWindow,
    size: i32,
    /// `None` until the first drag: the compositor picks the monitor and
    /// centers the bubble there.
    spot: RefCell<Option<Spot>>,
    /// Where the bubble was when the pointer pressed it.
    pressed_at: RefCell<Option<Spot>>,
    face: fn() -> gtk::Box,
    /// Shows the bubble on the other monitor while a drag crosses to it, since
    /// a layer surface is cut off at the edge of its own monitor.
    twin: RefCell<Option<Twin>>,
}

struct Twin {
    monitor: gdk::Monitor,
    window: gtk::Window,
}

impl Drop for Twin {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

impl Placement {
    /// Must run before the window is realized. `face` draws the bubble.
    pub fn new(window: &gtk::ApplicationWindow, size: i32, face: fn() -> gtk::Box) -> Rc<Self> {
        init(window);
        // The menu's filter needs the keyboard.
        window.set_keyboard_mode(KeyboardMode::OnDemand);

        let placement = Rc::new(Self {
            window: window.clone(),
            size,
            spot: RefCell::new(None),
            pressed_at: RefCell::new(None),
            face,
            twin: RefCell::new(None),
        });
        {
            let placement = Rc::downgrade(&placement);
            WidgetExt::display(window).monitors().connect_items_changed(move |_, _, _, _| {
                if let Some(placement) = placement.upgrade() {
                    placement.monitors_changed();
                }
            });
        }
        placement
    }

    fn spot(&self) -> Option<Spot> {
        if let Some(spot) = &*self.spot.borrow() {
            return Some(spot.clone());
        }
        let monitor = WidgetExt::display(&self.window).monitor_at_surface(&self.window.surface()?)?;
        let area = monitor.geometry();
        Some(Spot {
            x: (area.width() - self.size) / 2,
            y: (area.height() - self.size) / 2,
            monitor,
        })
    }

    pub fn press(&self) {
        self.pressed_at.replace(self.spot());
    }

    /// Asks for the keyboard when no click on the bubble brought it, as after
    /// the folder dialog closes. Umbriel grants it only to an exclusive
    /// surface, so the mode goes back as soon as it arrives: an exclusive menu
    /// would never lose focus and so never close on an outside click.
    pub fn take_keyboard(&self) {
        if self.window.is_active() {
            return;
        }
        let handler = Rc::new(Cell::new(None));
        let id = self.window.connect_is_active_notify({
            let handler = handler.clone();
            move |window| {
                if window.is_active() {
                    window.set_keyboard_mode(KeyboardMode::OnDemand);
                    if let Some(id) = handler.take() {
                        window.disconnect(id);
                    }
                }
            }
        });
        handler.set(Some(id));
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
    }

    /// `dx` and `dy` are the pointer's travel since the press.
    pub fn drag_to(&self, dx: f64, dy: f64) {
        let Some(start) = self.pressed_at.borrow().clone() else {
            return;
        };
        let spot = Spot {
            x: start.x + dx.round() as i32,
            y: start.y + dy.round() as i32,
            monitor: start.monitor,
        };
        self.show_twin(&spot);
        self.put(spot);
    }

    fn show_twin(&self, spot: &Spot) {
        let home = spot.monitor.geometry();
        let bubble =
            gdk::Rectangle::new(home.x() + spot.x, home.y() + spot.y, self.size, self.size);
        let crossed = self
            .monitors()
            .into_iter()
            .find(|m| *m != spot.monitor && m.geometry().intersect(&bubble).is_some());
        let mut twin = self.twin.borrow_mut();
        let Some(monitor) = crossed else {
            *twin = None;
            return;
        };
        if twin.as_ref().is_none_or(|twin| twin.monitor != monitor) {
            let window = gtk::Window::builder()
                .resizable(false)
                .default_width(self.size)
                .default_height(self.size)
                .child(&(self.face)())
                .css_classes(self.window.css_classes())
                .build();
            init(&window);
            window.set_monitor(Some(&monitor));
            *twin = Some(Twin { monitor: monitor.clone(), window });
        }
        if let Some(twin) = &*twin {
            let area = monitor.geometry();
            place(&twin.window, bubble.x() - area.x(), bubble.y() - area.y());
            twin.window.present();
        }
    }

    /// Hands a dropped bubble to the monitor under it and brings it fully
    /// inside. `settled` runs once the bubble's surface is where it landed.
    pub fn settle(self: &Rc<Self>, settled: impl FnOnce() + 'static) {
        let Some(landed) = self.landed() else {
            settled();
            return;
        };
        let stays = matches!(&*self.spot.borrow(), Some(spot) if spot.monitor == landed.monitor);
        if stays {
            self.put(landed);
            self.twin.replace(None);
            settled();
            return;
        }
        // Changing the monitor destroys the surface and maps a new one, which
        // GTK does not survive cleanly while it still delivers the release.
        let placement = self.clone();
        glib::idle_add_local_once(move || {
            placement.change_monitor(landed);
            let Some(surface) = placement.window.surface() else {
                settled();
                return;
            };
            // The twin covers the gap until the new surface is on screen.
            let placement = placement.clone();
            let settled = Cell::new(Some(settled));
            let handler = Rc::new(Cell::new(None));
            let id = surface.connect_enter_monitor({
                let handler = handler.clone();
                move |surface, _| {
                    placement.twin.replace(None);
                    if let Some(settled) = settled.take() {
                        settled();
                    }
                    if let Some(id) = handler.take() {
                        surface.disconnect(id);
                    }
                }
            });
            handler.set(Some(id));
        });
    }

    fn landed(&self) -> Option<Spot> {
        let spot = self.spot.borrow().clone()?;
        let monitors = self.monitors();
        let areas: Vec<gdk::Rectangle> = monitors.iter().map(|m| m.geometry()).collect();
        let home = spot.monitor.geometry();
        let (index, x, y) = landing(&areas, self.size, home.x() + spot.x, home.y() + spot.y)?;
        Some(Spot { monitor: monitors[index].clone(), x, y })
    }

    /// Until a monitor is set, gtk4-layer-shell maps the surface again on any
    /// monitor the compositor likes, so a placed bubble is pinned to its own.
    fn monitors_changed(&self) {
        if let Some(landed) = self.landed() {
            self.change_monitor(landed);
        }
    }

    fn change_monitor(&self, spot: Spot) {
        let monitor = spot.monitor.clone();
        // Margins first: the new surface then appears in its final place.
        self.put(spot);
        self.window.set_monitor(Some(&monitor));
    }

    fn put(&self, spot: Spot) {
        place(&self.window, spot.x, spot.y);
        self.spot.replace(Some(spot));
    }

    fn monitors(&self) -> Vec<gdk::Monitor> {
        WidgetExt::display(&self.window)
            .monitors()
            .iter::<gdk::Monitor>()
            .flatten()
            .collect()
    }

    /// Height of the bubble's center in its monitor, from 0.0 (top) to 1.0.
    pub fn center_y(&self) -> Option<f64> {
        let spot = self.spot()?;
        let height = spot.monitor.geometry().height();
        Some(f64::from(spot.y + self.size / 2) / f64::from(height.max(1)))
    }
}

fn init(window: &impl IsA<gtk::Window>) {
    window.init_layer_shell();
    window.set_namespace(Some(NAMESPACE));
    window.set_layer(Layer::Top);
    // Margins then count from the monitor's edge, not from the bar's.
    window.set_exclusive_zone(-1);
}

fn place(window: &impl IsA<gtk::Window>, x: i32, y: i32) {
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Top, true);
    window.set_margin(Edge::Left, x);
    window.set_margin(Edge::Top, y);
}

/// Monitor that takes a bubble left with its top left corner at `(x, y)` in
/// the desktop, and the corner inside that monitor. The nearest monitor to the
/// bubble's center wins, since monitors of different heights leave gaps.
fn landing(areas: &[gdk::Rectangle], size: i32, x: i32, y: i32) -> Option<(usize, i32, i32)> {
    let gap = |value: i32, start: i32, length: i32| {
        i64::from((start - value).max(value - (start + length - 1)).max(0))
    };
    let (center_x, center_y) = (x + size / 2, y + size / 2);
    let (index, area) = areas.iter().enumerate().min_by_key(|(_, area)| {
        let dx = gap(center_x, area.x(), area.width());
        let dy = gap(center_y, area.y(), area.height());
        dx * dx + dy * dy
    })?;
    Some((
        index,
        (x - area.x()).clamp(0, (area.width() - size).max(0)),
        (y - area.y()).clamp(0, (area.height() - size).max(0)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // From the ask to keep dragging the bubble working once the compositor no
    // longer moves it: a 1920x1080 monitor left of a 3440x1440 one.
    #[test]
    fn a_dropped_bubble_lands_whole_on_the_nearest_monitor() {
        let areas = [
            gdk::Rectangle::new(0, 0, 1920, 1080),
            gdk::Rectangle::new(1920, 0, 3440, 1440),
        ];
        let land = |x, y| landing(&areas, 60, x, y);
        assert_eq!(land(500, 300), Some((0, 500, 300)));
        assert_eq!(land(2500, 1300), Some((1, 580, 1300)));
        // Across the shared edge, the half that holds the center decides.
        assert_eq!(land(1880, 200), Some((0, 1860, 200)));
        assert_eq!(land(1900, 200), Some((1, 0, 200)));
        // Past the outer corner.
        assert_eq!(land(5340, 1420), Some((1, 3380, 1380)));
        // In the gap below the shorter monitor.
        assert_eq!(land(500, 1200), Some((0, 500, 1020)));
        assert_eq!(landing(&[], 60, 0, 0), None);
    }
}
