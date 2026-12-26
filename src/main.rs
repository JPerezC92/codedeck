use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;
use serde::{Deserialize, Serialize};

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
    /// Maps a project path to the UUID of the filesystem that holds it. It lets
    /// CodeDeck find and mount the right volume when the path is not available.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    volume_ids: HashMap<String, String>,
}

mod bubble;
mod cli;
mod floating;
mod layer;

fn main() {
    // Headless modes must never touch GTK: they run from a shell or a bar
    // plugin where no display may be available.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::run(&args) {
        std::process::exit(code);
    }
    // `codedeck` and `codedeck bubble` are the same program: the bubble.
    std::process::exit(bubble::run(&args));
}

// ---------------------------------------------------------------------------
// Mounting volumes through udisks2.
//
// A project can live on a disk that is not mounted yet (external drives,
// internal NTFS partitions...). VS Code cannot mount it, so asking `code` to
// open the path would just create an empty window. Before launching the editor,
// ask udisks2 to mount the volume. The call is made with
// ALLOW_INTERACTIVE_AUTHORIZATION so polkit shows the system password dialog.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct VolumeInfo {
    object_path: String,
    device: String,
    uuid: String,
    label: String,
    size: u64,
    mount_points: Vec<String>,
}

/// Volumes that could hold `path`: the one recorded for it, or else an
/// unmounted volume whose label matches the media folder name in the path.
fn volume_candidates(path: &Path, config: &Config, volumes: &[VolumeInfo]) -> Vec<VolumeInfo> {
    if let Some(uuid) = config.volume_ids.get(&path_key(path)) {
        volumes
            .iter()
            .filter(|volume| &volume.uuid == uuid)
            .cloned()
            .collect()
    } else if let Some(name) = media_volume_name(path) {
        volumes
            .iter()
            .filter(|volume| volume.mount_points.is_empty())
            .filter(|volume| label_matches(&name, &volume.label))
            .cloned()
            .collect()
    } else {
        Vec::new()
    }
}

/// Enumerate udisks2 filesystems (block devices with a filesystem on them).
fn udisks_volumes() -> Result<Vec<VolumeInfo>, String> {
    let manager = gio::DBusObjectManagerClient::for_bus_sync(
        gio::BusType::System,
        gio::DBusObjectManagerClientFlags::NONE,
        "org.freedesktop.UDisks2",
        "/org/freedesktop/UDisks2",
        None::<&gio::Cancellable>,
    )
    .map_err(|err| err.message().to_string())?;

    let mut volumes = Vec::new();
    for object in manager.objects() {
        let Some(filesystem) = gio::prelude::DBusObjectExt::interface(
            &object,
            "org.freedesktop.UDisks2.Filesystem",
        )
        .and_then(|interface| interface.downcast::<gio::DBusProxy>().ok())
        else {
            continue;
        };
        let Some(block) = gio::prelude::DBusObjectExt::interface(
            &object,
            "org.freedesktop.UDisks2.Block",
        )
        .and_then(|interface| interface.downcast::<gio::DBusProxy>().ok())
        else {
            continue;
        };

        let id_type = property_string(&block, "IdType");
        if id_type.is_empty() {
            continue;
        }

        volumes.push(VolumeInfo {
            object_path: object.object_path().to_string(),
            device: property_string(&block, "Device"),
            uuid: property_string(&block, "IdUUID"),
            label: property_string(&block, "IdLabel"),
            size: block
                .cached_property("Size")
                .and_then(|value| value.get::<u64>())
                .unwrap_or(0),
            mount_points: filesystem
                .cached_property("MountPoints")
                .and_then(|value| value.get::<Vec<Vec<u8>>>())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|bytes| {
                    let end = bytes
                        .iter()
                        .position(|byte| *byte == 0)
                        .unwrap_or(bytes.len());
                    String::from_utf8(bytes[..end].to_vec()).ok()
                })
                .collect(),
        });
    }

    volumes.sort_by(|a, b| a.device.cmp(&b.device));
    Ok(volumes)
}

