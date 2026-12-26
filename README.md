# CodeDeck

![CodeDeck icon](data/io.github.jperez.CodeDeck.svg)

A small **GTK4 app for Linux** that keeps your project folders in one list and
opens any of them in a **new Visual Studio Code window** from a floating bubble.

It exists because Linux has no built-in "open these many projects in VS Code"
shortcut. Normally, opening each project means: new window → *File → Open
Folder* → browse to the path. CodeDeck turns that into two clicks.

## Features

- Keep **multiple roots** — folders that contain your projects.
- Add **individual project folders** that live outside any root.
- Lists the **direct children** of each root (one level, no recursion).
- **Click** a project to open it in a fresh VS Code window (`code -n <folder>`),
  or copy its folder path.
- **Mounts on demand**: if a project lives on a disk that is not mounted yet,
  CodeDeck asks udisks2 to mount it before opening. The system's polkit agent
  shows the password dialog when the disk requires it; the project opens once
  the mount succeeds.
- Add and remove roots and projects from the bubble's menu; everything is
  **saved automatically**, and the folders are reread each time the menu opens.
- **Cloud backup** of the config to a secret GitHub Gist (optional).
- Native GTK4, no webview, no Electron.

## How it works

CodeDeck has two kinds of entries:

| Kind | What it is | What the app lists |
| --- | --- | --- |
| **Root** | A folder that *contains* projects | Its **direct children** (one level, no recursion) |
| **Project** | A single folder added by hand | Just that one folder; nothing inside is scanned |

The app **never guesses** what a project is: every folder that is a direct child
of a root is shown. You stay in control of how your folders are organized.

## Usage

```bash
cargo build --release
./target/release/codedeck          # same as: codedeck bubble
```

A small, borderless, floating bubble appears and stays out of your window
layout. The bubble is the whole app; there is no main window.

- **Idle**: semi-transparent.
- **Pointer over it**: full color.
- **Drag**: moves it anywhere on screen, including to another monitor.
- **Click**: opens the menu. It closes with another click on the bubble, when
  you click elsewhere, or with Escape (on a sub-page, Escape first goes back to
  the projects).

The menu has these pages:

- **Projects**: grouped by root, then the projects added by hand, with a filter
  box. Click a project to open it in VS Code, or the copy button to put its
  folder path on the clipboard. *Close bubble* quits.
- **Add folder**: paste a path (absolute, starting with `~`, in quotes, or a
  `file://` address) or pick one with *Browse…*, then add it as a **Root** or a
  **Project**. A folder that does not exist or is already listed is not saved.
- **Manage**: *Remove* any root or project, including those whose folder is not
  found, and back up or restore the list.
- **Choose disk**: appears only when a project's disk is not mounted and several
  disks could hold it.

Dragging the bubble hides an open menu; on Umbriel the menu comes back as it
was where you drop the bubble. Running `codedeck` again opens the menu of the
bubble already running. It appears in the application launcher as **CodeDeck**.

On Umbriel the bubble is a layer-shell surface, like a dock or a panel, with no
window rule or compositor configuration. Umbriel draws a border and a shadow
around every window but not around these surfaces, so only the circle is
visible. It stays above the windows on every workspace of its monitor, and a
fullscreen window covers it.

If Umbriel does not offer layer shell, the bubble is a floating window instead:
it is started through `umbriel msg spawn-floating`, has a fixed size, and is
toggled to floating by process id if it still came up tiled. On other
compositors it is an ordinary small window; make it float with a window rule
there. Its position is not remembered between runs.

## Command line (no bubble)

The same binary has two headless modes. They never show the bubble, so they
are safe to call from scripts:

```bash
codedeck list --json      # roots and projects as JSON
codedeck open <path>      # open in VS Code; mounts the disk first if needed
```

`list --json` prints `{"roots": [...], "projects": [...]}`. Each project has
`name`, `path`, `available` (false while its disk is not mounted) and `root`
(`null` for a project added by hand). `open` exits with a non-zero status and
a message on stderr when it cannot open the folder. If the folder could be on
several disks, open it once from the bubble to choose one.

## Configuration

Entries are stored as JSON at:

```
~/.config/codedeck/config.json
```

Example:

```json
{
  "entries": [
    { "kind": "root", "path": "/home/you/Projects/work" },
    { "kind": "root", "path": "/home/you/Projects/personal" },
    { "kind": "project", "path": "/media/you/disk/client/tickets" }
  ]
}
```

On first run an empty config is created. Add your roots and projects from the
menu, or edit the file directly; the menu reads it again when it opens. A file
that is not valid JSON is never overwritten.
There is a template in [`data/config.example.json`](data/config.example.json).

