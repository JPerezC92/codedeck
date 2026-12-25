//! Runs the bubble in a throwaway headless Umbriel session, away from the
//! desktop the tests are started from.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

// From the ask to remove the square around the bubble: Umbriel draws a border
// and a shadow around everything it lists as a window, never around a layer.
#[test]
#[ignore = "needs Umbriel and dbus-run-session"]
fn umbriel_shows_the_bubble_without_a_window_frame() {
    let dir = std::env::temp_dir().join(format!("codedeck-umbriel-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("umbriel.toml"), "[general]\nxwayland = false\n").unwrap();
    fs::write(
        dir.join("session.sh"),
        r#"cd "$HOME"
"$CODEDECK" bubble
for _ in $(seq 100); do
  umbriel layers > layers
  umbriel windows --json > windows
  grep -q -e codedeck-bubble layers -e CodeDeck.Bubble windows && break
  sleep 0.1
done
kill "$PPID"
"#,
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
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("UMBRIEL_SOCKET")
        .output()
        .expect("dbus-run-session should be installed");

    let layers = fs::read_to_string(dir.join("layers"));
    let windows = fs::read_to_string(dir.join("windows"));
    let log = String::from_utf8_lossy(&run.stderr);
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        layers.expect(&log).contains("top\tcodedeck-bubble"),
        "{log}"
    );
    assert_eq!(windows.unwrap().trim(), "[]");
}
