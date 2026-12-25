//! Makes the bubble window float on Umbriel without any compositor rule, for
//! when it cannot be a layer surface (see `layer`).
//!
//! Two hints, the same ones Shot It uses:
//! 1. The first launch is handed to `umbriel msg spawn-floating`, which places
//!    the first window that process maps as floating.
//! 2. The window is created non-resizable (fixed size hints), which Umbriel's
//!    opening policy also reads as floating.
//! As a last resort the window is looked up by pid and toggled if it still
//! came up tiled.

use std::env;
use std::process::{Command, Stdio};
use std::time::Duration;

use gtk::glib;

/// Set on the relaunched process so it does not hand itself over again.
const LAUNCH_ENV: &str = "CODEDECK_FLOATING_LAUNCH";

pub fn is_umbriel() -> bool {
    env::var("XDG_CURRENT_DESKTOP")
        .map(|desktop| {
            desktop.split(':').any(|name| {
                let name = name.trim();
                name.eq_ignore_ascii_case("umbriel") || name.eq_ignore_ascii_case("noctalia")
            })
        })
        .unwrap_or(false)
}

/// Hands this command line to an Umbriel spawn action (`spawn-floating` also
/// floats the first window it opens). Returns true when the compositor accepted
/// it; the caller must then exit without creating a window.
pub fn relaunch(action: &str, args: &[String]) -> bool {
    if !is_umbriel() || env::var_os(LAUNCH_ENV).is_some() {
        return false;
    }
    let Ok(executable) = env::current_exe() else {
        return false;
    };
    let Some(executable) = executable.to_str() else {
        return false;
    };
    let mut words = vec!["env".to_string(), quote(&format!("{LAUNCH_ENV}=1")), quote(executable)];
    words.extend(args.iter().map(|arg| quote(arg)));
    Command::new("umbriel")
        .args(["msg", action, &words.join(" ")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Ids of this process's windows that Umbriel shows as tiled.
fn tiled_own_windows(json: &str, pid: u32) -> Vec<String> {
    let Ok(serde_json::Value::Array(windows)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    windows
        .iter()
        .filter(|window| window["pid"].as_u64() == Some(u64::from(pid)))
        .filter(|window| window["floating"].as_bool() == Some(false))
        .filter_map(|window| window["id"].as_str().map(str::to_string))
        .collect()
}

/// Fallback after the window is mapped: float it if it is still tiled.
pub fn ensure_floating() {
    if !is_umbriel() {
        return;
    }
    attempt(0);
}

fn attempt(count: u32) {
    glib::timeout_add_local_once(Duration::from_millis(150), move || {
        let output = Command::new("umbriel")
            .args(["windows", "--json"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(output) = output else { return };
        let json = String::from_utf8_lossy(&output.stdout);
        let tiled = tiled_own_windows(&json, std::process::id());
        if tiled.is_empty() {
            // Not mapped yet (nothing listed) or already floating.
            if count < 6 && !json.contains(&format!("\"pid\": {}", std::process::id())) {
                attempt(count + 1);
            }
            return;
        }
        for id in tiled {
            let _ = Command::new("umbriel")
                .args(["msg", "window-toggle-floating", &id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    });
}

/// Where this process's window sits inside the usable area of its output, as
/// fractions of the area (0.0 top/left, 1.0 bottom/right). Wayland clients
/// cannot read their own position, so this asks Umbriel.
pub fn position_in_output() -> Option<(f64, f64)> {
    if !is_umbriel() {
        return None;
    }
    let windows = umbriel_output(&["windows", "--json"])?;
    let outputs = umbriel_output(&["outputs"])?;
    let pid = u64::from(std::process::id());
    let windows: serde_json::Value = serde_json::from_str(&windows).ok()?;
    let window = windows
        .as_array()?
        .iter()
        .find(|window| window["pid"].as_u64() == Some(pid))?;
    let center_x = window["x"].as_f64()? + window["w"].as_f64()? / 2.0;
    let center_y = window["y"].as_f64()? + window["h"].as_f64()? / 2.0;
    let area = usable_area(&outputs, window["output"].as_str()?)?;
    Some((
        ((center_x - area.0) / area.2).clamp(0.0, 1.0),
        ((center_y - area.1) / area.3).clamp(0.0, 1.0),
    ))
}

fn umbriel_output(args: &[&str]) -> Option<String> {
    let output = Command::new("umbriel")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `(x, y, width, height)` of the "Usable area: WxH+X+Y" line of one output
/// in `umbriel outputs`.
fn usable_area(outputs: &str, name: &str) -> Option<(f64, f64, f64, f64)> {
    let mut in_output = false;
    for line in outputs.lines() {
        if !line.starts_with(' ') {
            in_output = line.split_whitespace().next() == Some(name);
        } else if in_output {
            if let Some(rest) = line.trim().strip_prefix("Usable area:") {
                let rest = rest.trim();
                let (size, offset) = rest.split_once('+')?;
                let (w, h) = size.split_once('x')?;
                let (x, y) = offset.split_once('+')?;
                return Some((
                    x.parse().ok()?,
                    y.parse().ok()?,
                    w.parse().ok()?,
                    h.parse().ok()?,
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_only_own_tiled_windows() {
        let json = r#"[
          {"id":"a1","pid":100,"floating":false,"title":"CodeDeck"},
          {"id":"b2","pid":100,"floating":true,"title":"CodeDeck"},
          {"id":"c3","pid":200,"floating":false,"title":"Other"}
        ]"#;
        assert_eq!(tiled_own_windows(json, 100), vec!["a1".to_string()]);
        assert!(tiled_own_windows("not json", 100).is_empty());
    }

    #[test]
    fn reads_the_usable_area_of_the_right_output() {
        let outputs = "DP-1 \"Monitor\"\n  Enabled: yes\n  Usable area: 2560x1386+0+54\nHDMI-A-1 \"TV\"\n  Position: 2560,0\n  Usable area: 1920x1026+2560+54\n";
        assert_eq!(usable_area(outputs, "HDMI-A-1"), Some((2560.0, 54.0, 1920.0, 1026.0)));
        assert_eq!(usable_area(outputs, "DP-1"), Some((0.0, 54.0, 2560.0, 1386.0)));
        assert_eq!(usable_area(outputs, "eDP-1"), None);
    }

    #[test]
    fn quotes_single_quotes_for_the_shell() {
        assert_eq!(quote("a'b"), "'a'\\''b'");
    }
}
