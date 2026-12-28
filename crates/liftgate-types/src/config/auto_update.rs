use super::*;

const _: () = assert!(
    DEFAULT_AUTO_UPDATE_INTERVAL_MINS >= MIN_AUTO_UPDATE_INTERVAL_MINS
        && DEFAULT_AUTO_UPDATE_INTERVAL_MINS <= MAX_AUTO_UPDATE_INTERVAL_MINS
        && MIN_AUTO_UPDATE_INTERVAL_MINS >= 1,
    "default auto-update check interval must lie inside its validated range"
);

/// Closed set of components managed by Liftgate's idle auto-update scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoUpdateTarget {
    /// Liftgate CLI & managed background daemon (`lg` + `liftgate`); enabled by default.
    Liftgate,
    /// Official Antigravity ACP CLI (`agy`); enabled by default.
    Agy,
    /// OpenAI Codex CLI (`codex`); disabled by default.
    Codex,
    /// Anthropic Claude Code CLI (`claude`); disabled by default.
    Claude,
    /// OpenCode CLI (`opencode`); disabled by default.
    Opencode,
    /// Oh My Pi CLI (`omp`); disabled by default.
    Omp,
    /// Pi coding agent CLI (`pi`); disabled by default.
    Pi,
    /// DeepSeek Harness CLI (`dsh`); disabled by default.
    Dsh,
    /// Optional desktop app. Idle sweeps only check the installed bundle.
    Sidebar,
}

impl AutoUpdateTarget {
    /// Canonical display order shown in TUI tables, status reports, and JSON payloads.
    pub const ALL: [Self; 9] = [
        Self::Liftgate,
        Self::Agy,
        Self::Codex,
        Self::Claude,
        Self::Opencode,
        Self::Omp,
        Self::Pi,
        Self::Dsh,
        Self::Sidebar,
    ];

    /// Safe execution order for an idle update sweep (`Liftgate` runs last because a
    /// self-upgrade hands off to a freshly spawned daemon process).
    pub const SWEEP_ORDER: [Self; 9] = [
        Self::Agy,
        Self::Codex,
        Self::Claude,
        Self::Opencode,
        Self::Omp,
        Self::Pi,
        Self::Dsh,
        Self::Sidebar,
        Self::Liftgate,
    ];

    /// Canonical CLI/wire identifier (`lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, `pi`, `dsh`, `sidebar`).
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Liftgate => "lg",
            Self::Agy => "agy",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Opencode => "opencode",
            Self::Omp => "omp",
            Self::Pi => "pi",
            Self::Dsh => "dsh",
            Self::Sidebar => "sidebar",
        }
    }

    /// Human-readable title used in TUI and status tables.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Liftgate => "Liftgate (lg)",
            Self::Agy => "Antigravity CLI (agy)",
            Self::Codex => "Codex CLI (codex)",
            Self::Claude => "Claude Code (claude)",
            Self::Opencode => "OpenCode (opencode)",
            Self::Omp => "Oh My Pi (omp)",
            Self::Pi => "Pi (pi)",
            Self::Dsh => "DeepSeek Harness (dsh)",
            Self::Sidebar => "Liftgate Sidebar",
        }
    }

    /// Concise update strategy summary shown in the Auto-Update Manager TUI inspector.
    #[must_use]
    pub const fn strategy_summary(self) -> &'static str {
        match self {
            Self::Liftgate => "GitHub Releases + SHA256SUMS + atomic daemon respawn",
            Self::Agy => "Official manifest + SHA-512 idle hot-swap",
            Self::Codex => "codex update (with brew / npm package-manager fallback)",
            Self::Claude => "claude update (native & package-manager aware)",
            Self::Opencode => "opencode upgrade (curl / brew / npm / bun / pnpm aware)",
            Self::Omp => "omp update (built-in release updater)",
            Self::Pi => "pi update (with npm / bun / pnpm package-manager fallback)",
            Self::Sidebar => {
                "Check only when installed. Quit the panel and run lg sidebar update to install."
            }
            Self::Dsh => "package-manager upgrade (@deepseek-ai/dsh via npm / pnpm / bun)",
        }
    }

    /// Whether idle auto-update is enabled out of the box (`true` for `lg`, `agy`, and Sidebar,
    /// `false` for third-party coding harnesses).
    #[must_use]
    pub const fn default_enabled(self) -> bool {
        match self {
            Self::Liftgate | Self::Agy | Self::Sidebar => true,
            Self::Codex | Self::Claude | Self::Opencode | Self::Omp | Self::Pi | Self::Dsh => false,
        }
    }

    /// Parses a CLI target name or common shorthand alias (`lg`, `liftgate`, `cx`, `cc`, `oc`, `omp`, `pi`, `dsh`, `sidebar`).
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lg" | "liftgate" | "self" => Some(Self::Liftgate),
            "sidebar" => Some(Self::Sidebar),
            "agy" | "antigravity" => Some(Self::Agy),
            "codex" | "cx" | "codex-cli" => Some(Self::Codex),
            "claude" | "cc" | "claude-code" => Some(Self::Claude),
            "opencode" | "oc" | "open-code" => Some(Self::Opencode),
            "omp" | "oh-my-pi" => Some(Self::Omp),
            "pi" | "pi-agent" | "pi-coding-agent" => Some(Self::Pi),
            "dsh" | "deepseek-harness" => Some(Self::Dsh),
            _ => None,
        }
    }
}

