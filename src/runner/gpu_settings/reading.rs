use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::codes::HOST_CMD_TIMEOUT;
use crate::host::{At, Cmd, Exit, Host, Output};
use crate::runner::RunCtx;
use crate::task_state::gpu_settings::{
    normalize_bus, parse_clock_mhz, parse_compute_cap, parse_power, power_milliwatts, ClockRange,
    ComputeCap, GpuSettingsSnapshot,
};

const CAPABILITY_QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,compute_cap,persistence_mode,power.limit,power.default_limit,power.min_limit,power.max_limit,clocks.current.graphics,clocks.max.graphics,clocks.current.memory,clocks.max.memory,name",
    "--format=csv,noheader,nounits",
];

const LEGACY_CAPABILITY_QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit,power.min_limit,power.max_limit,clocks.current.graphics,clocks.max.graphics,clocks.current.memory,clocks.max.memory,name",
    "--format=csv,noheader,nounits",
];

/// Shared command executor so runner post-swap and web startup/on-demand paths run the exact
/// same `nvidia-smi` queries and writes through `At::Host`.
#[derive(Clone, Copy)]
pub enum Exec<'a> {
    Runner(&'a RunCtx),
    Host(&'a dyn Host, Duration),
    /// Host executor bounded by cooperative cancellation and a hard deadline on `host.now()`,
    /// capping each command timeout to the remaining startup budget.
    BoundedHost {
        host: &'a dyn Host,
        max_timeout: Duration,
        cancel: &'a AtomicBool,
        deadline: Instant,
    },
}

impl<'a> Exec<'a> {
    pub fn is_cancelled(self) -> bool {
        match self {
            Exec::Runner(_) | Exec::Host(_, _) => false,
            Exec::BoundedHost {
                host,
                cancel,
                deadline,
                ..
            } => cancel.load(Ordering::Acquire) || host.now() >= deadline,
        }
    }

    fn command_timeout(self) -> Option<Duration> {
        match self {
            Exec::Runner(_) => Some(HOST_CMD_TIMEOUT),
            Exec::Host(_, timeout) => Some(timeout),
            Exec::BoundedHost {
                host,
                max_timeout,
                cancel,
                deadline,
            } => {
                if cancel.load(Ordering::Acquire) {
                    return None;
                }
                let now = host.now();
                if now >= deadline {
                    return None;
                }
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    None
                } else {
                    Some(remaining.min(max_timeout))
                }
            }
        }
    }

    pub fn nvidia_smi(self, args: &[&str]) -> Output {
        let Some(timeout) = self.command_timeout() else {
            return Output {
                exit: Exit::TimedOut,
                stdout: Vec::new(),
                stderr: Vec::new(),
                elapsed: Duration::ZERO,
            };
        };
        let cmd = Cmd::new(At::Host, "nvidia-smi", timeout).args(args.iter().copied());
        match self {
            Exec::Runner(ctx) => ctx.cmd(&cmd),
            Exec::Host(host, _) | Exec::BoundedHost { host, .. } => host.run(&cmd),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryError {
    CommandFailed(Exit),
    ValueUnreadable,
}

impl QueryError {
    pub fn as_setting_reason(self) -> &'static str {
        match self {
            QueryError::CommandFailed(_) => "command_failed",
            QueryError::ValueUnreadable => "value_unreadable",
        }
    }
}

/// Live per-GPU readings and hardware bounds reported by `nvidia-smi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveGpuCapabilities {
    pub pci_bus_id: String,
    pub name: String,
    pub compute_cap: Option<String>,
    #[serde(skip_serializing)]
    pub compute_cap_parsed: Option<ComputeCap>,
    pub persistence_mode: Option<bool>,
    pub power_limit_watts: Option<String>,
    pub default_power_limit_watts: Option<String>,
    pub min_power_limit_watts: Option<String>,
    pub max_power_limit_watts: Option<String>,
    pub current_graphics_clock_mhz: Option<u32>,
    pub max_graphics_clock_mhz: Option<u32>,
    pub current_memory_clock_mhz: Option<u32>,
    pub max_memory_clock_mhz: Option<u32>,
    pub gpu_clocks_supported: Option<bool>,
    pub memory_clocks_supported: Option<bool>,
}

impl LiveGpuCapabilities {
    pub fn power_in_range(&self, target: &str) -> bool {
        let (Some(min_s), Some(max_s)) = (
            self.min_power_limit_watts.as_deref(),
            self.max_power_limit_watts.as_deref(),
        ) else {
            return true;
        };
        let (Some(min), Some(max), Some(target)) = (
            power_milliwatts(min_s),
            power_milliwatts(max_s),
            power_milliwatts(target),
        ) else {
            return true;
        };
        min > max || (min <= target && target <= max)
    }

    pub fn graphics_clock_in_range(&self, range: ClockRange) -> bool {
        if !range.valid() {
            return false;
        }
        self.max_graphics_clock_mhz
            .is_none_or(|max_hw| range.max <= max_hw)
    }

    pub fn memory_clock_in_range(&self, range: ClockRange) -> bool {
        if !range.valid() {
            return false;
        }
        self.max_memory_clock_mhz
            .is_none_or(|max_hw| range.max <= max_hw)
    }
}

pub fn query(ctx: &RunCtx) -> Result<Vec<GpuSettingsSnapshot>, &'static str> {
    let out = Exec::Runner(ctx).nvidia_smi(&[
        "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit",
        "--format=csv,noheader,nounits",
    ]);
    if no_devices(&out) {
        return Ok(Vec::new());
    }
    if !out.exit.ok() {
        return Err("command_failed");
    }
    parse(&out.stdout_text()).ok_or("value_unreadable")
}