fn property_string(proxy: &gio::DBusProxy, name: &str) -> String {
    proxy
        .cached_property(name)
        .and_then(|value| value.get::<String>())
        .unwrap_or_default()
}

fn display_label(volume: &VolumeInfo) -> String {
    if volume.label.is_empty() {
        volume.device.clone()
    } else {
        volume.label.clone()
    }
}

fn human_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes == 0 {
        "unknown size".to_string()
    } else if bytes as f64 >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Map a path to the udisks2 volume that holds it, when it is currently mounted.
fn mounted_volume_for(path: &Path, volumes: &[VolumeInfo]) -> Option<VolumeInfo> {
    volumes
        .iter()
        .filter(|volume| {
            volume
                .mount_points
                .iter()
                .any(|mount_point| path.starts_with(mount_point))
        })
        .max_by_key(|volume| {
            volume
                .mount_points
                .iter()
                .filter(|mount_point| path.starts_with(mount_point))
                .map(|mount_point| mount_point.len())
                .max()
                .unwrap_or(0)
        })
        .cloned()
}

/// Remember the UUID of the volume that holds `path` so future opens can mount
/// exactly that volume, even when several disks share the same label.
fn remember_volume(path: &Path) {
    let config = cli::read_config();
    let is_saved_project = config
        .entries
        .iter()
        .any(|entry| matches!(entry, Entry::Project(saved) if saved == path));
    if !is_saved_project || config.volume_ids.contains_key(&path_key(path)) {
        return;
    }

    if let Ok(volumes) = udisks_volumes() {
        if let Some(volume) = mounted_volume_for(path, &volumes) {
            remember_uuid(path, &volume.uuid);
        }
    }
}

fn remember_uuid(path: &Path, uuid: &str) {
    if uuid.is_empty() {
        return;
    }
    // A UUID that cannot be saved only costs a disk choice on a later open.
    let _ = edit_config(&config_path(), |config| {
        let previous = config.volume_ids.insert(path_key(path), uuid.to_string());
        Ok(previous.as_deref() != Some(uuid))
    });
}

/// `/run/media/<user>/<name>/...` or `/media/<user>/<name>/...` -> `<name>`.
fn media_volume_name(path: &Path) -> Option<String> {
    let rest = path
        .strip_prefix("/run/media")
        .or_else(|_| path.strip_prefix("/media"))
        .ok()?;
    let mut components = rest.components();
    let _user = components.next()?;
    let name = components.next()?;
    Some(name.as_os_str().to_string_lossy().into_owned())
}

/// `<prefix>/<user>/<name>` for a path under the standard media directories.
fn media_mount_root(path: &Path) -> Option<PathBuf> {
    let prefix = if path.starts_with("/run/media") {
        Path::new("/run/media")
    } else if path.starts_with("/media") {
        Path::new("/media")
    } else {
        return None;
    };

    let rest = path.strip_prefix(prefix).ok()?;
    let mut components = rest.components();
    let user = components.next()?;
    let name = components.next()?;
    Some(prefix.join(user.as_os_str()).join(name.as_os_str()))
}

/// When a volume is mounted, udisks may choose a different mount point than the
/// saved one (for example `PENDIENTE1` vs `PENDIENTE`). Rebuild the path using
/// the relative subfolder that was saved.
fn target_after_mount(saved_path: &Path, mount_point: &str) -> PathBuf {
    let Some(saved_root) = media_mount_root(saved_path) else {
        return saved_path.to_path_buf();
    };
    let Ok(relative) = saved_path.strip_prefix(&saved_root) else {
        return saved_path.to_path_buf();
    };
    Path::new(mount_point).join(relative)
}

