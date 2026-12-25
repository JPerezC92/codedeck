//! The bubble: a small borderless GTK window that idles semi-transparent,
//! recovers its color under the pointer, can be dragged and opens a project
//! menu (open in VS Code, copy path) when clicked.
//!
//! On Umbriel it is a layer surface, which the compositor does not frame (see
//! `layer`). Elsewhere it is an ordinary window, so the compositor moves it.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::cli::{build_listing, ProjectInfo};
use crate::floating;
use crate::layer::{self, Placement};

const BUBBLE_APP_ID: &str = "io.github.jperez.CodeDeck.Bubble";
const SIZE: i32 = 60;
const IDLE_OPACITY: f64 = 0.4;
/// Pointer travel, in px, that turns a press into a drag instead of a click.
const DRAG_THRESHOLD: f64 = 6.0;

const CSS: &str = "
window.codedeck-bubble { background: transparent; box-shadow: none; }
.codedeck-dot {
  background-image: linear-gradient(135deg, #5b8def, #8e5bdb);
  border-radius: 999px;
  color: white;
  /* Reaches 4px, the room around the dot; more is cut off as a square. */
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.35);
}
.codedeck-menu row { padding: 0; }
";

pub fn run(args: &[String]) -> i32 {
    let as_layer = layer::available();
    // `spawn-floating` would wait for a first ordinary window and float the
    // CodeDeck window opened from the menu.
    let action = if as_layer { "spawn" } else { "spawn-floating" };
    if floating::relaunch(action, args) {
        return 0;
    }
    let app = gtk::Application::builder()
        .application_id(BUBBLE_APP_ID)
        .build();
    app.connect_activate(move |app| activate(app, as_layer));
    app.run_with_args(&["codedeck"]).get().into()
}

