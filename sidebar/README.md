# Liftgate Sidebar HUD

Cross-platform Flutter + Rust floating HUD for Liftgate:

- **macOS**: Top-center collapsible floating bar (`DockPlacement.top`) + menu bar tray (`⇧⌘L`).
- **Windows & Linux**: Bottom-right collapsible floating bar (`DockPlacement.bottomRight`) + system tray (`Ctrl+Shift+L`).
- **Bilingual (`中文` / `EN`) with OS auto-detection**: Defaults to `auto`, automatically matching macOS / Windows / Linux preferred system language (Chinese on `zh*` locales, English otherwise) and reacting live to OS locale changes, with manual override in Settings (`自动 / 中文 / EN`), CLI (`--lang auto|zh|en`), or `LIFTGATE_LANG`.
- Reuses Liftgate's Rust control-plane (`crates/liftgate-sidebar-core` via `crates/liftgate-sidebar-ffi`) to read local and paired HTTPS remote gateways, logged-in account instances, plan quotas, 21-day cost bars, 26-week token heatmaps, and authenticated Web Dashboard deep links.

## UI Previews

### macOS Top Bar — Provider Detail & Floating Quota Pill
![macOS Top Bar Detail](../docs/assets/sidebar/macos-detail.png)

### Logged-in Account Instances Overview (`总览`)
![Account Instances Overview](../docs/assets/sidebar/overview-instances.png)

### Windows & Linux — Bottom-Right Collapsible Bar
![Windows and Linux Bottom-Right Bar](../docs/assets/sidebar/win-linux-bottom-right.png)

### Authenticated Web Quick Links & Sidebar Settings
![Web Quick Links and Settings](../docs/assets/sidebar/web-links-settings.png)

### Bilingual Support & OS Auto-Detection (English UI)
![Auto-Detected English UI](../docs/assets/sidebar/english-bilingual.png)

## Local development

```bash
# Build the Rust FFI dynamic library
cargo build --release -p liftgate-sidebar-ffi

# Analyze & run widget tests
cd sidebar
flutter pub get
flutter analyze
flutter test
```

## Install from GitHub Releases

```bash
lg sidebar install
lg sidebar
# Optional overrides
lg sidebar --edge bottom-right --lang en
lg sidebar --lang zh --expanded
```