CodeDeck may also add a `volume_ids` object that maps a project path to the
UUID of the disk that holds it. It is used to mount the right volume when the
project is opened while the disk is not mounted; you do not need to edit it.

## Install

```bash
./install.sh
```

The script builds the release binary and installs the binary, the desktop entry
and the icon under `~/.local` (override with `PREFIX=/some/prefix`). It removes
the separate *CodeDeck Bubble* entry that earlier versions installed. It then
refreshes the desktop/icon caches, including KDE Plasma's icon cache.

Make sure `~/.local/bin` is on your `PATH`. CodeDeck then appears in your
application launcher as **CodeDeck** with its own icon.

## Uninstall and reinstall

```bash
./uninstall.sh           # removes the app, KEEPS the config
./uninstall.sh --purge   # removes the app AND ~/.config/codedeck
```

The config lives in `~/.config/codedeck/config.json`, outside the program
files. So the normal flow is:

1. `./uninstall.sh` — removes binary, desktop entry and icon.
2. `./install.sh` — installs everything again.
3. Start CodeDeck — **the same roots and projects are still there**.

Nothing else is needed; the uninstaller does not touch your config unless you
explicitly pass `--purge`.

## Backup and restore routes

Since the config is a single JSON file, you can copy it anywhere and restore it
by putting it back at `~/.config/codedeck/config.json`:

```bash
cp ~/.config/codedeck/config.json ~/codedeck-config-backup.json
# later, on this or another machine:
cp ~/codedeck-config-backup.json ~/.config/codedeck/config.json
```

You can also do it automatically through the app's cloud backup (below).

## Cloud backup (secret GitHub Gist)

CodeDeck can store `config.json` in a **secret GitHub Gist** using the `gh`
CLI, so you can restore your routes on a reinstall or another machine.

Requirements:

```bash
gh auth login      # once; the token needs the "gist" scope
gh auth status
```

Usage:

- **Manage → Backup to Gist** — creates the gist the first time, then
  updates it on every later backup.
- **Manage → Restore…** — paste the gist ID or URL and press *Replace list*;
  CodeDeck replaces the local config with the one from the gist.
- The gist ID is remembered in `~/.config/codedeck/cloud.json`.

> **Privacy:** a secret Gist is **unlisted, not private**. It does not appear in
> searches or your profile, but anyone with the link can read it. The config
> only contains folder paths. For true privacy use a private repository or
> encrypt the file.

To remove the cloud copy, delete the gist:

```bash
gh gist delete <id>
```

## Requirements

- Rust (edition 2021)
- GTK 4.10 or later and gtk4-layer-shell development files (on Arch:
  `sudo pacman -S gtk4 gtk4-layer-shell`)
- The `code` CLI on `PATH` (VS Code's command-line launcher)
- udisks2 and a polkit authentication agent (standard on KDE/GNOME desktops)
  to mount disks on demand
- Optional: the `gh` CLI, authenticated, for cloud backup to a Gist

## Project layout

```
.
├── Cargo.toml
├── data/
│   ├── io.github.jperez.CodeDeck.desktop
│   └── io.github.jperez.CodeDeck.svg
├── src/
│   ├── main.rs
│   ├── cli.rs                  # list / open without the bubble
│   ├── bubble.rs               # floating bubble and its menu
│   ├── layer.rs                # bubble without a window frame on Umbriel
│   └── floating.rs             # float the bubble window on Umbriel without rules
├── tests/
│   └── umbriel_bubble.rs       # bubble in a headless Umbriel session
└── README.md
```

## Troubleshooting

**Clicking a project does nothing / "could not launch VS Code".**
Make sure the `code` command works in a terminal:

```bash
code --version
```

If it does not, install VS Code's CLI (`code` command) or add it to `PATH`.
CodeDeck runs `code -n <folder>` to open a new window.

**KDE Plasma still shows an old icon after changing it.**
Plasma caches application icons. Rebuild its database and restart the panel:

```bash
kbuildsycoca6 --noincremental
systemctl --user restart plasma-plasmashell.service
```

**A root shows "folder not found" in Manage.**
The path is not available right now — for example an external drive that is not
mounted. Mount it and open the menu again.

**A direct project is on a disk that is not mounted.**
Opening it makes CodeDeck ask udisks2 to
mount the volume first. If the system requires authentication, the polkit
password dialog appears, and VS Code opens only after the mount succeeds.
The volume UUID is remembered in `config.json` (`volume_ids`) so later opens
are automatic. If several disks share the same label, CodeDeck asks which one
to mount the first time.

If the password dialog never appears, check that udisks2 and a polkit agent
are running (`polkit-kde-authentication-agent-1` on KDE Plasma). Without an
agent the mount is rejected with `NotAuthorized`.
