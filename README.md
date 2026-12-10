# Explorer Lite

A lightweight file manager for Windows, written in Rust with egui.

## Build and run

```powershell
cargo run --release
```

The binary is `target\release\explorer-lite.exe` (about 11 MB, no installer, no runtime needed).

## Layout

- `crates/fm-core` – UI-independent logic: listing, address parsing, copy/move/delete/rename, search, settings, shell calls. A different front end (for example native Win32) can reuse it unchanged.
- `crates/fm-app` – the egui front end.

Settings, pinned folders and recents are stored in `%APPDATA%\ExplorerLite\settings.json`.

## Features

- Two views: details, and a grid with Windows thumbnails (photos, videos, PDFs; icons for the rest). Ctrl + mouse wheel or View → Picture size changes the grid size; View → Sort by works in both
- Preview pane (Alt+P): the picture, the start of text files, or folder details for the selected item
- Quick look (Space): a large preview over the window; arrow keys move through the folder, Space or Esc closes it
- Real Windows shell icons (per file type; programs, shortcuts, drives and special folders get their own), loaded in the background
- Tabs (middle-click a folder to open it in a new tab)
- Sidebar: Home, Recent (optional), Pinned, standard folders, drives
- Right-click menu in Explorer Lite's own style: a row of quick buttons (cut, copy, paste, rename, delete, properties), Explorer Lite's commands, then every command Windows offers for the items, with their icons and submenus (Open with, Send to, New, 7-Zip, Open in Terminal, ...). Windows carries those out exactly as Explorer would; cut, copy, paste, rename, delete and opening folders stay in Explorer Lite so undo and the tasks panel see them. Hold Shift for Windows' extra commands
- Pin or unpin any folder from its right-click menu; reorder pins with Move up/down
- Address bar: local paths, `%VAR%`, `~`, `\\server\share`, `smb://server/share/path`, `file:///` URLs, "This PC", "Home", "Recent"
- View menu: show file extensions, show hidden items, show Recent, dark theme
- Cut/copy/paste through the Windows clipboard, in Explorer's format: copy or cut here and paste in Windows Explorer, or the other way round
- Rename (F2), new folder, delete to the Recycle Bin
- Undo (Ctrl+Z) and redo (Ctrl+Y or Ctrl+Shift+Z) for copy, move, delete, rename and new folder: copies go to the Recycle Bin, moves go back, deletes are restored from the Recycle Bin, a new folder is removed only if it is still empty
- Drag files onto a folder, a tab or a sidebar item to move them; hold Ctrl when dropping to copy. Rest on another tab while dragging to switch to it, then drop into its folder. Files dragged in from Windows Explorer are copied into the open folder
- Properties (Alt+Enter or right-click): type, location, size, folder contents counted in the background, dates, attributes, drive space, and a button for the full Windows Properties dialog
- Drag a box in the file list to select several items (start on blank space; Ctrl or Shift adds to the selection)
- Tasks panel: every copy, move, delete and undo is a task; several run at the same time. Copies and moves show percent, bytes, speed, time left and the current file, and can be paused, resumed or cancelled. When a name is taken you choose Replace (Merge for folders), Skip or Keep both, optionally for all remaining conflicts. Files another program has open are skipped and listed. The taskbar button flashes when a long task finishes or needs an answer while you are in another window
- Filter the current folder as you type; press Enter to search subfolders (`*` and `?` wildcards work)
- Sort by name (natural order), date, type, size

## Default file manager

View menu → **Default file manager** makes folders opened from the desktop, other programs and Win+E open in Explorer Lite. It applies to your user account only (entries under `HKCU\Software\Classes`), needs no administrator rights, and unticking it puts Windows Explorer back. The same from a command line: `explorer-lite.exe --set-default` and `--unset-default`.

- The registration points at the exe that was running when you turned it on. If you move or delete that exe, turn the option off first (or run the two commands below).
- Only one window runs: opening another folder adds a tab to it. `--new-window` starts a separate window.
- Accepted arguments: a path, `/select,<file>`, `/e,<folder>`, `/root,<folder>`. Anything else (Control Panel pages, `shell:` locations, `::{...}` objects) is passed to Windows Explorer.
- Still Windows Explorer: the taskbar and Start menu, the Recycle Bin and Control Panel views, and the Open/Save dialogs inside other programs.
- Also still Windows Explorer: "Show in folder" from browsers and other programs, and anything that starts `explorer.exe` itself. Those ask Explorer directly and no registry setting redirects them.

## Undo everything

View → **Reset to Windows defaults…** undoes everything Explorer Lite has changed in Windows (it is the default file manager only if you turned that on), and optionally resets its own settings (pinned folders, recent items, view options). Your files are never touched. If the app will not start, run `explorer-lite.exe --reset` instead: it does the same, including the settings, and shows what it did.

To undo by hand if the exe is gone:

```powershell
reg delete "HKCU\Software\Classes\Directory\shell\ExplorerLite" /f; reg delete "HKCU\Software\Classes\Directory\shell" /ve /f
reg delete "HKCU\Software\Classes\Drive\shell\ExplorerLite" /f; reg delete "HKCU\Software\Classes\Drive\shell" /ve /f
reg delete "HKCU\Software\Classes\Folder\shell\open" /f; reg delete "HKCU\Software\Classes\Folder\shell\explore" /f
reg delete "HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}" /f
```

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Ctrl+L / Alt+D | Address bar |
| Ctrl+F / Ctrl+E | Filter / search box |
| Ctrl+T / Ctrl+W | New tab / close tab |
| Ctrl+Shift+T | Reopen the last closed tab (right-click + for the list) |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Alt+Left / Alt+Right / Backspace | Back / forward |
| Alt+Up | Up one level |
| F5 | Refresh |
| Enter | Open selected item |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste |
| F2 | Rename |
| Del | Delete to the Recycle Bin |
| Ctrl+Shift+N | New folder |
| Ctrl+A | Select all |
| Ctrl+Z | Undo the last file operation |
| Ctrl+Y / Ctrl+Shift+Z | Redo |
| Alt+Enter | Properties |
| Ctrl+Shift+1 / Ctrl+Shift+2 | Details / grid view |
| Alt+P | Preview pane |
| Space | Quick look |

## Known limitations (v1)

- No FTP.
- `\\server` alone (listing a server's shares) is not supported; enter a share.
- SMB uses the credentials Windows already has. To sign in to a share, open it once in Windows Explorer and save the credentials.
- Replaced files go to the Recycle Bin when the drive has one. Undo of a copy removes what the copy made, but does not bring replaced files back; restore those from the Recycle Bin.
- Folder links/junctions are skipped when copying.
- Items on network shares usually cannot go to the Recycle Bin and may be deleted permanently (the delete dialog warns about this).
- Recent lists items opened in this app, not Windows' own recent list.
- Drag and drop works inside the app and from Windows into the app, not from the app out to other programs.
