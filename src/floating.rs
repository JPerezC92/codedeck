//! Makes the bubble window float on Umbriel without any compositor rule.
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

/// Hands this command line to `spawn-floating`. Returns true when the compositor
/// accepted it; the caller must then exit without creating a window.
pub fn relaunch_floating(args: &[String]) -> bool {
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
        .args(["msg", "spawn-floating", &words.join(" ")])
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
    fn quotes_single_quotes_for_the_shell() {
        assert_eq!(quote("a'b"), "'a'\\''b'");
    }
}