pub fn query_capabilities(exec: Exec<'_>) -> Result<Vec<LiveGpuCapabilities>, QueryError> {
    let out = exec.nvidia_smi(&CAPABILITY_QUERY);
    if exec.is_cancelled() {
        return Err(QueryError::CommandFailed(Exit::TimedOut));
    }
    if no_devices(&out) {
        return Ok(Vec::new());
    }
    if !out.exit.ok() {
        if compute_cap_unsupported(&out) {
            let legacy = exec.nvidia_smi(&LEGACY_CAPABILITY_QUERY);
            if exec.is_cancelled() {
                return Err(QueryError::CommandFailed(Exit::TimedOut));
            }
            if no_devices(&legacy) {
                return Ok(Vec::new());
            }
            if !legacy.exit.ok() {
                return Err(QueryError::CommandFailed(legacy.exit));
            }
            return parse_capabilities(&legacy.stdout_text(), false)
                .ok_or(QueryError::ValueUnreadable);
        }
        return Err(QueryError::CommandFailed(out.exit));
    }
    parse_capabilities(&out.stdout_text(), true).ok_or(QueryError::ValueUnreadable)
}

fn no_devices(out: &Output) -> bool {
    [&out.stdout_text(), &out.stderr_text()]
        .iter()
        .any(|text| text.trim() == "No devices were found")
}

fn compute_cap_unsupported(out: &Output) -> bool {
    [out.stdout_text(), out.stderr_text()].iter().any(|text| {
        let lower = text.to_ascii_lowercase();
        lower.contains("compute_cap") && lower.contains("not a valid field")
    })
}

fn parse(text: &str) -> Option<Vec<GpuSettingsSnapshot>> {
    let mut seen = BTreeSet::new();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let fields: Vec<_> = line.split(',').map(str::trim).collect();
            if fields.len() != 4 {
                return None;
            }
            let pci_bus_id = normalize_bus(fields[0])?;
            if !seen.insert(pci_bus_id.clone()) {
                return None;
            }
            Some(GpuSettingsSnapshot {
                pci_bus_id,
                persistence_mode: parse_persistence(fields[1]),
                power_limit: parse_power(fields[2]),
                default_power_limit: parse_power(fields[3]),
            })
        })
        .collect()
}

fn parse_persistence(value: &str) -> Option<bool> {
    match value {
        "Enabled" => Some(true),
        "Disabled" => Some(false),
        _ => None,
    }
}

fn parse_max_clock(value: &str) -> Option<u32> {
    parse_clock_mhz(value).filter(|&v| v >= 1)
}

fn parse_capabilities(text: &str, has_compute_cap: bool) -> Option<Vec<LiveGpuCapabilities>> {
    let expected = if has_compute_cap { 12 } else { 11 };
    let mut seen = BTreeSet::new();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            // `name` is placed last so commas inside GPU model names cannot shift numeric columns.
            let fields: Vec<_> = line.splitn(expected, ',').map(str::trim).collect();
            if fields.len() != expected {
                return None;
            }
            let pci_bus_id = normalize_bus(fields[0])?;
            if !seen.insert(pci_bus_id.clone()) {
                return None;
            }
            let (compute_cap_parsed, offset) = if has_compute_cap {
                (parse_compute_cap(fields[1]), 2)
            } else {
                (None, 1)
            };
            let compute_cap = compute_cap_parsed.map(|cc| cc.to_string());
            let gpu_clocks_supported =
                compute_cap_parsed.map(ComputeCap::supports_gpu_locked_clocks);
            let memory_clocks_supported =
                compute_cap_parsed.map(ComputeCap::supports_memory_locked_clocks);
            Some(LiveGpuCapabilities {
                pci_bus_id,
                name: fields[offset + 9].to_string(),
                compute_cap,
                compute_cap_parsed,
                persistence_mode: parse_persistence(fields[offset]),
                power_limit_watts: parse_power(fields[offset + 1]),
                default_power_limit_watts: parse_power(fields[offset + 2]),
                min_power_limit_watts: parse_power(fields[offset + 3]),
                max_power_limit_watts: parse_power(fields[offset + 4]),
                current_graphics_clock_mhz: parse_clock_mhz(fields[offset + 5]),
                max_graphics_clock_mhz: parse_max_clock(fields[offset + 6]),
                current_memory_clock_mhz: parse_clock_mhz(fields[offset + 7]),
                max_memory_clock_mhz: parse_max_clock(fields[offset + 8]),
                gpu_clocks_supported,
                memory_clocks_supported,
            })
        })
        .collect()
}

pub fn in_range(ctx: &RunCtx, bus: &str, power: &str) -> bool {
    let out = Exec::Runner(ctx).nvidia_smi(&[
        "-i",
        bus,
        "--query-gpu=power.min_limit,power.max_limit",
        "--format=csv,noheader,nounits",
    ]);
    let fields: Vec<_> = out
        .stdout_text()
        .split(',')
        .map(str::trim)
        .map(parse_power)
        .collect();
    let [Some(min), Some(max)] = fields.as_slice() else {
        return true;
    };
    if !out.exit.ok() {
        return true;
    }
    let (Some(min), Some(max), Some(target)) = (
        power_milliwatts(min),
        power_milliwatts(max),
        power_milliwatts(power),
    ) else {
        return true;
    };
    min > max || (min <= target && target <= max)
}
