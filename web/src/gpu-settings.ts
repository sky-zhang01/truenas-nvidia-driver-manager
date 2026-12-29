import type { ClockRange, GpuPolicyEntry, GpuSettingResult, GpuSettingsRecord, HomeGpus, TaskDetail } from "./api.js";
import { expandText } from "./dom.js";
import type { Lang } from "./messages.js";
import { stateReadErrorReasonKey } from "./rules.js";

type Snapshot = GpuSettingsRecord["snapshot"][number];
type NamedGpu = { name: string; pci_address: string };
type SettingsDetail = Pick<TaskDetail, "gpu_settings" | "replace" | "nvidia_smi_gpus">;
const REASONS = new Set([
  "value_unreadable", "command_failed", "gpu_not_found", "value_out_of_range",
  "readback_mismatch", "snapshot_failed", "driver_not_confirmed", "unsupported_architecture",
]);

function reasonText(reason: string | null | undefined, lang: Lang): string {
  const key = REASONS.has(reason ?? "") ? reason : "unknown";
  return expandText(`gpu.settings.reason.${key}`, {}, lang);
}

function standardBus(bus: string): string {
  return bus.toLowerCase().replace(/^0000([0-9a-f]{4}):/, "$1:");
}

function gpuText(bus: string, gpus: NamedGpu[], lang: Lang): string {
  const address = standardBus(bus);
  const gpu = gpus.find((entry) => standardBus(entry.pci_address) === address && entry.name.trim());
  return gpu ? expandText("gpu.settings.gpu", { name: gpu.name, address }, lang) : address;
}

function itemText(item: string, result: GpuSettingResult | null | undefined, lang: Lang): string | null {
  if (!result) return null;
  if (result.status === "restored") return expandText("gpu.settings.restored", { item }, lang);
  if (result.status === "could_not_restore") {
    return expandText("gpu.settings.failed", { item, reason: reasonText(result.reason, lang) }, lang);
  }
  return null;
}

function powerItem(snapshot: Snapshot | undefined, policy: GpuPolicyEntry | undefined, gpu: string, lang: Lang): string {
  const watts = policy?.power_limit_watts ?? snapshot?.power_limit;
  const key = watts === null || watts === undefined ? "gpu.settings.power_unknown" : "gpu.settings.power";
  return expandText(key, { gpu, watts }, lang);
}

function clockItem(
  range: ClockRange | undefined,
  knownKey: string,
  unknownKey: string,
  gpu: string,
  lang: Lang,
): string {
  if (!range) return expandText(unknownKey, { gpu }, lang);
  return expandText(knownKey, { gpu, range: `${range.min}-${range.max}` }, lang);
}

function nonDefault(snapshot: Snapshot): boolean {
  return snapshot.persistence_mode === true || (snapshot.power_limit !== null &&
    snapshot.default_power_limit !== null && Number(snapshot.power_limit) !== Number(snapshot.default_power_limit));
}

function hasSavedPolicy(record: GpuSettingsRecord): boolean {
  return Object.keys(record.policy?.gpus ?? {}).length > 0;
}

export function gpuSettingsText(record: GpuSettingsRecord | null | undefined, lang: Lang, gpus: NamedGpu[] = []): string | null {
  if (!record) return null;
  const parts: string[] = [];
  if (record.snapshot_error) {
    parts.push(expandText("gpu.settings.snapshot_failed", { reason: reasonText(record.snapshot_error, lang) }, lang));
  }
  const showSkipped = Boolean(
    record.skipped_reason &&
    (record.snapshot.some(nonDefault) || hasSavedPolicy(record) || Boolean(record.policy_error)),
  );
  if (showSkipped) {
    parts.push(expandText("gpu.settings.skipped", { reason: reasonText(record.skipped_reason, lang) }, lang));
  }
  if (record.policy_error) {
    const reason = expandText(stateReadErrorReasonKey(record.policy_error), {}, lang);
    parts.push(expandText("gpu.settings.policy_unreadable", { reason }, lang));
  }
  if (!showSkipped && !(record.snapshot_error && !hasSavedPolicy(record) && !record.policy_error)) {
    const sep = lang === "zh" ? "；" : "; ";
    const items: string[] = [];
    for (const gpu of record.restore) {
      const snapshot = record.snapshot.find((entry) => entry.pci_bus_id === gpu.pci_bus_id);
      const policy = record.policy?.gpus?.[gpu.pci_bus_id];
      const name = gpuText(gpu.pci_bus_id, gpus, lang);
      const persistence = expandText("gpu.settings.persistence", { gpu: name }, lang);
      const power = powerItem(snapshot, policy, name, lang);
      const gpuClock = clockItem(
        policy?.gpu_locked_clocks_mhz,
        "gpu.settings.gpu_clocks",
        "gpu.settings.gpu_clocks_unknown",
        name,
        lang,
      );
      const memClock = clockItem(
        policy?.memory_locked_clocks_mhz,
        "gpu.settings.memory_clocks",
        "gpu.settings.memory_clocks_unknown",
        name,
        lang,
      );
      for (const item of [
        itemText(persistence, gpu.persistence_mode, lang),
        itemText(power, gpu.power_limit, lang),
        itemText(gpuClock, gpu.gpu_locked_clocks, lang),
        itemText(memClock, gpu.memory_locked_clocks, lang),
      ]) {
        if (item) items.push(item);
      }
    }
    if (items.length) {
      parts.push(expandText("gpu.settings.summary", { items: items.join(sep) }, lang));
    }
  }
  return parts.length ? parts.join(" ") : null;
}

function successfulUnload(exit: unknown): boolean {
  return typeof exit === "object" && exit !== null && (exit as { code?: unknown }).code === 0;
}

export function taskGpuSettingsText(detail: SettingsDetail, lang: Lang, home?: HomeGpus): string | null {
  const unloaded = detail.replace.some((pass) => pass.unloaded.length > 0 ||
    pass.module_correction?.unloads.some((attempt) => successfulUnload(attempt.exit)) ||
    pass.module_correction?.waits?.some((wait) => wait.result === "unloaded"));
  const firstInstallPolicy = !unloaded &&
    Boolean(
      detail.gpu_settings?.policy_error ||
      (detail.gpu_settings?.policy && Object.keys(detail.gpu_settings.policy.gpus).length > 0 &&
        (detail.gpu_settings.restore.length > 0 || Boolean(detail.gpu_settings.skipped_reason))),
    );
  if (!unloaded && !firstInstallPolicy) return null;
  const observed = detail.nvidia_smi_gpus && "value" in detail.nvidia_smi_gpus ? detail.nvidia_smi_gpus.value : [];
  const homeGpus = home && "value" in home ? home.value?.devices ?? [] : [];
  const names = [...observed, ...homeGpus.flatMap((gpu) => gpu.name ? [{ name: gpu.name, pci_address: gpu.address }] : [])];
  return gpuSettingsText(detail.gpu_settings, lang, names);
}