fn activate(app: &gtk::Application, as_layer: bool) {
    // A second `codedeck bubble` opens the menu of the running one.
    if app.active_window().is_some() || !app.windows().is_empty() {
        app.activate_action("open-menu", None);
        return;
    }

    let provider = gtk::CssProvider::new();
    #[allow(deprecated)]
    provider.load_from_data(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    gtk::Window::set_default_icon_name("io.github.jperez.CodeDeck");

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("CodeDeck")
        .decorated(false)
        .resizable(false)
        .default_width(SIZE)
        .default_height(SIZE)
        .build();
    window.add_css_class("codedeck-bubble");
    let placement = as_layer.then(|| Placement::new(&window, SIZE, new_dot));

    let dot = new_dot();
    dot.set_opacity(IDLE_OPACITY);
    dot.set_tooltip_text(Some("CodeDeck: click for projects, drag to move"));
    window.set_child(Some(&dot));

    let menu = Menu::new(app, placement.clone());
    menu.popover.set_parent(&dot);
    {
        let popover = menu.popover.clone();
        window.connect_destroy(move |_| popover.unparent());
    }

    let hovering = Rc::new(Cell::new(false));
    let refresh_opacity = {
        let dot = dot.clone();
        let popover = menu.popover.clone();
        let hovering = hovering.clone();
        Rc::new(move || {
            let lit = hovering.get() || popover.is_visible();
            dot.set_opacity(if lit { 1.0 } else { IDLE_OPACITY });
        })
    };

    let motion = gtk::EventControllerMotion::new();
    {
        let hovering = hovering.clone();
        let refresh = refresh_opacity.clone();
        motion.connect_enter(move |_, _, _| {
            hovering.set(true);
            refresh();
        });
    }
    {
        let hovering = hovering.clone();
        let refresh = refresh_opacity.clone();
        motion.connect_leave(move |_| {
            hovering.set(false);
            refresh();
        });
    }
    dot.add_controller(motion);

    // The menu does not hide itself on an outside click (see `Menu::new`).
    {
        let popover = menu.popover.clone();
        window.connect_is_active_notify(move |window| {
            if !window.is_active() {
                popover.popdown();
            }
        });
    }

    {
        let refresh = refresh_opacity.clone();
        menu.popover.connect_visible_notify(move |_| refresh());
    }

    // Press without travel is a click; travel past the threshold is a drag. An
    // ordinary window hands it to the compositor, which then owns the pointer.
    let drag = gtk::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    let moved = Rc::new(Cell::new(false));
    // The menu was open when the drag started and comes back on the drop.
    let reopen = Rc::new(Cell::new(false));
    {
        let moved = moved.clone();
        let reopen = reopen.clone();
        let placement = placement.clone();
        drag.connect_drag_begin(move |_, _, _| {
            moved.set(false);
            reopen.set(false);
            if let Some(placement) = &placement {
                placement.press();
            }
        });
    }
    {
        let moved = moved.clone();
        let window = window.clone();
        let placement = placement.clone();
        let popover = menu.popover.clone();
        let reopen = reopen.clone();
        drag.connect_drag_update(move |gesture, dx, dy| {
            let started = moved.get();
            if !started && dx.hypot(dy) < DRAG_THRESHOLD {
                return;
            }
            moved.set(true);
            // Umbriel 1.1.0 leaves painted copies of the bubble behind when it
            // moves with the menu showing.
            if !started && popover.is_visible() {
                reopen.set(true);
                popover.popdown();
            }
            if let Some(placement) = &placement {
                placement.drag_to(dx, dy);
                return;
            }
            if started {
                return;
            }
            let (Some(device), Some((x, y))) = (gesture.device(), gesture.start_point()) else {
                return;
            };
            if let Some(toplevel) = window
                .surface()
                .and_then(|surface| surface.downcast::<gdk::Toplevel>().ok())
            {
                toplevel.begin_move(&device, gdk::BUTTON_PRIMARY as i32, x, y, gesture.current_event_time());
            }
        });
    }
    {
        let moved = moved.clone();
        let menu = menu.clone();
        drag.connect_drag_end(move |_, _, _| {
            if !moved.get() {
                menu.toggle();
            } else if let Some(placement) = &placement {
                let reopen = reopen.replace(false);
                let menu = menu.clone();
                placement.settle(move || {
                    if reopen {
                        menu.popup();
                    }
                });
            }
        });
    }
    dot.add_controller(drag);

    let action = gio::SimpleAction::new("open-menu", None);
    {
        let menu = menu.clone();
        action.connect_activate(move |_, _| menu.show());
    }
    app.add_action(&action);

    if !as_layer {
        window.connect_map(|_| floating::ensure_floating());
    }
    window.present();
}

fn new_dot() -> gtk::Box {
    let dot = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(SIZE - 8)
        .height_request(SIZE - 8)
        .build();
    dot.add_css_class("codedeck-dot");
    let icon = gtk::Image::from_icon_name("folder-symbolic");
    icon.set_pixel_size(26);
    icon.set_hexpand(true);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    dot.append(&icon);
    dot
}

#[derive(Clone)]
struct Menu {
    placement: Option<Rc<Placement>>,
    popover: gtk::Popover,
    search: gtk::SearchEntry,
    list: gtk::Box,
    status: gtk::Label,
}

impl Menu {
    fn new(app: &gtk::Application, placement: Option<Rc<Placement>>) -> Self {
        let popover = gtk::Popover::new();
        popover.add_css_class("codedeck-menu");
        // With autohide GTK spends the first outside click on closing the menu,
        // so a press on the bubble could never start a drag.
        popover.set_autohide(false);
        let keys = gtk::EventControllerKey::new();
        // Ahead of the filter entry, which would take Escape for itself.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let popover = popover.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                popover.popdown();
                glib::Propagation::Stop
            });
        }
        popover.add_controller(keys);

        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Filter projects"));

        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .overlay_scrolling(false)
            .max_content_height(420)
            .min_content_width(340)
            .build();

        let status = gtk::Label::new(None);
        status.set_wrap(true);
        status.set_max_width_chars(44);
        status.set_xalign(0.0);
        status.add_css_class("error");
        status.set_visible(false);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let window_button = gtk::Button::with_label("Open CodeDeck window");
        window_button.add_css_class("flat");
        let menu_popover = popover.clone();
        window_button.connect_clicked(move |button| {
            // Without a token from this click the compositor only marks an
            // existing window urgent and leaves it where it is.
            let token = WidgetExt::display(button)
                .app_launch_context()
                .startup_notify_id(None::<&gio::AppInfo>, &[]);
            menu_popover.popdown();
            if let Ok(exe) = std::env::current_exe() {
                let mut command = std::process::Command::new(exe);
                if let Some(token) = token {
                    command.env("XDG_ACTIVATION_TOKEN", token);
                }
                let _ = command.spawn();
            }
        });
        let quit_button = gtk::Button::with_label("Close bubble");
        quit_button.add_css_class("flat");
        {
            let app = app.clone();
            quit_button.connect_clicked(move |_| app.quit());
        }
        footer.append(&window_button);
        footer.append(&quit_button);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_margin_start(8);
        content.set_margin_end(8);
        content.append(&search);
        content.append(&scroll);
        content.append(&status);
        content.append(&footer);
        popover.set_child(Some(&content));

        let menu = Menu { placement, popover, search, list, status };
        {
            let menu = menu.clone();
            menu.clone().search.connect_search_changed(move |_| menu.rebuild());
        }
        menu
    }

    fn toggle(&self) {
        if self.popover.is_visible() {
            self.popover.popdown();
        } else {
            self.show();
        }
    }

    fn show(&self) {
        self.search.set_text("");
        self.status.set_visible(false);
        self.rebuild();
        self.popup();
    }

    /// Shows the menu as it was left, on the side the bubble now calls for.
    fn popup(&self) {
        // Open toward the side of the screen that has room: a window cannot
        // read its own position on Wayland, so ask the compositor.
        let y = match &self.placement {
            Some(placement) => placement.center_y(),
            None => floating::position_in_output().map(|(_, y)| y),
        };
        self.popover.set_position(menu_side(y.unwrap_or(0.0)));
        self.popover.popup();
        self.search.grab_focus();
    }

    fn rebuild(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let config = crate::cli::read_config();
        let listing = build_listing(&config);
        let needle = self.search.text().to_lowercase();
        let mut shown = 0;
        for project in listing.projects.iter().filter(|p| matches(p, &needle)) {
            self.list.append(&self.row(project));
            shown += 1;
        }
        if shown == 0 {
            let text = if listing.projects.is_empty() {
                "No projects saved. Add roots in the CodeDeck window."
            } else {
                "No match."
            };
            let label = gtk::Label::new(Some(text));
            label.set_margin_top(12);
            label.set_margin_bottom(12);
            self.list.append(&label);
        }
    }

    fn row(&self, project: &ProjectInfo) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);

        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let name = gtk::Label::new(Some(&project.name));
        name.set_xalign(0.0);
        name.add_css_class("heading");
        let mut subtitle = short_path(&project.path);
        if !project.available {
            subtitle.push_str("  (disk not mounted)");
        }
        let path = gtk::Label::new(Some(&subtitle));
        path.set_xalign(0.0);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        path.set_max_width_chars(40);
        path.add_css_class("dim-label");
        path.add_css_class("caption");
        text.append(&name);
        text.append(&path);

        let open = gtk::Button::new();
        open.set_child(Some(&text));
        open.add_css_class("flat");
        open.set_hexpand(true);
        open.set_tooltip_text(Some("Open in VS Code"));
        {
            let menu = self.clone();
            let path = project.path.clone();
            open.connect_clicked(move |_| menu.open(path.clone()));
        }

        let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
        copy.add_css_class("flat");
        copy.set_valign(gtk::Align::Center);
        copy.set_tooltip_text(Some("Copy path"));
        {
            let menu = self.clone();
            let path = project.path.clone();
            copy.connect_clicked(move |_| {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&path.to_string_lossy());
                }
                menu.popover.popdown();
            });
        }

        row.append(&open);
        row.append(&copy);
        row
    }

    /// Mounting can wait on a polkit dialog, so run it off the main loop.
    fn open(&self, path: PathBuf) {
        let menu = self.clone();
        self.popover.popdown();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || crate::cli::open_path(path)).await;
            let failure = match result {
                Ok(Ok(())) => None,
                Ok(Err(message)) => Some(message),
                Err(_) => Some("opening the project failed unexpectedly".to_string()),
            };
            if let Some(message) = failure {
                menu.rebuild();
                menu.status.set_text(&message);
                menu.status.set_visible(true);
                menu.popover.popup();
            }
        });
    }
}

