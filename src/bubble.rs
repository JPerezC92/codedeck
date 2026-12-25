//! The bubble: a small borderless GTK window that idles semi-transparent,
//! recovers its color under the pointer, can be dragged and opens a menu when
//! clicked. The menu is the whole interface: it opens projects, adds and
//! removes folders and backs the list up.
//!
//! On Umbriel it is a layer surface, which the compositor does not frame (see
//! `layer`). Elsewhere it is an ordinary window, so the compositor moves it.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::cli::{build_listing, read_config, Listing, OpenError, ProjectInfo};
use crate::floating;
use crate::layer::{self, Placement};
use crate::{
    add_entry, backup_to_gist, config_path, create_missing_config, display_label, folder_name,
    human_size, load_cloud, normalize_gist_id, parse_folder_input, read_saved, remember_volume, remove_entry,
    restore_from_gist, Entry, VolumeInfo,
};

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
    // folder dialog opened from the menu.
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
    if let Err(message) = create_missing_config(&config_path()) {
        eprintln!("codedeck: {message}");
    }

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

const PROJECTS: &str = "projects";
const ADD: &str = "add";
const MANAGE: &str = "manage";
const DISK: &str = "disk";

#[derive(Clone)]
struct Menu {
    placement: Option<Rc<Placement>>,
    popover: gtk::Popover,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    list: gtk::Box,
    path_entry: gtk::Entry,
    saved_list: gtk::Box,
    backup: gtk::Button,
    restore: gtk::Button,
    restore_form: gtk::Box,
    gist_entry: gtk::Entry,
    disk_list: gtk::Box,
    status: gtk::Label,
}

