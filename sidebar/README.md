# Liftgate Sidebar

Check usage, estimated cost and subscription quota while you work. Install the
panel on your desktop, even if your gateway runs on another computer.
[中文使用指南](../docs/usage.zh-CN.md#桌面侧边栏)

```sh
lg install sidebar --launch
lg sidebar
```

The first command downloads a matching desktop bundle, checks its SHA-256
against the release manifest and launches the compact bar. Use the second
command to reopen it. `lg sidebar --install` installs only when missing.
You need a CLI with the `sidebar` command and a published sidebar release
for your platform.

| Desktop | Default position | Toggle shortcut | Bundle |
| --- | --- | --- | --- |
| macOS 13+ | Top center, below the menu bar | `⌘ Shift L` | Apple Silicon or Intel |
| Windows | Bottom right, above the taskbar | `Ctrl Shift L` | x64 with the Visual C++ runtime |
| Linux | Bottom right | `Ctrl Shift L` | x64 or ARM64, glibc and GTK 3 |

## Use the panel

<img src="../docs/assets/sidebar/compact.png" width="208" alt="The compact quota bar">

The panel follows the system light or dark appearance. Click the bar to open it,
then click the same spot to collapse it. Click **×** on the bar to hide it
completely. Open the panel from the menu bar or tray, the shortcut, or
`lg sidebar`. Turn **Show compact bar when collapsed** back on in Settings
to restore the bar. Right-click the tray icon for dashboard links, live
refresh and quit. Global shortcuts depend on the desktop and may
already be assigned. The tray menu lists the shortcut when available.

- Drag the compact bar or the expanded title to move the window. Choose
  **Restore dock position** in Settings to return to the configured edge.
- On macOS and Windows, press **Ctrl + \`** (backtick) to focus **Translate**
  even with the bar hidden. Click **Settings → Translation shortcut** to record
  another combination, disable it or restore the default. New installs send
  selected text to the current model. Upgrades preserve existing preferences.
  On macOS, launch with lg 0.3.69 or later and grant Accessibility to Liftgate
  Sidebar. With no selection the shortcut opens
  the editor. A manual draft is protected by a confirmation. If another app owns the shortcut, change it or
  quit that app and retry. You can also open Translate from the home panel or tray.
  Check the gateway and model,
  then press Enter to send or Shift+Enter for a newline. You can edit the
  draft while the translation streams. Confirm one more paragraph to queue
  it. Editing again withdraws that confirmation. The session menu offers a
  one-off turn and a reset. Antigravity ACP reuses a dedicated session.
  Official OpenAI Responses requests can reuse a cache key. Compatible
  endpoints receive a standalone document. Choose Polish, Rewrite,
  Summarize, Explain or Ask for a separate context per action.
- On macOS and Windows, a supported file drag reveals a temporary target
  even when the bar is hidden. Release over the target to stage files and
  folders. Cancel or release elsewhere to return to the previous state.
  Turn this preview off in **Settings** to use only the visible panel.
  Dropping text fills the
  editor. A local draft stays on this machine until you confirm a transfer
  or submit the text. UTF-8 extraction and saving a new file work offline.
- Open **Clipboard** from the home panel or **Devices & clipboard** from
  the tray. Quit standalone Isthmus, enable connections on both computers, compare the
  pairing digits, then enable automatic receipt on the receiving computer
  for that peer. Incoming files and clipboard sharing start off. Your choices
  persist per pairing until revoked, unpaired or connections are disabled. Clipboard sharing is text only and can replace local clipboard data.
  Pause it before copying secrets. Application filters cannot catch every
  password.
- **System** contains wake, login and application exclusion settings.
  Enable **Start at login** to launch automatically. Unlocking restores
  clipboard sharing, input and wake unless you manually paused them.
  You can turn off selection import or automatic submission in **Settings**.
  On macOS, grant Accessibility to read selections. If a control requires a
  temporary copy, Sidebar suppresses its own clipboard sync for that copy.
  Other clipboard tools may still see it.
  Windows replacement requires a fully selected editable field. macOS
  also offers local region OCR and keyboard and mouse settings.
- On macOS, open **Input** from the home panel or tray to switch keyboard
  and mouse presets independently, tune pointer speed and scrolling, or
  configure individual devices. Enable mappings to apply your choices.
- Click an account to see its quota windows together. The checkmark marks the
  default account. Scroll long lists with a mouse wheel or trackpad.
- Click today's totals to see token and estimated cost history for the gateway
  or selected account. Hover over a chart to inspect a date.
- Pin the panel to keep it expanded when switching apps. `Esc` dismisses a menu,
  goes back to the overview or collapses the panel.
- Scheduled reads use cached quota. Click refresh, press `⌘ R` on macOS or
  `Ctrl R` elsewhere to request live quota from the gateway. Missing data is
  shown as `—`. Estimated cost excludes calls without pricing.
- The gateway button switches between local and saved remote gateways.
  Web links open the displayed gateway. Protected HTTPS dashboards use the
  browser's own sign-in. Linux may also require browser sign-in for local
  dashboards protected by a key.

| macOS · Accounts | Windows · Accounts |
| --- | --- |
| ![Light appearance](../docs/assets/sidebar/macos-overview.png) | ![Dark appearance](../docs/assets/sidebar/win-linux-bottom-right.png) |

| Account detail | Usage history |
| --- | --- |
| ![Account quota and usage](../docs/assets/sidebar/macos-detail.png) | ![Token activity](../docs/assets/sidebar/usage.png) |

| Dashboard links | Preferences |
| --- | --- |
| ![Dashboard links](../docs/assets/sidebar/web-links.png) | ![Language and layout preferences](../docs/assets/sidebar/settings.png) |

These examples use the Flutter widgets with simulated accounts and usage.

## Choose a gateway or change the layout

```sh
lg sidebar --remote work
lg sidebar --listen 127.0.0.1:8787
lg sidebar --expanded --edge bottom-right --lang zh
lg sidebar snapshot --json
lg sidebar snapshot --refresh --json
```

An explicit target takes precedence over a saved choice. Use `--listen` or
`--remote`, one at a time. Reopening the same state directory with the same
launch target expands the existing window. A different target can have its
own window. Pair remote gateways with [lg remote](../docs/remote.md).

Choose `--edge auto|top|bottom-right` and `--lang auto|zh|en` for the current
window. Settings changed in the panel persist in `sidebar/prefs.json` under the
Liftgate state directory. `auto` follows the platform and preferred language.
`LIFTGATE_LANG` supplies a launch language. The `snapshot` command also works
on a headless host without the Flutter package.

## Update or remove

```sh
lg sidebar status
lg sidebar update --check
lg sidebar update
lg uninstall sidebar
```

Quit the app from the tray before updating or removing it. `lg sidebar update`
and `lg install sidebar` use the same installer. The default channel is stable.
Use `--prerelease` to include previews or `--version sidebar-vX.Y.Z` to pin a
release. A newer preview stays installed until a stable build catches up or you
pin an older version. `--force` reinstalls the same version. Use `--purge` on uninstall to
remove panel preferences. Gateway and provider settings stay in place.

If the bar does not appear, check `lg sidebar status` and run
`lg sidebar --foreground` for diagnostics. On Linux, use a graphical session
with GTK 3 and Ayatana AppIndicator support. Tagged macOS releases use Developer
ID signing and include a stapled Apple notarization ticket. PR builds use ad hoc
signatures for testing. Windows binaries are unsigned.

## Adding a desktop feature

| Location under `lib/` | Responsibility |
| --- | --- |
| `app/` | Compose destinations, the compact bar and tray commands. The page history handles Back and Escape. |
| `features/` | Keep the feature's data, operations and views together. The gateway owns its polling and command lifetime. |
| `ui/` and `theme/` | Reuse the measured panel, rows, buttons, settings controls, icons and system colors. These widgets take values and callbacks. |
| `platform/` | Adapt the native desktop and the Rust gateway client. Construct platform implementations in `main.dart`. |
| `config/` | Read launch options and merge preference edits without overwriting other windows' keys. |

Add a destination to `PanelPage` and compose its title and content in
[`sidebar_panel.dart`](lib/app/sidebar_panel.dart). Keep a local feature
reachable when the gateway is offline. Its background work belongs to the
feature controller and survives collapsing the window. Dispose it when the
application exits. Use an injected fake for tests that would touch the OS.

The Rust desktop host owns pairing, transfer jobs and per-user device
locks. It runs only inside the Sidebar FFI library. A gateway can never
start a desktop service. See the [validation notes](../docs/sidebar-translation-validation.zh-CN.md)
and [Isthmus integration](../deps/isthmus-link/README.md).

## Release process

[Sidebar Release](../.github/workflows/sidebar-release.yml) is independent of the
[CLI release](../.github/workflows/release.yml). Sidebar tags have the form
`sidebar-vX.Y.Z` or `sidebar-vX.Y.Z-rc.1`. The version in the tag sets the
application build name. The full tag identifies the release and installed
package. Release assets keep stable target-specific names.

1. On a sidebar PR or a manual branch run, CI analyzes Flutter and tests a
   local installation on five targets. The test uses a private state directory,
   a loopback release server and a simulated gateway. It starts the packaged
   executable, invokes `lg sidebar` again and uninstalls it. On macOS and
   Windows it also measures the original window against the display work area.
2. On tags, a separate [macOS signing job](../.github/workflows/sign-macos.yml)
   signs both Mac bundles, notarizes them, staples the tickets and verifies
   Gatekeeper against the extracted results. Select `sign_macos` for the same
   checks on an authorized branch. See the [signing guide](../docs/macos-signing.zh-CN.md).
3. The checksum job collects five final archives and generates `SHA256SUMS`. A
   branch run ends with downloadable workflow artifacts.
4. Pushing a sidebar tag publishes the verified archives and checksum file.
   Suffixes are marked as prereleases. Manual publishing is draft-only on a
   sidebar tag. The CLI keeps the repository's Latest release designation.

To reproduce a package locally, use the Flutter version pinned in the workflow
and the matching Rust target. Run from the repository root on the target OS.

```sh
git submodule update --init --recursive
python3 scripts/release/build_sidebar.py aarch64-apple-darwin --verify
```

On Windows use `python scripts/release/build_sidebar.py x86_64-pc-windows-msvc --verify`
from a Visual Studio C++ build environment. See the workflow matrix for all
target names. The archive in `dist/` contains the Rust bridge and Flutter app.
The verification CLI is built separately and excluded from the archive.
