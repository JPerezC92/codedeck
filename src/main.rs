use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use libadwaita as adw;

use adw::prelude::*;
use gtk::gio;
use serde::{Deserialize, Serialize};

const APP_ID: &str = "io.github.jperez.CodeDeck";

/// An entry in the saved list.
///
/// `Root` is a container folder: its direct children are shown as projects.
/// `Project` is a single folder added by hand; it is shown as one row and
/// nothing inside it is scanned.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", content = "path", rename_all = "lowercase")]
enum Entry {
    Root(PathBuf),
    Project(PathBuf),
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Config {
    #[serde(default)]
    entries: Vec<Entry>,
}

fn main() {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| gtk::Window::set_default_icon_name(APP_ID));
    app.connect_activate(build_ui);
    app.run();
}

fn build_ui(app: &adw::Application) {
    let config = Rc::new(RefCell::new(load_config()));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("CodeDeck")
        .default_width(760)
        .default_height(680)
        .build();

    let header = adw::HeaderBar::new();

    let add_root = make_entry_button("Add root", "folder-open-symbolic");
    add_root.set_tooltip_text(Some("Add a folder that contains projects"));
    let add_project = make_entry_button("Add project", "folder-new-symbolic");
    add_project.set_tooltip_text(Some("Add a single project folder"));

    let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh.add_css_class("flat");
    refresh.set_tooltip_text(Some("Rescan the roots"));

    header.pack_start(&add_root);
    header.pack_start(&add_project);
    header.pack_end(&refresh);

    let overlay = adw::ToastOverlay::new();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(18);
    content.set_margin_end(18);
    content.set_vexpand(true);

    scroller.set_child(Some(&content));
    overlay.set_child(Some(&scroller));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&overlay));
    window.set_content(Some(&toolbar));

    rebuild(&config, &content, &overlay);

    // Cloud backup menu (secret GitHub Gist through the gh CLI).
    {
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.add_css_class("flat");
        menu_button.set_tooltip_text(Some("Cloud backup"));

        let popover = gtk::Popover::new();
        let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        menu_box.set_margin_top(8);
        menu_box.set_margin_bottom(8);
        menu_box.set_margin_start(8);
        menu_box.set_margin_end(8);
        menu_box.set_size_request(230, -1);

        let backup = gtk::Button::with_label("Backup to Gist (secret)");
        backup.add_css_class("flat");
        backup.set_halign(gtk::Align::Fill);
        let restore = gtk::Button::with_label("Restore from Gist…");
        restore.add_css_class("flat");
        restore.set_halign(gtk::Align::Fill);

        menu_box.append(&backup);
        menu_box.append(&restore);
        popover.set_child(Some(&menu_box));
        menu_button.set_popover(Some(&popover));
        header.pack_end(&menu_button);

        {
            let config = config.clone();
            let overlay = overlay.clone();
            let popover = popover.clone();
            backup.connect_clicked(move |_| {
                popover.popdown();
                save(&config.borrow());
                match backup_to_gist() {
                    Ok(message) => toast(&overlay, &message),
                    Err(err) => toast(&overlay, &format!("Backup failed: {err}")),
                }
            });
        }

        {
            let window = window.clone();
            let config = config.clone();
            let content = content.clone();
            let overlay = overlay.clone();
            let popover = popover.clone();
            restore.connect_clicked(move |_| {
                popover.popdown();

                let entry = gtk::Entry::new();
                entry.set_placeholder_text(Some("gist ID or URL"));
                entry.set_size_request(360, -1);
                entry.set_margin_top(12);
                entry.set_margin_bottom(12);
                if let Some(id) = load_cloud().gist_id {
                    entry.set_text(&id);
                }

                let dialog = adw::AlertDialog::new(
                    Some("Restore from Gist"),
                    Some("Paste the ID or URL of the secret gist that contains config.json."),
                );
                dialog.set_extra_child(Some(&entry));
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("restore", "Restore");
                dialog.set_response_appearance(
                    "restore",
                    adw::ResponseAppearance::Suggested,
                );
                dialog.set_default_response(Some("restore"));
                dialog.set_close_response("cancel");

                let config = config.clone();
                let content = content.clone();
                let overlay = overlay.clone();
                adw::prelude::AlertDialogExt::connect_response(
                    &dialog,
                    None,
                    move |_, response| {
                    if response != "restore" {
                        return;
                    }
                    let id = normalize_gist_id(&entry.text());
                    if id.is_empty() {
                        toast(&overlay, "Paste a gist ID or URL");
                        return;
                    }
                    match restore_from_gist(&id) {
                        Ok(restored) => {
                            *config.borrow_mut() = restored;
                            rebuild(&config, &content, &overlay);
                            toast(&overlay, &format!("Config restored from gist {id}"));
                        }
                        Err(err) => toast(&overlay, &format!("Restore failed: {err}")),
                    }
                    },
                );
                adw::prelude::AdwDialogExt::present(&dialog, Some(&window));
            });
        }
    }

    // Add a root folder (a container whose direct children are projects).
    {
        let config = config.clone();
        let content = content.clone();
        let overlay = overlay.clone();
        let window = window.clone();
        add_root.connect_clicked(move |_| {
            let config = config.clone();
            let content = content.clone();
            let overlay = overlay.clone();
            choose_folder(
                &window,
                "Select a root folder",
                Rc::new(move |path| {
                    let added = {
                        let mut cfg = config.borrow_mut();
                        let entry = Entry::Root(path.clone());
                        if cfg.entries.contains(&entry) {
                            false
                        } else {
                            cfg.entries.push(entry);
                            true
                        }
                    };
                    if added {
                        save(&config.borrow());
                        rebuild(&config, &content, &overlay);
                        toast(&overlay, &format!("Root added: {}", path.display()));
                    } else {
                        toast(&overlay, "That folder is already in the list");
                    }
                }),
            );
        });
    }

    // Add a single project folder.
    {
        let config = config.clone();
        let content = content.clone();
        let overlay = overlay.clone();
        let window = window.clone();
        add_project.connect_clicked(move |_| {
            let config = config.clone();
            let content = content.clone();
            let overlay = overlay.clone();
            choose_folder(
                &window,
                "Select a project folder",
                Rc::new(move |path| {
                    let added = {
                        let mut cfg = config.borrow_mut();
                        let entry = Entry::Project(path.clone());
                        if cfg.entries.contains(&entry) {
                            false
                        } else {
                            cfg.entries.push(entry);
                            true
                        }
                    };
                    if added {
                        save(&config.borrow());
                        rebuild(&config, &content, &overlay);
                        toast(&overlay, &format!("Project added: {}", path.display()));
                    } else {
                        toast(&overlay, "That folder is already in the list");
                    }
                }),
            );
        });
    }

    // Rescan.
    {
        let config = config.clone();
        let content = content.clone();
        let overlay = overlay.clone();
        refresh.connect_clicked(move |_| {
            rebuild(&config, &content, &overlay);
            toast(&overlay, "Rescanned");
        });
    }

    window.present();
}