impl Menu {
    fn new(app: &gtk::Application, placement: Option<Rc<Placement>>) -> Self {
        let popover = gtk::Popover::new();
        popover.add_css_class("codedeck-menu");
        // With autohide GTK spends the first outside click on closing the menu,
        // so a press on the bubble could never start a drag.
        popover.set_autohide(false);

        let menu = Menu {
            placement,
            popover,
            stack: gtk::Stack::builder().vhomogeneous(false).build(),
            search: gtk::SearchEntry::new(),
            list: gtk::Box::new(gtk::Orientation::Vertical, 2),
            path_entry: gtk::Entry::new(),
            saved_list: gtk::Box::new(gtk::Orientation::Vertical, 2),
            backup: gtk::Button::with_label("Backup to Gist"),
            restore: gtk::Button::with_label("Restore…"),
            restore_form: gtk::Box::new(gtk::Orientation::Horizontal, 6),
            gist_entry: gtk::Entry::new(),
            disk_list: gtk::Box::new(gtk::Orientation::Vertical, 2),
            status: gtk::Label::new(None),
        };

        let keys = gtk::EventControllerKey::new();
        // Ahead of the entries, which would take Escape for themselves.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let menu = menu.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                if menu.page() == PROJECTS {
                    menu.popover.popdown();
                } else {
                    menu.go(PROJECTS);
                }
                glib::Propagation::Stop
            });
        }
        menu.popover.add_controller(keys);

        menu.stack.add_named(&menu.projects_page(app), Some(PROJECTS));
        menu.stack.add_named(&menu.add_page(), Some(ADD));
        menu.stack.add_named(&menu.manage_page(), Some(MANAGE));
        menu.stack.add_named(&menu.disk_page(), Some(DISK));

        menu.status.set_wrap(true);
        menu.status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        menu.status.set_max_width_chars(44);
        menu.status.set_xalign(0.0);
        menu.status.set_visible(false);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_margin_start(8);
        content.set_margin_end(8);
        content.append(&menu.stack);
        content.append(&menu.status);
        menu.popover.set_child(Some(&content));
        menu
    }

    fn projects_page(&self, app: &gtk::Application) -> gtk::Box {
        self.search.set_placeholder_text(Some("Filter projects"));
        {
            let menu = self.clone();
            self.search.connect_search_changed(move |_| menu.rebuild());
        }

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        footer.set_homogeneous(true);
        for (label, page) in [("Add folder", ADD), ("Manage", MANAGE)] {
            let button = flat_button(label);
            let menu = self.clone();
            button.connect_clicked(move |_| menu.go(page));
            footer.append(&button);
        }
        let quit_button = flat_button("Close bubble");
        {
            let app = app.clone();
            quit_button.connect_clicked(move |_| app.quit());
        }
        footer.append(&quit_button);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        page.append(&self.search);
        page.append(&scrolled(&self.list, 420));
        page.append(&footer);
        page
    }

    fn add_page(&self) -> gtk::Box {
        let page = self.sub_page("Add folder");
        page.append(&caption("Paste a path or browse"));
        self.path_entry.set_placeholder_text(Some("~/Projects/app"));
        page.append(&self.path_entry);

        let browse = gtk::Button::with_label("Browse…");
        browse.set_halign(gtk::Align::Start);
        {
            let menu = self.clone();
            browse.connect_clicked(move |button| menu.browse(button));
        }
        page.append(&browse);

        page.append(&caption("Add this folder as"));
        let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        kinds.set_homogeneous(true);
        let root = gtk::Button::with_label("Root");
        root.set_tooltip_text(Some("A folder that contains projects"));
        let project = gtk::Button::with_label("Project");
        project.set_tooltip_text(Some("A single project folder"));
        {
            let menu = self.clone();
            root.connect_clicked(move |_| menu.add(Entry::Root));
        }
        {
            let menu = self.clone();
            project.connect_clicked(move |_| menu.add(Entry::Project));
        }
        kinds.append(&root);
        kinds.append(&project);
        page.append(&kinds);
        page
    }

    fn manage_page(&self) -> gtk::Box {
        let page = self.sub_page("Manage");
        page.append(&scrolled(&self.saved_list, 300));

        page.append(&caption("Cloud backup (secret GitHub Gist)"));
        let cloud = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        cloud.set_homogeneous(true);
        cloud.append(&self.backup);
        cloud.append(&self.restore);
        page.append(&cloud);

        self.gist_entry.set_placeholder_text(Some("Gist ID or URL"));
        self.gist_entry.set_hexpand(true);
        let confirm = gtk::Button::with_label("Replace list");
        confirm.add_css_class("destructive-action");
        self.restore_form.append(&self.gist_entry);
        self.restore_form.append(&confirm);
        self.restore_form.set_visible(false);
        page.append(&self.restore_form);

        {
            let menu = self.clone();
            self.backup.connect_clicked(move |_| menu.back_up());
        }
        {
            let menu = self.clone();
            self.restore.connect_clicked(move |_| {
                let show = !menu.restore_form.is_visible();
                menu.restore_form.set_visible(show);
                if show {
                    if let Some(id) = load_cloud().gist_id {
                        menu.gist_entry.set_text(&id);
                    }
                    menu.gist_entry.grab_focus();
                }
            });
        }
        {
            let menu = self.clone();
            confirm.connect_clicked(move |_| menu.restore_list());
        }
        {
            let menu = self.clone();
            self.gist_entry.connect_activate(move |_| menu.restore_list());
        }
        page
    }

    fn disk_page(&self) -> gtk::Box {
        let page = self.sub_page("Choose disk");
        let explanation = gtk::Label::new(Some(
            "This project is on a disk that is not mounted. Choose the disk that contains it; \
             the system will ask for the password if needed.",
        ));
        explanation.set_wrap(true);
        explanation.set_max_width_chars(44);
        explanation.set_xalign(0.0);
        page.append(&explanation);
        page.append(&self.disk_list);
        page
    }

    fn sub_page(&self, title: &str) -> gtk::Box {
        let back = flat_button(&format!("‹ {title}"));
        back.set_halign(gtk::Align::Start);
        back.add_css_class("heading");
        back.set_tooltip_text(Some("Back to projects"));
        {
            let menu = self.clone();
            back.connect_clicked(move |_| menu.go(PROJECTS));
        }
        let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        page.append(&back);
        page
    }

    fn page(&self) -> String {
        self.stack.visible_child_name().map(Into::into).unwrap_or_default()
    }

    fn go(&self, page: &str) {
        self.status.set_visible(false);
        self.restore_form.set_visible(false);
        match page {
            PROJECTS => self.rebuild(),
            MANAGE => self.rebuild_saved(),
            _ => {}
        }
        self.stack.set_visible_child_name(page);
        self.focus();
    }

    fn focus(&self) {
        match self.page().as_str() {
            PROJECTS => {
                self.search.grab_focus();
            }
            ADD => {
                self.path_entry.grab_focus();
            }
            _ => {
                self.stack.child_focus(gtk::DirectionType::TabForward);
            }
        }
    }

    fn say(&self, message: &str) {
        self.status.remove_css_class("error");
        self.status.set_text(message);
        self.status.set_visible(true);
    }

    fn fail(&self, message: &str) {
        self.say(message);
        self.status.add_css_class("error");
    }

    /// For a failure that can arrive after the menu was closed.
    fn fail_on(&self, page: &str, message: &str) {
        if !self.popover.is_visible() || self.page() != page {
            self.go(page);
            self.popup();
        }
        self.fail(message);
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
        self.go(PROJECTS);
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
        self.focus();
    }

    fn rebuild(&self) {
        clear(&self.list);
        let listing = build_listing(&read_config());
        let needle = self.search.text().to_lowercase();
        let groups = grouped(&listing, &needle);
        for (root, projects) in &groups {
            let title = match root {
                Some(root) => format!("{} · {}", folder_name(root), short_path(root)),
                None => "Direct projects".to_string(),
            };
            self.list.append(&caption(&title));
            for project in projects {
                self.list.append(&self.row(project));
            }
        }
        if groups.is_empty() {
            let text = if listing.projects.is_empty() {
                "No projects saved. Use Add folder."
            } else {
                "No match."
            };
            self.list.append(&notice(text));
        }
    }

    fn row(&self, project: &ProjectInfo) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);

        let mut subtitle = short_path(&project.path);
        if !project.available {
            subtitle.push_str("  (disk not mounted)");
        }
        let open = gtk::Button::new();
        open.set_child(Some(&two_lines(&project.name, &subtitle)));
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

    /// The saved entries themselves, including those whose folder is gone.
    fn rebuild_saved(&self) {
        clear(&self.saved_list);
        let config = read_config();
        if config.entries.is_empty() {
            self.saved_list.append(&notice("Nothing saved yet."));
        }
        for entry in config.entries {
            let (path, kind) = match &entry {
                Entry::Root(path) if path.is_dir() => {
                    let count = crate::direct_children(path).len();
                    let folders = if count == 1 { "folder" } else { "folders" };
                    (path, format!("Root · {count} {folders}"))
                }
                Entry::Root(path) => (path, "Root · folder not found".to_string()),
                Entry::Project(path) if path.is_dir() => (path, "Project".to_string()),
                Entry::Project(path) => (path, "Project · folder not found".to_string()),
            };
            let text = two_lines(&folder_name(path), &format!("{kind} · {}", short_path(path)));
            text.set_hexpand(true);
            text.set_margin_start(6);
            text.set_tooltip_text(Some(&path.display().to_string()));

            let remove = flat_button("Remove");
            remove.set_valign(gtk::Align::Center);
            {
                let menu = self.clone();
                let entry = entry.clone();
                remove.connect_clicked(move |_| {
                    let result = remove_entry(&config_path(), &entry);
                    menu.go(MANAGE);
                    if let Err(message) = result {
                        menu.fail(&message);
                    }
                });
            }

            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&text);
            row.append(&remove);
            self.saved_list.append(&row);
        }
    }

    fn add(&self, kind: fn(PathBuf) -> Entry) {
        let home = dirs::home_dir().unwrap_or_default();
        let added = parse_folder_input(&self.path_entry.text(), &home).and_then(|path| {
            add_entry(&config_path(), kind(path.clone()))?;
            Ok(path)
        });
        match added {
            Ok(path) => {
                self.path_entry.set_text("");
                self.say(&format!("Added {}", short_path(&path)));
                // udisks2 can be slow to answer.
                gio::spawn_blocking(move || remember_volume(&path));
            }
            Err(message) => self.fail(&message),
        }
    }

    fn browse(&self, button: &gtk::Button) {
        button.set_sensitive(false);
        self.popover.popdown();
        let dialog = gtk::FileDialog::builder().title("Select a folder").build();
        let menu = self.clone();
        let button = button.clone();
        // No parent window: with the bubble as parent, the process dies with a
        // Wayland protocol error.
        dialog.select_folder(None::<&gtk::Window>, None::<&gio::Cancellable>, move |result| {
            button.set_sensitive(true);
            menu.go(ADD);
            match result.map(|file| file.path()) {
                Ok(Some(path)) => menu.path_entry.set_text(&path.to_string_lossy()),
                Ok(None) => menu.fail("That folder is not on this computer"),
                // Cancelled: the field keeps what it had.
                Err(err) if err.matches(gtk::DialogError::Dismissed) => {}
                Err(err) => menu.fail(err.message()),
            }
            menu.popup();
            if let Some(placement) = &menu.placement {
                placement.take_keyboard();
            }
        });
    }

    fn back_up(&self) {
        self.say("Backing up…");
        let menu = self.clone();
        // Two backups at once could create two gists.
        self.set_cloud_busy(true);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(|| {
                create_missing_config(&config_path())?;
                backup_to_gist()
            })
            .await
            .unwrap_or_else(|_| Err("the backup failed unexpectedly".to_string()));
            menu.set_cloud_busy(false);
            match result {
                Ok(message) => menu.say(&message),
                Err(err) => menu.fail_on(MANAGE, &format!("Backup failed: {err}")),
            }
        });
    }

    fn restore_list(&self) {
        let id = normalize_gist_id(&self.gist_entry.text());
        if id.is_empty() {
            self.fail("Paste a gist ID or URL");
            return;
        }
        if !self.restore.is_sensitive() {
            return;
        }
        // Taken now: the menu keeps editing the list while `gh` answers.
        let before = match read_saved(&config_path()) {
            Ok((text, _)) => text,
            Err(err) => {
                self.fail(&format!("Restore failed: {err}"));
                return;
            }
        };
        self.restore_form.set_visible(false);
        self.say("Restoring…");
        self.set_cloud_busy(true);
        let menu = self.clone();
        glib::spawn_future_local(async move {
            let gist = id.clone();
            let result = gio::spawn_blocking(move || restore_from_gist(&gist, before.as_deref()))
                .await
                .unwrap_or_else(|_| Err("the restore failed unexpectedly".to_string()));
            menu.set_cloud_busy(false);
            match result {
                Ok(()) => {
                    menu.rebuild();
                    menu.rebuild_saved();
                    menu.say(&format!("Config restored from gist {id}"));
                }
                Err(err) => menu.fail_on(MANAGE, &format!("Restore failed: {err}")),
            }
        });
    }

    fn set_cloud_busy(&self, busy: bool) {
        self.backup.set_sensitive(!busy);
        self.restore.set_sensitive(!busy);
    }

    /// Mounting can wait on a polkit dialog, so run it off the main loop.
    fn open(&self, path: PathBuf) {
        let menu = self.clone();
        self.popover.popdown();
        glib::spawn_future_local(async move {
            let target = path.clone();
            match gio::spawn_blocking(move || crate::cli::open_path(target)).await {
                Ok(Ok(())) => {}
                Ok(Err(OpenError::ChooseDisk(volumes))) => menu.choose_disk(path, volumes),
                Ok(Err(OpenError::Failed(message))) => menu.fail_on(PROJECTS, &message),
                Err(_) => menu.fail_on(PROJECTS, "opening the project failed unexpectedly"),
            }
        });
    }

    fn choose_disk(&self, path: PathBuf, volumes: Vec<VolumeInfo>) {
        clear(&self.disk_list);
        for volume in volumes {
            let button = gtk::Button::with_label(&format!(
                "{} — {} ({})",
                display_label(&volume),
                human_size(volume.size),
                volume.device
            ));
            let menu = self.clone();
            let path = path.clone();
            button.connect_clicked(move |_| {
                menu.popover.popdown();
                let menu = menu.clone();
                let path = path.clone();
                let volume = volume.clone();
                glib::spawn_future_local(async move {
                    let result = gio::spawn_blocking(move || {
                        crate::cli::open_on_volume(path, volume)
                    })
                    .await
                    .unwrap_or_else(|_| Err("opening the project failed unexpectedly".into()));
                    if let Err(message) = result {
                        menu.fail_on(PROJECTS, &message);
                    }
                });
            });
            self.disk_list.append(&button);
        }
        self.go(DISK);
        self.popup();
    }
}

