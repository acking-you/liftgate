# Liftgate Sidebar HUD

Cross-platform Flutter + Rust floating HUD for Liftgate:

- **macOS**: Top-center collapsible floating bar (`DockPlacement.top`) + menu bar tray (`⇧⌘L`).
- **Windows & Linux**: Bottom-right collapsible floating bar (`DockPlacement.bottomRight`) + system tray (`Ctrl+Shift+L`).
- Reuses Liftgate's Rust control-plane (`crates/liftgate-sidebar-core` via `crates/liftgate-sidebar-ffi`) to read local and paired HTTPS remote gateways, logged-in account instances, plan quotas, 21-day cost bars, 26-week token heatmaps, and authenticated Web Dashboard deep links.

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
```
