//! The original values are decimal strings, preserving exact wattage without floats.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::codes::MAX_POLICY_GPUS;
use crate::store::Validate;

mod values;
pub(crate) use values::{
    normalize_bus, parse_clock_mhz, parse_compute_cap, parse_power, power_milliwatts,
};
pub use values::{ClockRange, ComputeCap};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsSnapshot {
    pub pci_bus_id: String,
    pub persistence_mode: Option<bool>,
    pub power_limit: Option<String>,
    pub default_power_limit: Option<String>,
}

/// Declarative headless settings persisted for one GPU under `/var/lib/nvm/manager/gpu-policy.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuPolicyEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistence_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_limit_watts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_locked_clocks_mhz: Option<ClockRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_locked_clocks_mhz: Option<ClockRange>,
}

impl GpuPolicyEntry {
    pub fn is_empty(&self) -> bool {
        self.persistence_mode.is_none()
            && self.power_limit_watts.is_none()
            && self.gpu_locked_clocks_mhz.is_none()
            && self.memory_locked_clocks_mhz.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(power) = &self.power_limit_watts {
            if parse_power(power).as_ref() != Some(power) {
                return Err("bad GPU policy power limit".into());
            }
        }
        if let Some(range) = self.gpu_locked_clocks_mhz {
            if !range.valid() {
                return Err("bad GPU policy graphics clock range".into());
            }
        }
        if let Some(range) = self.memory_locked_clocks_mhz {
            if !range.valid() {
                return Err("bad GPU policy memory clock range".into());
            }
        }
        Ok(())
    }

    /// Normalize client input into canonical persisted form, returning the offending field name on error.
    pub fn canonicalize(self) -> Result<Self, &'static str> {
        let power_limit_watts = match self.power_limit_watts {
            Some(raw) => {
                let trimmed = raw.trim();
                Some(parse_power(trimmed).ok_or("power_limit_watts")?)
            }
            None => None,
        };
        if let Some(range) = self.gpu_locked_clocks_mhz {
            if !range.valid() {
                return Err("gpu_locked_clocks_mhz");
            }
        }
        if let Some(range) = self.memory_locked_clocks_mhz {
            if !range.valid() {
                return Err("memory_locked_clocks_mhz");
            }
        }
        Ok(Self {
            persistence_mode: self.persistence_mode,
            power_limit_watts,
            gpu_locked_clocks_mhz: self.gpu_locked_clocks_mhz,
            memory_locked_clocks_mhz: self.memory_locked_clocks_mhz,
        })
    }
}

/// Persistent per-GPU policy document keyed by normalized `pci.bus_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuPolicyFile {
    pub gpus: BTreeMap<String, GpuPolicyEntry>,
}

impl GpuPolicyFile {
    pub fn is_empty(&self) -> bool {
        self.gpus.values().all(GpuPolicyEntry::is_empty)
    }

    pub fn prune_empty(&mut self) {
        self.gpus.retain(|_, entry| !entry.is_empty());
    }
}

impl Validate for GpuPolicyFile {
    fn validate(&self) -> Result<(), String> {
        if self.gpus.len() > MAX_POLICY_GPUS {
            return Err("too many GPU policy entries".into());
        }
        for (bus, entry) in &self.gpus {
            if normalize_bus(bus).as_deref() != Some(bus.as_str()) {
                return Err("bad GPU policy PCI address".into());
            }
            entry.validate()?;
        }
        Ok(())
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyActionStatus {
    Applied,
    Reset,
    AlreadyMatched,
    CouldNotApply,
    NotNeeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyControlResult {
    pub status: PolicyActionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl PolicyControlResult {
    pub fn new(status: PolicyActionStatus) -> Self {
        Self {
            status,
            reason: None,
        }
    }

    pub fn failed(reason: &str) -> Self {
        Self {
            status: PolicyActionStatus::CouldNotApply,
            reason: Some(reason.into()),
        }
    }

    pub fn to_setting_result(&self) -> SettingResult {
        let status = match self.status {
            PolicyActionStatus::Applied => SettingStatus::Restored,
            PolicyActionStatus::AlreadyMatched => SettingStatus::AlreadyMatched,
            PolicyActionStatus::CouldNotApply => SettingStatus::CouldNotRestore,
            PolicyActionStatus::Reset | PolicyActionStatus::NotNeeded => SettingStatus::NotNeeded,
        };
        SettingResult {
            status,
            reason: self.reason.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuPolicyApplyResult {
    pub pci_bus_id: String,
    pub persistence_mode: PolicyControlResult,
    pub power_limit: PolicyControlResult,
    pub gpu_locked_clocks: PolicyControlResult,
    pub memory_locked_clocks: PolicyControlResult,
}

impl GpuPolicyApplyResult {
    pub fn has_failure(&self) -> bool {
        [
            &self.persistence_mode,
            &self.power_limit,
            &self.gpu_locked_clocks,
            &self.memory_locked_clocks,
        ]
        .into_iter()
        .any(|r| r.status == PolicyActionStatus::CouldNotApply)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsRestore {
    pub pci_bus_id: String,
    pub persistence_mode: SettingResult,
    pub power_limit: SettingResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_locked_clocks: Option<SettingResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_locked_clocks: Option<SettingResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSettingsRecord {
    pub snapshot: Vec<GpuSettingsSnapshot>,
    pub snapshot_error: Option<String>,
    pub restore: Vec<GpuSettingsRestore>,
    pub skipped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<GpuPolicyFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_error: Option<String>,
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
        if let Some(policy) = &self.policy {
            policy.validate()?;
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
