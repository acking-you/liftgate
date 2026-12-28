//! macOS input ownership. Never initialize a tap on a passive status read.
use super::{Failure, Result, legacy};
use isthmus_core::instance::InstanceLock;
use isthmus_input::{
    InputService, Preset, PresetTarget, ServiceOptions, Settings,
    status::{PermissionKind, SettingsPane},
};
use serde_json::{Value, json};
use std::path::Path;

pub struct Input {
    service: InputService,
    _legacy: InstanceLock,
}
pub fn recover(root: &Path) -> Result<()> {
    if !root.join("journal.json").exists() {
        return Ok(());
    }
    let _guard = legacy("instance.lock")?;
    let report = isthmus_input::platform::recover_journal(root).map_err(|_| Failure::Restore)?;
    if report.failed > 0 {
        return Err(Failure::Restore);
    }
    Ok(())
}
impl Input {
    pub fn start(root: &Path, resume: bool) -> Result<Self> {
        recover(root)?;
        let guard = legacy("instance.lock")?;
        let path = root.join("settings.json");
        let mut saved = isthmus_state_file::read::<Settings>(&path)
            .map_err(|_| Failure::Restore)?
            .unwrap_or_default();
        if saved.version != isthmus_input::settings::SETTINGS_VERSION {
            return Err(Failure::Restore);
        }
        if !resume && saved.enabled {
            saved.enabled = false;
            isthmus_state_file::write(&path, &saved).map_err(|_| Failure::Restore)?;
        }
        let service = InputService::start(ServiceOptions {
            data_dir: root.to_owned(),
            on_change: None,
        })
        .map_err(|_| Failure::Occupied)?;
        if service.status().another_instance {
            return Err(Failure::Occupied);
        }
        Ok(Self {
            service,
            _legacy: guard,
        })
    }
    pub fn apply(&self, settings: Settings) -> Result<()> {
        self.service
            .update_settings(settings)
            .map_err(|_| Failure::Restore)?;
        Ok(())
    }
    pub fn preset(&self, preset: Preset, target: PresetTarget) -> Result<()> {
        let mut settings = self.service.settings();
        // The upstream Windows preset turns the master switch on. Only the
        // explicit enable gesture may start mapping devices in Sidebar.
        let enabled = settings.enabled;
        settings.apply_preset(preset, target);
        settings.enabled = enabled;
        self.apply(settings)
    }

    pub fn action(&self, action: &str, id: Option<&str>) -> Result<()> {
        match action {
            "permission" => {
                self.service
                    .request_permission(PermissionKind::Accessibility);
            }
            "settings" => self
                .service
                .open_settings_pane(SettingsPane::Accessibility)
                .map_err(|_| Failure::Unsupported)?,
            "probe" => self
                .service
                .begin_layout_probe(id.ok_or(Failure::Source)?)
                .map_err(|_| Failure::Source)?,
            "end_probe" => self.service.end_layout_probe(),
            "restore" => {
                self.service.restore().map_err(|_| Failure::Restore)?;
            }
            _ => return Err(Failure::Unsupported),
        }
        Ok(())
    }
    pub fn snapshot(&self) -> Value {
        let status = self.service.status();
        let settings = self.service.settings();
        json!({
            "devices": self.service.devices(),
            "keyboardStyle": settings.keyboard.style(),
            "mouseStyle": settings.mouse.style(),
            "middleDragScroll": settings.mouse.drag_scroll(),
            "settings": settings,
            "keyboard": status.keyboard_tap,
            "mouse": status.mouse_tap,
            "secure": status.secure_input,
            "permission": status.permissions.accessibility,
            "issues": status.issues.len()
        })
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.service.shutdown()
    }
}