/// Mount point names are the label plus an optional numeric suffix chosen by
/// udisks2 when several volumes share the same label (`PENDIENTE`, `PENDIENTE1`).
fn label_matches(name: &str, label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if name == label {
        return true;
    }
    match name.strip_prefix(label) {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

fn friendly_mount_error(err: &glib::Error) -> String {
    let message = err.message();
    if message.contains("NotAuthorized") {
        "authentication was cancelled or not authorized".to_string()
    } else {
        message.to_string()
    }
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

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("codedeck")
        .join("config.json")
}

/// Serializes this process's threads only: another process, such as
/// `codedeck open`, can still save between a read and the write that follows.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// The config as it is on disk: its text, `None` when there is no file yet, and
/// what it holds. A file that cannot be parsed is an error, so it is never
/// overwritten.
fn read_saved(file: &Path) -> Result<(Option<String>, Config), String> {
    match std::fs::read_to_string(file) {
        Ok(text) => {
            let config = serde_json::from_str(&text).map_err(|err| {
                format!("{} is not valid, so nothing was saved: {err}", file.display())
            })?;
            Ok((Some(text), config))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((None, Config::default())),
        Err(err) => Err(format!("could not read {}: {err}", file.display())),
    }
}

/// Applies `edit` to the config as it is on disk now and saves it when `edit`
/// answers true.
fn edit_config(
    file: &Path,
    edit: impl FnOnce(&mut Config) -> Result<bool, String>,
) -> Result<(), String> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_, mut config) = read_saved(file)?;
    if edit(&mut config)? {
        save(file, &config)?;
    }
    Ok(())
}

/// Saves `config` over the file only while it still reads as `before`.
fn replace_config(file: &Path, before: Option<&str>, config: &Config) -> Result<(), String> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if read_saved(file)?.0.as_deref() != before {
        return Err("the list changed meanwhile, so it was not replaced".to_string());
    }
    save(file, config)
}

fn save(file: &Path, config: &Config) -> Result<(), String> {
    serde_json::to_string_pretty(config)
        .map_err(std::io::Error::from)
        .and_then(|text| write_whole(file, &text))
        .map_err(|err| format!("could not save {}: {err}", file.display()))
}

