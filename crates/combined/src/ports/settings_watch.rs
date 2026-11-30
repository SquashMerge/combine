//! The host's settings.json, as the daemon last read it.

use std::sync::Arc;

use crate::model::{HostSettings, SettingsError};

/// What the last read of settings.json found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SettingsState {
    /// There is no settings.json, or no place for one.
    #[default]
    Missing,
    Loaded,
    /// The file was refused; the snapshot keeps the last good settings.
    Invalid(SettingsError),
}

impl SettingsState {
    /// The stable lower-case spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            SettingsState::Missing => "missing",
            SettingsState::Loaded => "loaded",
            SettingsState::Invalid(_) => "invalid",
        }
    }
}

/// The settings now in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSnapshot {
    pub settings: Arc<HostSettings>,
    pub state: SettingsState,
    /// Goes up each time `settings` is replaced.
    pub generation: u64,
}

impl SettingsSnapshot {
    /// The empty settings, missing, at generation 0.
    pub fn missing() -> SettingsSnapshot {
        SettingsSnapshot {
            settings: Arc::new(HostSettings::empty()),
            state: SettingsState::Missing,
            generation: 0,
        }
    }
}

/// Where the daemon reads the CLI allowlist and its approvals from.
pub trait SettingsWatch: Send + Sync {
    /// The settings now in force; never blocks on the file.
    fn current(&self) -> SettingsSnapshot;
}

/// No settings: every read answers [`SettingsSnapshot::missing`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSettings;

impl SettingsWatch for NoSettings {
    fn current(&self) -> SettingsSnapshot {
        SettingsSnapshot::missing()
    }
}