/// Below the bubble unless it sits in the lower half of its screen. Only the
/// vertical side is chosen; GTK slides the menu horizontally to stay on screen.
fn menu_side(y: f64) -> gtk::PositionType {
    if y > 0.5 {
        gtk::PositionType::Top
    } else {
        gtk::PositionType::Bottom
    }
}

fn matches(project: &ProjectInfo, needle: &str) -> bool {
    needle.is_empty()
        || project.name.to_lowercase().contains(needle)
        || project.path.to_string_lossy().to_lowercase().contains(needle)
}

fn short_path(path: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(|p| p.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, path: &str) -> ProjectInfo {
        ProjectInfo {
            name: name.into(),
            path: path.into(),
            available: true,
            root: None,
        }
    }

    #[test]
    fn menu_opens_upward_from_the_lower_half() {
        assert_eq!(menu_side(0.9), gtk::PositionType::Top);
        assert_eq!(menu_side(0.1), gtk::PositionType::Bottom);
    }

    #[test]
    fn filter_matches_name_or_path_ignoring_case() {
        let p = project("AI-Core", "/home/u/Projects/work/ai-core");
        assert!(matches(&p, ""));
        assert!(matches(&p, "ai-c"));
        assert!(matches(&p, "projects/work"));
        assert!(!matches(&p, "tickets"));
    }
}