/// Writes beside `file` and renames over it, so a full disk or a process killed
/// mid-write leaves the previous contents.
fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = link_destination(file)?;
    let temp = temp_beside(&file);
    // Exclusive: a file or link already under that name is not ours to
    // truncate, follow or remove.
    let mut out = std::fs::File::create_new(&temp)?;
    let written = (|| {
        if let Ok(saved) = std::fs::metadata(&file) {
            out.set_permissions(saved.permissions())?;
        }
        out.write_all(text.as_bytes())?;
        out.sync_all()?;
        std::fs::rename(&temp, &file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

fn temp_beside(file: &Path) -> PathBuf {
    file.with_extension(format!("tmp{}", std::process::id()))
}

/// The file a chain of symlinks names, which need not exist yet. Renaming over
/// a link would replace the link itself; `canonicalize` fails on a missing
/// target.
fn link_destination(file: &Path) -> std::io::Result<PathBuf> {
    let mut file = file.to_path_buf();
    // The kernel gives up after 40 links too.
    for _ in 0..40 {
        if !file.is_symlink() {
            return Ok(file);
        }
        let target = std::fs::read_link(&file)?;
        file = file.parent().unwrap_or(Path::new("")).join(target);
    }
    Err(std::io::Error::other("too many symbolic links"))
}

fn create_missing_config(file: &Path) -> Result<(), String> {
    edit_config(file, |_| Ok(!file.exists()))
}

fn add_entry(file: &Path, entry: Entry) -> Result<(), String> {
    edit_config(file, |config| {
        if config.entries.contains(&entry) {
            return Err("That folder is already in the list".to_string());
        }
        config.entries.push(entry);
        Ok(true)
    })
}

fn remove_entry(file: &Path, entry: &Entry) -> Result<(), String> {
    edit_config(file, |config| {
        config.entries.retain(|item| item != entry);
        Ok(true)
    })
}

/// The folder named by text pasted or typed by hand: an absolute path, one
/// starting with `~`, either of them in quotes, or a `file://` address.
fn parse_folder_input(input: &str, home: &Path) -> Result<PathBuf, String> {
    let mut text = input.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            text = inner;
            break;
        }
    }
    if text.is_empty() {
        return Err("Paste a folder path first".to_string());
    }

    let path = if text.starts_with("file://") {
        gio::File::for_uri(text)
            .path()
            .ok_or_else(|| format!("{text} is not a folder on this computer"))?
    } else if text == "~" {
        home.to_path_buf()
    } else if let Some(rest) = text.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(text)
    };
    if !path.is_absolute() {
        return Err("Enter a full path, such as ~/Projects/app".to_string());
    }
    // Drops a trailing slash, which would end up in the saved file.
    let path: PathBuf = path.components().collect();
    if !path.is_dir() {
        let problem = if path.exists() { "Not a folder" } else { "Folder not found" };
        return Err(format!("{problem}: {}", path.display()));
    }
    Ok(path)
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
    if let Ok(text) = serde_json::to_string_pretty(cloud) {
        let _ = write_whole(&cloud_path(), &text);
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

/// `before` is the config text when the restore was confirmed.
fn restore_from_gist(id: &str, before: Option<&str>) -> Result<(), String> {
    let text = gh_output(&["gist", "view", id, "--raw", "-f", "config.json"])?;
    let config: Config = serde_json::from_str(&text)
        .map_err(|err| format!("the gist does not contain a valid config: {err}"))?;
    replace_config(&config_path(), before, &config)?;
    let mut cloud = load_cloud();
    cloud.gist_id = Some(id.to_string());
    save_cloud(&cloud);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        add_entry, label_matches, media_mount_root, media_volume_name, normalize_gist_id,
        parse_folder_input, read_saved, remove_entry, replace_config, target_after_mount,
        temp_beside, udisks_volumes, Config, Entry,
    };
    use std::path::{Path, PathBuf};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("codedeck-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Intent: pasting a path adds a folder, and says so when it cannot.
    #[test]
    fn reads_a_pasted_folder_path() {
        let home = temp_dir("paste");
        let app = home.join("Projects/client app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(home.join("notes.txt"), "text").unwrap();
        let full = app.display().to_string();
        for input in [
            full.clone(),
            format!("  {full}/\n"),
            format!("'{full}'"),
            "\"~/Projects/client app\"".to_string(),
            format!("file://{}", full.replace(' ', "%20")),
        ] {
            assert_eq!(parse_folder_input(&input, &home), Ok(app.clone()), "{input}");
        }
        assert_eq!(parse_folder_input("~", &home), Ok(home.clone()));
        for (input, problem) in [
            ("  ", "Paste a folder path first"),
            ("Projects/client app", "Enter a full path"),
            ("~/Projects/missing", "Folder not found"),
            ("~/notes.txt", "Not a folder"),
        ] {
            let error = parse_folder_input(input, &home).unwrap_err();
            assert!(error.starts_with(problem), "{input}: {error}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    // Intent: each change reads, modifies and saves config.json in its current
    // format, so a change made meanwhile is not overwritten.
    #[test]
    fn a_change_keeps_what_was_saved_meanwhile() {
        let dir = temp_dir("edit");
        let file = dir.join("config.json");
        add_entry(&file, Entry::Root("/home/u/Projects".into())).unwrap();
        std::fs::write(
            &file,
            r#"{"entries":[{"kind":"root","path":"/home/u/Projects"},{"kind":"project","path":"/home/u/solo"}],"volume_ids":{"/home/u/solo":"26EADE20"}}"#,
        )
        .unwrap();
        add_entry(&file, Entry::Project("/home/u/other".into())).unwrap();
        remove_entry(&file, &Entry::Root("/home/u/Projects".into())).unwrap();
        assert_eq!(
            add_entry(&file, Entry::Project("/home/u/solo".into())),
            Err("That folder is already in the list".to_string())
        );
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({
                "entries": [
                    { "kind": "project", "path": "/home/u/solo" },
                    { "kind": "project", "path": "/home/u/other" }
                ],
                "volume_ids": { "/home/u/solo": "26EADE20" }
            })
        );

        std::fs::write(&file, "{ broken").unwrap();
        assert!(add_entry(&file, Entry::Root("/home/u/new".into())).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Intent: restoring never discards a change saved while `gh` was answering,
    // nor overwrites a file that is not valid.
    #[test]
    fn a_restore_leaves_a_list_that_changed_meanwhile() {
        let dir = temp_dir("restore");
        let file = dir.join("config.json");
        add_entry(&file, Entry::Project("/home/u/solo".into())).unwrap();
        let (before, _) = read_saved(&file).unwrap();
        let backup: Config =
            serde_json::from_str(r#"{"entries":[{"kind":"root","path":"/home/u/Projects"}]}"#)
                .unwrap();

        add_entry(&file, Entry::Project("/home/u/other".into())).unwrap();
        let changed = std::fs::read_to_string(&file).unwrap();
        assert!(replace_config(&file, before.as_deref(), &backup).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);

        std::fs::write(&file, "{ broken").unwrap();
        assert!(replace_config(&file, Some("{ broken"), &backup).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");

        std::fs::write(&file, &changed).unwrap();
        replace_config(&file, Some(&changed), &backup).unwrap();
        assert_eq!(read_saved(&file).unwrap().1.entries, backup.entries);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Intent: saving keeps a linked config linked, even before its target
    // exists, and never writes through or removes a file that is not its own.
    #[test]
    fn a_save_follows_links_and_touches_no_other_file() {
        let dir = temp_dir("links");
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let file = dir.join("config.json");
        let target = dir.join("dotfiles/codedeck.json");
        std::os::unix::fs::symlink("dotfiles/codedeck.json", &file).unwrap();
        add_entry(&file, Entry::Project("/home/u/solo".into())).unwrap();
        assert!(file.is_symlink());
        assert_eq!(
            read_saved(&target).unwrap().1.entries,
            [Entry::Project("/home/u/solo".into())]
        );

        let other = dir.join("other.txt");
        std::fs::write(&other, "keep").unwrap();
        let taken = temp_beside(&target);
        std::os::unix::fs::symlink(&other, &taken).unwrap();
        assert!(add_entry(&file, Entry::Project("/home/u/more".into())).is_err());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");
        assert!(taken.is_symlink());
        std::fs::remove_dir_all(&dir).unwrap();
    }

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

    #[test]
    fn finds_media_volume_name_and_root() {
        let path = Path::new("/run/media/jperez/PENDIENTE1/Belcorp/tickets");
        assert_eq!(media_volume_name(path).as_deref(), Some("PENDIENTE1"));
        assert_eq!(
            media_mount_root(path),
            Some(PathBuf::from("/run/media/jperez/PENDIENTE1"))
        );

        let path = Path::new("/media/jperez/DISK/project");
        assert_eq!(media_volume_name(path).as_deref(), Some("DISK"));
        assert_eq!(
            media_mount_root(path),
            Some(PathBuf::from("/media/jperez/DISK"))
        );

        assert_eq!(media_volume_name(Path::new("/home/jperez/project")), None);
    }

    #[test]
    fn rebuilds_path_with_the_actual_mount_point() {
        let saved = Path::new("/run/media/jperez/PENDIENTE1/Belcorp/tickets");
        assert_eq!(
            target_after_mount(saved, "/run/media/jperez/PENDIENTE1"),
            PathBuf::from("/run/media/jperez/PENDIENTE1/Belcorp/tickets")
        );
        assert_eq!(
            target_after_mount(saved, "/run/media/jperez/PENDIENTE"),
            PathBuf::from("/run/media/jperez/PENDIENTE/Belcorp/tickets")
        );
    }

    #[test]
    fn matches_labels_with_udisks_numeric_suffix() {
        assert!(label_matches("PENDIENTE", "PENDIENTE"));
        assert!(label_matches("PENDIENTE1", "PENDIENTE"));
        assert!(label_matches("PENDIENTE12", "PENDIENTE"));
        assert!(!label_matches("PENDIENTEX", "PENDIENTE"));
        assert!(!label_matches("PENDIENTE1", "PENDIENTE2"));
        assert!(!label_matches("PENDIENTE1", ""));
    }

    #[test]
    #[ignore = "needs a running system bus with udisks2"]
    fn lists_udisks_volumes() {
        let volumes = udisks_volumes().expect("udisks2 should be available");
        for volume in &volumes {
            println!(
                "{} uuid={} label={} mounted={:?}",
                volume.device, volume.uuid, volume.label, volume.mount_points
            );
        }
        assert!(!volumes.is_empty());
    }
}