/// Rebuild the whole list from the config.
fn rebuild(config: &Rc<RefCell<Config>>, content: &gtk::Box, overlay: &adw::ToastOverlay) {
    while let Some(child) = content.first_child() {
        content.remove(&child);
    }

    let entries = config.borrow().entries.clone();

    for entry in &entries {
        if let Entry::Root(root) = entry {
            content.append(&build_root_group(root, config, content, overlay));
        }
    }

    let direct: Vec<PathBuf> = entries
        .iter()
        .filter_map(|e| match e {
            Entry::Project(path) => Some(path.clone()),
            Entry::Root(_) => None,
        })
        .collect();

    if !direct.is_empty() {
        let group = adw::PreferencesGroup::builder()
            .title("Direct projects")
            .description("Folders added one by one")
            .build();
        for path in &direct {
            group.add(&build_row(path, true, config, content, overlay));
        }
        content.append(&group);
    }

    if entries.is_empty() {
        let status = adw::StatusPage::builder()
            .icon_name("folder-open-symbolic")
            .title("No folders yet")
            .description("Add a root folder to scan for projects, or add a single project folder.")
            .build();
        status.set_vexpand(true);
        content.append(&status);
    }
}

fn build_root_group(
    root: &Path,
    config: &Rc<RefCell<Config>>,
    content: &gtk::Box,
    overlay: &adw::ToastOverlay,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title(&folder_name(root));
    group.set_description(Some(&root.display().to_string()));

    let remove = gtk::Button::from_icon_name("user-trash-symbolic");
    remove.add_css_class("flat");
    remove.set_valign(gtk::Align::Center);
    remove.set_tooltip_text(Some("Remove this root"));
    {
        let config = config.clone();
        let content = content.clone();
        let overlay = overlay.clone();
        let root = root.to_path_buf();
        remove.connect_clicked(move |_| {
            remove_entry(&config, &Entry::Root(root.clone()));
            save(&config.borrow());
            rebuild(&config, &content, &overlay);
            toast(&overlay, "Root removed");
        });
    }
    group.set_header_suffix(Some(&remove));

    if !root.is_dir() {
        group.add(&message_row(
            "Folder not found",
            &format!("{} is not available", root.display()),
        ));
        return group;
    }

    let children = direct_children(root);
    if children.is_empty() {
        group.add(&message_row(
            "No subfolders",
            "This folder has no folders inside it",
        ));
    } else {
        for child in &children {
            group.add(&build_row(child, false, config, content, overlay));
        }
    }

    group
}