impl fmt::Display for AutoUpdateTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.slug())
    }
}

/// Validated periodic idle check interval in minutes (`5..=1440`, `30` by default).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct AutoUpdateIntervalMins(NonZeroU64);

impl AutoUpdateIntervalMins {
    /// Interactive presets cycled by `-`/`+` or `[`/`]` inside the Auto-Update Manager TUI.
    pub const PRESETS: [u64; 8] = [5, 15, 30, 60, 120, 360, 720, 1_440];

    /// Validates that `mins` lies inside `MIN_AUTO_UPDATE_INTERVAL_MINS..=MAX_AUTO_UPDATE_INTERVAL_MINS`.
    pub fn try_new(mins: u64) -> Result<Self, ValidationError> {
        let Some(nz) = NonZeroU64::new(mins) else {
            return Err(ValidationError::ZeroLimit {
                field: "auto_update_interval_mins",
            });
        };
        if !(MIN_AUTO_UPDATE_INTERVAL_MINS..=MAX_AUTO_UPDATE_INTERVAL_MINS).contains(&mins) {
            return Err(ValidationError::LimitOutOfRange {
                field: "auto_update_interval_mins",
                value: usize::try_from(mins).unwrap_or(usize::MAX),
                min: MIN_AUTO_UPDATE_INTERVAL_MINS as usize,
                max: MAX_AUTO_UPDATE_INTERVAL_MINS as usize,
            });
        }
        Ok(Self(nz))
    }

    /// Interval in minutes (`>= 5`).
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// Interval converted to seconds (`mins * 60`).
    #[must_use]
    pub const fn as_secs(self) -> u64 {
        self.0.get().saturating_mul(60)
    }

    /// Steps down to the previous preset interval (clamped at minimum preset).
    #[must_use]
    pub fn step_prev(self) -> Self {
        let cur = self.get();
        let chosen = Self::PRESETS
            .iter()
            .copied()
            .rev()
            .find(|&p| p < cur)
            .unwrap_or(MIN_AUTO_UPDATE_INTERVAL_MINS);
        Self(NonZeroU64::new(chosen).expect("preset >= MIN_AUTO_UPDATE_INTERVAL_MINS"))
    }

    /// Steps up to the next preset interval (clamped at maximum preset).
    #[must_use]
    pub fn step_next(self) -> Self {
        let cur = self.get();
        let chosen = Self::PRESETS
            .iter()
            .copied()
            .find(|&p| p > cur)
            .unwrap_or(MAX_AUTO_UPDATE_INTERVAL_MINS);
        Self(NonZeroU64::new(chosen).expect("preset >= MIN_AUTO_UPDATE_INTERVAL_MINS"))
    }
}

const _: () = {
    let presets = AutoUpdateIntervalMins::PRESETS;
    let mut i = 0;
    while i < presets.len() {
        assert!(
            presets[i] >= MIN_AUTO_UPDATE_INTERVAL_MINS
                && presets[i] <= MAX_AUTO_UPDATE_INTERVAL_MINS,
            "every preset interval must lie inside MIN..=MAX"
        );
        if i > 0 {
            assert!(
                presets[i] > presets[i - 1],
                "preset intervals must be strictly ascending"
            );
        }
        i += 1;
    }
};

impl Default for AutoUpdateIntervalMins {
    fn default() -> Self {
        Self(
            NonZeroU64::new(DEFAULT_AUTO_UPDATE_INTERVAL_MINS)
                .expect("DEFAULT_AUTO_UPDATE_INTERVAL_MINS is non-zero"),
        )
    }
}

impl TryFrom<u64> for AutoUpdateIntervalMins {
    type Error = ValidationError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<AutoUpdateIntervalMins> for u64 {
    fn from(value: AutoUpdateIntervalMins) -> Self {
        value.get()
    }
}
