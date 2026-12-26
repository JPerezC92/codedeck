# Projects on disks that require authentication

Date: 2026-12-10

## Original symptom

A direct project saved as:

```
/run/media/jperez/PENDIENTE1/Belcorp/tickets
```

opened in VS Code as a blank window. The disk was not mounted and the system
asked for a password on first access.

## Root cause

The list did not check that a direct project existed, and opening it ran
`code -n <path>` right away, discarding stdout and stderr. VS Code received a
path that did not exist and opened an empty workspace. Errors reading a root
were also silenced by `direct_children()`.

The password was not for encryption: the volumes are NTFS on internal SATA
disks (`HintSystem=true`) and udisks2 asks polkit for authorization to mount
them (`org.freedesktop.udisks2.filesystem-mount-system`, `auth_admin_keep` in an
active session).

## Solution

`cli::open_path()`, used by the bubble and by `codedeck open`, replaces the
direct call to VS Code:

1. If the folder exists, open VS Code and remember the volume's UUID.
2. Otherwise list the udisks2 filesystems over D-Bus
   (`org.freedesktop.UDisks2` / `org.freedesktop.UDisks2.Filesystem`).
3. Resolve the volume:
   - by the UUID saved in `config.volume_ids` (the usual case after the first
     use);
   - without a UUID, by the label in the mount point
     (`/run/media/<user>/<label>`), accepting the numeric suffix udisks2 adds
     for duplicate labels (`PENDIENTE`, `PENDIENTE1`...).
4. Call `Filesystem.Mount` with `ALLOW_INTERACTIVE_AUTHORIZATION` and
   `auth.no_user_interaction=false`. udisks2 asks polkit and the desktop's agent
   shows the password dialog. The call waits up to 10 minutes, off the main
   thread.
5. Once mounted, rebuild the path with the real mount point (udisks2 may have
   picked another name) and open VS Code.
6. If the volume was already mounted, use its mount points: `Mount` would
   answer `AlreadyMounted`.
7. If several disks share the label, the bubble's menu shows the *Choose disk*
   page (`codedeck open` reports the devices instead). After mounting, the UUID
   is saved and later opens are automatic.
8. If authentication is cancelled or the mount fails, the menu shows the error
   and no empty window opens.

The menu also marks unavailable projects with `(disk not mounted)`.

### Persistence

`Config` includes:

```json
{
  "entries": [...],
  "volume_ids": {
    "/run/media/jperez/PENDIENTE1/Belcorp/tickets": "26EADE20EADDEC55"
  }
}
```

`volume_ids` is optional and left out of the JSON when empty. It is filled:

- when a project is added while its folder is accessible;
- when an accessible saved project without a UUID is opened;
- after a successful mount.

## Tests

```bash
cargo test
cargo test -- --ignored --nocapture   # needs Umbriel and a real udisks2
```

They cover extracting the volume name, rebuilding the path with the real mount
point, matching labels with a numeric suffix and listing real udisks2 volumes.

## Limitations

- Needs udisks2 and an active polkit agent (KDE Plasma ships one). Without an
  agent the mount returns `NotAuthorized` and the error is shown.
- If the disk is not connected there is nothing to mount; CodeDeck says so
  instead of opening an empty project.
- The first open of an old entry without a UUID, with several duplicate labels,
  asks for the disk once; it is then remembered by UUID.