fn flat_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("flat");
    button
}

fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn scrolled(child: &gtk::Box, max_height: i32) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .overlay_scrolling(false)
        .max_content_height(max_height)
        .min_content_width(340)
        .build()
}

fn caption(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_max_width_chars(44);
    label.set_margin_top(4);
    label.set_margin_start(6);
    label.add_css_class("dim-label");
    label.add_css_class("caption");
    label
}

fn notice(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_margin_top(12);
    label.set_margin_bottom(12);
    label
}

fn two_lines(title: &str, detail: &str) -> gtk::Box {
    let name = gtk::Label::new(Some(title));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_max_width_chars(34);
    name.add_css_class("heading");
    let line = gtk::Label::new(Some(detail));
    line.set_xalign(0.0);
    line.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    line.set_max_width_chars(40);
    line.add_css_class("dim-label");
    line.add_css_class("caption");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.append(&name);
    text.append(&line);
    text
}

/// Matching projects under the root that lists them, in the order the roots
/// were saved, then those added one by one (`None`).
fn grouped<'a>(
    listing: &'a Listing,
    needle: &str,
) -> Vec<(Option<&'a Path>, Vec<&'a ProjectInfo>)> {
    listing
        .roots
        .iter()
        .map(|root| Some(root.path.as_path()))
        .chain([None])
        .filter_map(|root| {
            let projects: Vec<&ProjectInfo> = listing
                .projects
                .iter()
                .filter(|p| p.root.as_deref() == root && matches(p, needle))
                .collect();
            (!projects.is_empty()).then_some((root, projects))
        })
        .collect()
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

    // Intent: the menu lists projects grouped by root.
    #[test]
    fn groups_projects_by_root_and_leaves_hand_added_ones_last() {
        let under = |name: &str, root: Option<&str>| ProjectInfo {
            root: root.map(Into::into),
            ..project(name, &format!("/home/u/{name}"))
        };
        let listing = Listing {
            roots: ["/work", "/play"]
                .map(|path| crate::cli::RootInfo { path: path.into(), available: true })
                .into(),
            projects: vec![
                under("solo", None),
                under("atlas", Some("/work")),
                under("game", Some("/play")),
            ],
        };
        let names = |needle| -> Vec<(Option<&Path>, Vec<&str>)> {
            grouped(&listing, needle)
                .into_iter()
                .map(|(root, list)| (root, list.iter().map(|p| p.name.as_str()).collect()))
                .collect()
        };
        assert_eq!(
            names(""),
            [
                (Some(Path::new("/work")), vec!["atlas"]),
                (Some(Path::new("/play")), vec!["game"]),
                (None, vec!["solo"]),
            ]
        );
        assert_eq!(names("atl"), [(Some(Path::new("/work")), vec!["atlas"])]);
    }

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
