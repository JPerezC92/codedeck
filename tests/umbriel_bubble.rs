//! Runs CodeDeck in a throwaway headless Umbriel session, away from the
//! desktop the tests are started from.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// Runs `script` inside its own session, with `$CODEDECK` naming the binary and
/// a new directory as `$HOME`. Returns what the script left in `files`.
fn session<const N: usize>(name: &str, script: &str, files: [&str; N]) -> ([String; N], String) {
    let dir = std::env::temp_dir().join(format!("codedeck-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("umbriel.toml"), "[general]\nxwayland = false\n").unwrap();
    fs::write(
        dir.join("session.sh"),
        format!("cd \"$HOME\"\n{script}\nkill \"$PPID\"\n"),
    )
    .unwrap();

    // `timeout` signals the whole group, so a stuck session leaves nothing.
    let run = Command::new("timeout")
        .args([
            "30",
            "dbus-run-session",
            "--",
            "umbriel",
            "-c",
            "umbriel.toml",
            "-s",
            "sh session.sh",
        ])
        .current_dir(&dir)
        .env("CODEDECK", env!("CARGO_BIN_EXE_codedeck"))
        .env("HOME", &dir)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("XDG_CURRENT_DESKTOP", "umbriel")
        .env("GDK_BACKEND", "wayland")
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("UMBRIEL_SOCKET")
        .output()
        .expect("dbus-run-session should be installed");

    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    let contents = files.map(|file| fs::read_to_string(dir.join(file)));
    fs::remove_dir_all(&dir).unwrap();
    (contents.map(|text| text.expect(&log)), log)
}

// Intent: only the circle shows. Umbriel draws a border and a shadow around
// everything it lists as a window, never around a layer.
#[test]
#[ignore = "needs Umbriel and dbus-run-session"]
fn umbriel_shows_the_bubble_without_a_window_frame() {
    let ([layers, windows], log) = session(
        "bubble",
        r#""$CODEDECK" bubble
for _ in $(seq 100); do
  umbriel layers > layers
  umbriel windows --json > windows
  grep -q -e codedeck-bubble layers -e CodeDeck.Bubble windows && break
  sleep 0.1
done"#,
        ["layers", "windows"],
    );

    assert!(layers.contains("top\tcodedeck-bubble"), "{log}");
    assert_eq!(windows.trim(), "[]");
}

// Intent: there is no main window. `codedeck` shows the bubble, and running it
// again, which activates the running application over D-Bus, adds no other.
#[test]
#[ignore = "needs Umbriel, dbus-run-session and gdbus"]
fn codedeck_without_arguments_keeps_one_bubble_and_no_window() {
    // GTK exports each window of an application, layer surfaces included, as a
    // numbered node as soon as it exists, and `Activate` replies after it was
    // handled.
    let ([exported, layers, windows], log) = session(
        "no-window",
        r#"app="--session --dest io.github.jperez.CodeDeck.Bubble --object-path /io/github/jperez/CodeDeck/Bubble"
"$CODEDECK" &
for _ in $(seq 100); do
  gdbus introspect $app/window 2>/dev/null | grep -q 'node [0-9]' && break
  sleep 0.1
done
gdbus introspect $app/window | grep -q 'node [0-9]' &&
  gdbus call $app --method org.freedesktop.Application.Activate '{}' &&
  gdbus introspect $app/window > exported
umbriel layers > layers
umbriel windows --json > windows"#,
        ["exported", "layers", "windows"],
    );

    let bubbles = exported
        .lines()
        .filter_map(|line| line.trim().strip_prefix("node "))
        .filter(|node| node.starts_with(|c: char| c.is_ascii_digit()))
        .count();
    assert_eq!(bubbles, 1, "{exported}{log}");
    assert!(layers.contains("top\tcodedeck-bubble"), "{layers}{log}");
    assert_eq!(windows.trim(), "[]");
}
