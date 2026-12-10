use crate::codes::HOST_CMD_TIMEOUT;
use crate::host::{At, Cmd};
use crate::runner::RunCtx;
use crate::task_state::gpu_settings::GpuSettingsSnapshot;
use crate::task_state::gpu_settings::{normalize_bus, parse_power};

pub fn query(ctx: &RunCtx) -> Result<Vec<GpuSettingsSnapshot>, &'static str> {
    let cmd = Cmd::new(At::Host, "nvidia-smi", HOST_CMD_TIMEOUT).args([
        "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit",
        "--format=csv,noheader,nounits",
    ]);
    let out = ctx.cmd(&cmd);
    if [&out.stdout_text(), &out.stderr_text()]
        .iter()
        .any(|text| text.trim() == "No devices were found")
    {
        return Ok(Vec::new());
    }
    if !out.exit.ok() {
        return Err("command_failed");
    }
    parse(&out.stdout_text()).ok_or("value_unreadable")
}

fn parse(text: &str) -> Option<Vec<GpuSettingsSnapshot>> {
    let mut seen = std::collections::BTreeSet::new();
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
                persistence_mode: match fields[1] {
                    "Enabled" => Some(true),
                    "Disabled" => Some(false),
                    _ => None,
                },
                power_limit: parse_power(fields[2]),
                default_power_limit: parse_power(fields[3]),
            })
        })
        .collect()
}

pub fn in_range(ctx: &RunCtx, bus: &str, power: &str) -> bool {
    let cmd = Cmd::new(At::Host, "nvidia-smi", HOST_CMD_TIMEOUT).args([
        "-i",
        bus,
        "--query-gpu=power.min_limit,power.max_limit",
        "--format=csv,noheader,nounits",
    ]);
    let out = ctx.cmd(&cmd);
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
    // Every value has already passed the bounded decimal grammar; comparisons are exact
    // in milliwatts, the finest precision this reader accepts.
    let mw = |s: &str| -> u64 {
        let (w, f) = s.split_once('.').unwrap_or((s, ""));
        w.parse::<u64>().unwrap() * 1000 + format!("{f:0<3}").parse::<u64>().unwrap()
    };
    let (min, max, target) = (mw(min), mw(max), mw(power));
    min > max || (min <= target && target <= max)
}
