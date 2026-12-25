//! Headless modes: `codedeck list --json` and `codedeck open <path>`.
//!
//! They exist so other tools (the Noctalia plugin, scripts) can use CodeDeck's
//! saved projects and its mount-then-open logic without creating a window.
//! Nothing here touches GTK or a display.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::Serialize;

use crate::{
    direct_children, folder_name, gio, glib, open_in_code, remember_uuid, remember_volume,
    target_after_mount, udisks_volumes, volume_candidates, Config, Entry,
};
use gio::prelude::*;

const USAGE: &str = "\
Usage:
  codedeck                 open the window
  codedeck list --json     print saved roots and projects as JSON
  codedeck open <path>     open a project in VS Code, mounting its disk first if needed
";

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Listing {
    pub roots: Vec<RootInfo>,
    pub projects: Vec<ProjectInfo>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct RootInfo {
    pub path: PathBuf,
    pub available: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct ProjectInfo {
    pub name: String,
    pub path: PathBuf,
    /// `false` when the folder is missing, typically because its disk is not mounted.
    pub available: bool,
    /// The root that contains it; `None` for a project added by hand.
    pub root: Option<PathBuf>,
}

/// Runs a headless command. Returns `None` when the arguments name none, so
/// the caller starts the window.
pub fn run(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("list") => Some(run_list(&args[1..])),
        Some("open") => Some(run_open(&args[1..])),
        Some("help" | "--help" | "-h") => {
            print!("{USAGE}");
            Some(0)
        }
        _ => None,
    }
}

fn run_list(args: &[String]) -> i32 {
    if args != ["--json"] {
        eprint!("{USAGE}");
        return 2;
    }
    let config = read_config();
    match serde_json::to_string(&build_listing(&config)) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(err) => {
            eprintln!("codedeck: could not encode the list: {err}");
            1
        }
    }
}

fn run_open(args: &[String]) -> i32 {
    let [path] = args else {
        eprint!("{USAGE}");
        return 2;
    };
    match open_path(PathBuf::from(path)) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("codedeck: {message}");
            1
        }
    }
}