/// One project row. Double-click opens it in a new VS Code window.
fn build_row(
    path: &Path,
    removable: bool,
    config: &Rc<RefCell<Config>>,
    content: &gtk::Box,
    overlay: &adw::ToastOverlay,
) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_title(&folder_name(path));
    row.set_subtitle(&path.display().to_string());
    row.set_tooltip_text(Some("Double-click to open in a new VS Code window"));

    // Double-click to open.
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
    {
        let path = path.to_path_buf();
        let overlay = overlay.clone();
        gesture.connect_pressed(move |_, n_press, _, _| {
            if n_press == 2 {
                match open_in_code(&path) {
                    Ok(()) => toast(&overlay, "Opening in VS Code…"),
                    Err(err) => {
                        toast(&overlay, &format!("Could not launch VS Code: {err}"))
                    }
                }
            }
        });
    }
    row.add_controller(gesture);

    let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    suffix.set_valign(gtk::Align::Center);

    let open = gtk::Button::from_icon_name("window-new-symbolic");
    open.add_css_class("flat");
    open.set_tooltip_text(Some("Open in VS Code"));
    {
        let path = path.to_path_buf();
        let overlay = overlay.clone();
        open.connect_clicked(move |_| {
            if let Err(err) = open_in_code(&path) {
                toast(&overlay, &format!("Could not launch VS Code: {err}"));
            }
        });
    }
    suffix.append(&open);

    if removable {
        let remove = gtk::Button::from_icon_name("user-trash-symbolic");
        remove.add_css_class("flat");
        remove.set_tooltip_text(Some("Remove this project"));
        {
            let config = config.clone();
            let content = content.clone();
            let overlay = overlay.clone();
            let path = path.to_path_buf();
            remove.connect_clicked(move |_| {
                remove_entry(&config, &Entry::Project(path.clone()));
                save(&config.borrow());
                rebuild(&config, &content, &overlay);
                toast(&overlay, "Project removed");
            });
        }
        suffix.append(&remove);
    }

    row.add_suffix(&suffix);
    row
}

fn message_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    row.set_activatable(false);
    row.add_css_class("dim-label");
    row
}

fn make_entry_button(label: &str, icon: &str) -> gtk::Button {
    let button = gtk::Button::new();
    let content = adw::ButtonContent::builder()
        .icon_name(icon)
        .label(label)
        .build();
    button.set_child(Some(&content));
    button
}

/// Open a native folder picker and hand the chosen path to `on_pick`.
fn choose_folder(
    window: &adw::ApplicationWindow,
    title: &str,
    on_pick: Rc<dyn Fn(PathBuf)>,
) {
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    dialog.select_folder(
        Some(window),
        None::<&gio::Cancellable>,
        move |result| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    on_pick.as_ref()(path);
                }
            }
        },
    );
}

fn toast(overlay: &adw::ToastOverlay, message: &str) {
    overlay.add_toast(adw::Toast::new(message));
}

