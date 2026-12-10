//! The original values are decimal strings, preserving exact wattage without floats.
use serde::{Deserialize, Serialize};
mod values;
pub(crate) use values::{normalize_bus, parse_power};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsSnapshot {
    pub pci_bus_id: String,
    pub persistence_mode: Option<bool>,
    pub power_limit: Option<String>,
    pub default_power_limit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingStatus {
    Restored,
    AlreadyMatched,
    CouldNotRestore,
    NotNeeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingResult {
    pub status: SettingStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl SettingResult {
    pub fn new(status: SettingStatus) -> Self {
        Self {
            status,
            reason: None,
        }
    }

    pub fn failed(reason: &str) -> Self {
        Self {
            status: SettingStatus::CouldNotRestore,
            reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsRestore {
    pub pci_bus_id: String,
    pub persistence_mode: SettingResult,
    pub power_limit: SettingResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsRecord {
    pub snapshot: Vec<GpuSettingsSnapshot>,
    pub snapshot_error: Option<String>,
    pub restore: Vec<GpuSettingsRestore>,
    pub skipped_reason: Option<String>,
}

impl GpuSettingsRecord {
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for gpu in &self.snapshot {
            if normalize_bus(&gpu.pci_bus_id).as_ref() != Some(&gpu.pci_bus_id)
                || !seen.insert(&gpu.pci_bus_id)
            {
                return Err("bad GPU settings PCI address".into());
            }
            for power in [&gpu.power_limit, &gpu.default_power_limit]
                .into_iter()
                .flatten()
            {
                if parse_power(power).as_ref() != Some(power) {
                    return Err("bad GPU settings power limit".into());
                }
            }
        }
        Ok(())
    }
}

impl super::TaskState {
    /// Persisted proof that this task may have reset per-GPU state.
    pub(crate) fn modules_unloaded(&self) -> bool {
        self.replace.iter().any(|pass| {
            !pass.unloaded.is_empty()
                || pass.module_correction.as_ref().is_some_and(|round| {
                    round
                        .unloads
                        .iter()
                        .any(|attempt| attempt.exit["code"] == 0)
                        || round
                            .waits
                            .iter()
                            .any(|wait| wait.result == super::UnloadWaitResult::Unloaded)
                })
        })
    }

    /// Reconciliation records missing restoration evidence without applying settings.
    pub(crate) fn note_gpu_settings_interruption(&mut self) {
        if self.status != super::Status::Interrupted
            || !self.modules_unloaded()
            || self.checks.last().is_some_and(|check| check.passed)
        {
            return;
        }
        if let Some(record) = &mut self.gpu_settings {
            if record.restore.is_empty() && record.skipped_reason.is_none() {
                record.skipped_reason = Some("driver_not_confirmed".into());
            }
        }
    }
}