/// Unlike the window's loader, this never creates the config file.
pub fn read_config() -> Config {
    std::fs::read_to_string(crate::config_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn build_listing(config: &Config) -> Listing {
    let mut listing = Listing { roots: Vec::new(), projects: Vec::new() };
    for entry in &config.entries {
        match entry {
            Entry::Root(root) => {
                listing.roots.push(RootInfo { path: root.clone(), available: root.is_dir() });
                for child in direct_children(root) {
                    listing.projects.push(ProjectInfo {
                        name: folder_name(&child),
                        available: true,
                        path: child,
                        root: Some(root.clone()),
                    });
                }
            }
            Entry::Project(path) => listing.projects.push(ProjectInfo {
                name: folder_name(path),
                available: path.is_dir(),
                path: path.clone(),
                root: None,
            }),
        }
    }
    listing
}

pub(crate) fn open_path(path: PathBuf) -> Result<(), String> {
    let config = Rc::new(RefCell::new(read_config()));

    if path.is_dir() {
        remember_volume(&path, &config);
        return launch(&path);
    }

    let volumes = udisks_volumes().map_err(|err| {
        format!("the folder is not available and udisks2 could not be queried: {err}")
    })?;
    let candidates = volume_candidates(&path, &config.borrow(), &volumes);
    let volume = match candidates.as_slice() {
        [] => {
            return Err(format!(
                "{} is not available and no disk with that folder could be found",
                path.display()
            ))
        }
        [volume] => volume.clone(),
        several => {
            let devices: Vec<&str> = several.iter().map(|v| v.device.as_str()).collect();
            return Err(format!(
                "{} could be on several disks ({}); open it once from the CodeDeck window to pick one",
                path.display(),
                devices.join(", ")
            ));
        }
    };

    // The disk may already be mounted under another name; udisks2 would answer
    // AlreadyMounted, so look for the folder at the existing mount points.
    for mount_point in &volume.mount_points {
        let target = target_after_mount(&path, mount_point);
        if target.is_dir() {
            remember_uuid(&config, &path, &volume.uuid);
            return launch(&target);
        }
    }
    if !volume.mount_points.is_empty() {
        return Err(format!(
            "{} is already mounted at {}, but {} was not found there",
            volume.device,
            volume.mount_points.join(", "),
            path.display()
        ));
    }

    let proxy = gio::DBusProxy::for_bus_sync(
        gio::BusType::System,
        gio::DBusProxyFlags::NONE,
        None,
        "org.freedesktop.UDisks2",
        &volume.object_path,
        "org.freedesktop.UDisks2.Filesystem",
        None::<&gio::Cancellable>,
    )
    .map_err(|err| format!("could not talk to udisks2 for {}: {}", volume.device, err.message()))?;

    let options = glib::VariantDict::new(None);
    options.insert("auth.no_user_interaction", false);
    let parameters = glib::Variant::tuple_from_iter([options.end()]);

    let reply = proxy
        .call_sync(
            "Mount",
            Some(&parameters),
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            600_000,
            None::<&gio::Cancellable>,
        )
        .map_err(|err| format!("could not mount {}: {}", volume.device, mount_error(&err)))?;

    let mount_point = reply.child_value(0).get::<String>().unwrap_or_default();
    let target = target_after_mount(&path, &mount_point);
    if !target.is_dir() {
        return Err(format!(
            "{} was mounted at {}, but {} is still not available",
            volume.device,
            mount_point,
            target.display()
        ));
    }
    remember_uuid(&config, &path, &volume.uuid);
    launch(&target)
}

fn launch(path: &Path) -> Result<(), String> {
    open_in_code(path).map_err(|err| format!("could not launch VS Code: {err}"))
}

fn mount_error(err: &glib::Error) -> String {
    crate::friendly_mount_error(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("codedeck-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lists_root_children_sorted_and_direct_projects() {
        let base = temp_dir("list");
        let root = base.join("work");
        for name in ["beta", "Alpha"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("notes.txt"), "not a folder").unwrap();
        let direct = base.join("solo");
        std::fs::create_dir_all(&direct).unwrap();
        let gone = base.join("unmounted-disk/tickets");

        let config = Config {
            entries: vec![
                Entry::Root(root.clone()),
                Entry::Project(direct.clone()),
                Entry::Project(gone.clone()),
                Entry::Root(base.join("missing-root")),
            ],
            ..Config::default()
        };
        let listing = build_listing(&config);

        let names: Vec<&str> = listing.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "beta", "solo", "tickets"]);
        assert_eq!(listing.projects[0].root.as_deref(), Some(root.as_path()));
        assert_eq!(listing.projects[2].root, None);
        assert!(listing.projects[2].available);
        assert!(!listing.projects[3].available);
        assert_eq!(
            listing.roots,
            vec![
                RootInfo { path: root, available: true },
                RootInfo { path: base.join("missing-root"), available: false },
            ]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn json_shape_is_what_the_plugin_reads() {
        let listing = Listing {
            roots: vec![],
            projects: vec![ProjectInfo {
                name: "tickets".into(),
                path: "/run/media/u/D/tickets".into(),
                available: false,
                root: None,
            }],
        };
        assert_eq!(
            serde_json::to_string(&listing).unwrap(),
            r#"{"roots":[],"projects":[{"name":"tickets","path":"/run/media/u/D/tickets","available":false,"root":null}]}"#
        );
    }

    #[test]
    fn unknown_arguments_start_the_window() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&["--gapplication-service".to_string()]), None);
    }

    #[test]
    fn bad_usage_exits_with_two() {
        assert_eq!(run(&["list".to_string()]), Some(2));
        assert_eq!(run(&["open".to_string()]), Some(2));
    }
}
