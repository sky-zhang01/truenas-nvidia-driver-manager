import type { GpuSettingResult, GpuSettingsRecord, HomeGpus, TaskDetail } from "./api.js";
import { expandText } from "./dom.js";
import type { Lang } from "./messages.js";

type Snapshot = GpuSettingsRecord["snapshot"][number];
type NamedGpu = { name: string; pci_address: string };
type SettingsDetail = Pick<TaskDetail, "gpu_settings" | "replace" | "nvidia_smi_gpus">;
const REASONS = new Set([
  "value_unreadable", "command_failed", "gpu_not_found", "value_out_of_range",
  "readback_mismatch", "snapshot_failed", "driver_not_confirmed",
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

function itemText(item: string, result: GpuSettingResult, lang: Lang): string | null {
  if (result.status === "restored") return expandText("gpu.settings.restored", { item }, lang);
  if (result.status === "could_not_restore") {
    return expandText("gpu.settings.failed", { item, reason: reasonText(result.reason, lang) }, lang);
  }
  return null;
}

function powerItem(snapshot: Snapshot | undefined, gpu: string, lang: Lang): string {
  const watts = snapshot?.power_limit;
  const key = watts === null || watts === undefined ? "gpu.settings.power_unknown" : "gpu.settings.power";
  return expandText(key, { gpu, watts }, lang);
}

function nonDefault(snapshot: Snapshot): boolean {
  return snapshot.persistence_mode === true || (snapshot.power_limit !== null &&
    snapshot.default_power_limit !== null && Number(snapshot.power_limit) !== Number(snapshot.default_power_limit));
}

export function gpuSettingsText(record: GpuSettingsRecord | null | undefined, lang: Lang, gpus: NamedGpu[] = []): string | null {
  if (!record) return null;
  if (record.snapshot_error) {
    return expandText("gpu.settings.snapshot_failed", { reason: reasonText(record.snapshot_error, lang) }, lang);
  }
  if (record.skipped_reason && record.snapshot.some(nonDefault)) {
    return expandText("gpu.settings.skipped", { reason: reasonText(record.skipped_reason, lang) }, lang);
  }
  const items: string[] = [];
  for (const gpu of record.restore) {
    const snapshot = record.snapshot.find((entry) => entry.pci_bus_id === gpu.pci_bus_id);
    const name = gpuText(gpu.pci_bus_id, gpus, lang);
    const persistence = expandText("gpu.settings.persistence", { gpu: name }, lang);
    const power = powerItem(snapshot, name, lang);
    for (const item of [itemText(persistence, gpu.persistence_mode, lang), itemText(power, gpu.power_limit, lang)]) {
      if (item) items.push(item);
    }
  }
  return items.length ? expandText("gpu.settings.summary", { items: items.join(lang === "zh" ? "；" : "; ") }, lang) : null;
}

function successfulUnload(exit: unknown): boolean {
  return typeof exit === "object" && exit !== null && (exit as { code?: unknown }).code === 0;
}

export function taskGpuSettingsText(detail: SettingsDetail, lang: Lang, home?: HomeGpus): string | null {
  const unloaded = detail.replace.some((pass) => pass.unloaded.length > 0 ||
    pass.module_correction?.unloads.some((attempt) => successfulUnload(attempt.exit)) ||
    pass.module_correction?.waits?.some((wait) => wait.result === "unloaded"));
  if (!unloaded) return null;
  const observed = detail.nvidia_smi_gpus && "value" in detail.nvidia_smi_gpus ? detail.nvidia_smi_gpus.value : [];
  const homeGpus = home && "value" in home ? home.value?.devices ?? [] : [];
  const names = [...observed, ...homeGpus.flatMap((gpu) => gpu.name ? [{ name: gpu.name, pci_address: gpu.address }] : [])];
  return gpuSettingsText(detail.gpu_settings, lang, names);
}