fn open_in_code(path: &Path) -> std::io::Result<()> {
    Command::new("code")
        .arg("-n")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Direct children of `root` that are folders. No depth, no filtering.
fn direct_children(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(root) {
        Ok(read_dir) => read_dir
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort_by_key(|path| folder_name(path).to_lowercase());
    dirs
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

fn remove_entry(config: &Rc<RefCell<Config>>, entry: &Entry) {
    config.borrow_mut().entries.retain(|item| item != entry);
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("codedeck")
        .join("config.json")
}

fn load_config() -> Config {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => {
            let config = Config::default();
            save(&config);
            config
        }
    }
}

fn save(config: &Config) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(config) {
        let _ = std::fs::write(path, text);
    }
}

// ---------------------------------------------------------------------------
// Cloud backup: one secret GitHub Gist holding config.json, driven by `gh`.
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct CloudConfig {
    #[serde(default)]
    gist_id: Option<String>,
}

fn cloud_path() -> PathBuf {
    config_path().with_file_name("cloud.json")
}

fn load_cloud() -> CloudConfig {
    std::fs::read_to_string(cloud_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_cloud(cloud: &CloudConfig) {
    let path = cloud_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(cloud) {
        let _ = std::fs::write(path, text);
    }
}

fn normalize_gist_id(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

fn gh_output(args: &[&str]) -> Result<String, String> {
    let output = Command::new("gh")
        .args(args)
        .output()
        .map_err(|err| format!("could not run `gh`: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if err.is_empty() {
            Err(format!("`gh` exited with {}", output.status))
        } else {
            Err(err)
        }
    }
}

fn gh_api_patch_gist(id: &str, body: &str) -> Result<(), String> {
    let mut child = Command::new("gh")
        .args(["api", "-X", "PATCH", &format!("/gists/{id}"), "--input", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("could not run `gh`: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.as_bytes())
            .map_err(|err| format!("could not send data to `gh`: {err}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|err| format!("could not read `gh` output: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("`gh` exited with {}", output.status)
        } else {
            err
        })
    }
}

fn backup_to_gist() -> Result<String, String> {
    let config_file = config_path();
    let text = std::fs::read_to_string(&config_file)
        .map_err(|err| format!("could not read config: {err}"))?;
    let _: Config = serde_json::from_str(&text)
        .map_err(|err| format!("config is not valid JSON: {err}"))?;

    let mut cloud = load_cloud();

    if let Some(id) = cloud.gist_id.clone() {
        let body = serde_json::json!({
            "files": { "config.json": { "content": text } }
        })
        .to_string();
        gh_api_patch_gist(&id, &body)?;
        Ok(format!("Backup updated in gist {id}"))
    } else {
        let file = config_file
            .to_str()
            .ok_or_else(|| "config path is not valid UTF-8".to_string())?;
        let output = gh_output(&[
            "gist",
            "create",
            file,
            "--desc",
            "CodeDeck configuration (secret)",
        ])?;
        let id = normalize_gist_id(&output);
        if id.is_empty() || id.contains(char::is_whitespace) {
            return Err(format!("unexpected `gh` output: {output}"));
        }
        cloud.gist_id = Some(id.clone());
        save_cloud(&cloud);
        Ok(format!("Secret gist created: {output}"))
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_gist_id;

    #[test]
    fn extracts_gist_id_from_urls_and_ids() {
        assert_eq!(
            normalize_gist_id("https://gist.github.com/octocat/abc123"),
            "abc123"
        );
        assert_eq!(normalize_gist_id("abc123/"), "abc123");
        assert_eq!(normalize_gist_id("  abc123  "), "abc123");
        assert_eq!(normalize_gist_id(""), "");
    }
}

fn restore_from_gist(id: &str) -> Result<Config, String> {
    let text = gh_output(&["gist", "view", id, "--raw", "-f", "config.json"])?;
    let config: Config = serde_json::from_str(&text)
        .map_err(|err| format!("the gist does not contain a valid config: {err}"))?;
    save(&config);
    let mut cloud = load_cloud();
    cloud.gist_id = Some(id.to_string());
    save_cloud(&cloud);
    Ok(config)
}
