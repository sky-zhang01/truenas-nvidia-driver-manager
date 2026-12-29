import type { GpuReading, HomeNvregItem, HomeResponse, NvregParams } from "./api.js";
import { el, expandText, queryFailed } from "./dom.js";
import type { Lang } from "./messages.js";
import { conflict, majorOf, queryObjectKey } from "./rules.js";

const MODULE_TYPE_MIN_BRANCH = 555;

export interface NvregChoice {
  values: NvregParams;
}

export function nvregAllowsGpuFirmware(
  selectedGpus: GpuReading[],
  version: string | null | undefined,
): boolean {
  if (!version) return false;
  const major = majorOf(version);
  if (major === null || major < MODULE_TYPE_MIN_BRANCH) return false;
  if (selectedGpus.length === 0) return false;
  return selectedGpus.some((g) => g.modules === "closed_only") && !conflict(selectedGpus);
}

export function hasNvregParams(params: NvregParams | null | undefined): boolean {
  if (!params) return false;
  return (
    params.NVreg_EnableResizableBar !== undefined ||
    params.NVreg_DynamicPowerManagement !== undefined ||
    params.NVreg_EnableStreamMemOPs !== undefined ||
    params.NVreg_EnableGpuFirmware !== undefined
  );
}

export function nvregPayload(choice: NvregChoice): NvregParams | undefined {
  const out: NvregParams = {};
  if (choice.values.NVreg_EnableResizableBar !== undefined) {
    out.NVreg_EnableResizableBar = choice.values.NVreg_EnableResizableBar;
  }
  if (choice.values.NVreg_DynamicPowerManagement !== undefined) {
    out.NVreg_DynamicPowerManagement = choice.values.NVreg_DynamicPowerManagement;
  }
  if (choice.values.NVreg_EnableStreamMemOPs !== undefined) {
    out.NVreg_EnableStreamMemOPs = choice.values.NVreg_EnableStreamMemOPs;
  }
  if (choice.values.NVreg_EnableGpuFirmware !== undefined) {
    out.NVreg_EnableGpuFirmware = choice.values.NVreg_EnableGpuFirmware;
  }
  return hasNvregParams(out) ? out : undefined;
}

interface FieldSpec {
  key: keyof NvregParams;
  labelKey: string;
  options: readonly { value: string; textKey: string }[];
  hintKey?: string;
  proprietaryOnly?: boolean;
}

const FIELDS: readonly FieldSpec[] = [
  {
    key: "NVreg_EnableResizableBar",
    labelKey: "update.nvreg.rebar",
    options: [
      { value: "0", textKey: "update.nvreg.rebar.0" },
      { value: "1", textKey: "update.nvreg.rebar.1" },
    ],
    hintKey: "update.nvreg.rebar.hint",
  },
  {
    key: "NVreg_DynamicPowerManagement",
    labelKey: "update.nvreg.dpm",
    options: [
      { value: "0", textKey: "update.nvreg.dpm.0" },
      { value: "1", textKey: "update.nvreg.dpm.1" },
      { value: "2", textKey: "update.nvreg.dpm.2" },
      { value: "3", textKey: "update.nvreg.dpm.3" },
    ],
    hintKey: "update.nvreg.dpm.hint",
  },
  {
    key: "NVreg_EnableStreamMemOPs",
    labelKey: "update.nvreg.stream_mem_ops",
    options: [
      { value: "0", textKey: "update.nvreg.stream_mem_ops.0" },
      { value: "1", textKey: "update.nvreg.stream_mem_ops.1" },
    ],
  },
  {
    key: "NVreg_EnableGpuFirmware",
    labelKey: "update.nvreg.gpu_firmware",
    options: [
      { value: "0", textKey: "update.nvreg.gpu_firmware.0" },
      { value: "1", textKey: "update.nvreg.gpu_firmware.1" },
    ],
    hintKey: "update.nvreg.gpu_firmware.hint",
    proprietaryOnly: true,
  },
];

function applySelection(choice: NvregChoice, key: keyof NvregParams, raw: string): void {
  if (raw === "") {
    delete choice.values[key];
    return;
  }
  const parsed = Number(raw);
  if (key === "NVreg_DynamicPowerManagement") {
    if (parsed === 0 || parsed === 1 || parsed === 2 || parsed === 3) {
      choice.values.NVreg_DynamicPowerManagement = parsed;
    }
    return;
  }
  if (parsed === 0 || parsed === 1) {
    choice.values[key] = parsed;
  }
}

export function nvregChoiceNode(
  lang: Lang,
  selectedGpus: GpuReading[],
  choice: NvregChoice,
  selectedVersion: string | null | undefined,
  idPrefix = "",
  onChange?: () => void,
): HTMLElement {
  const firmwareAllowed = nvregAllowsGpuFirmware(selectedGpus, selectedVersion);
  if (!firmwareAllowed) {
    delete choice.values.NVreg_EnableGpuFirmware;
  }
  const fs = el("fieldset", { class: "nvreg-fieldset", id: `${idPrefix}nvreg-area` });
  fs.append(el("legend", { text: expandText("update.nvreg.legend", {}, lang) }));
  fs.append(el("p", { class: "hint nvreg-intro", text: expandText("update.nvreg.summary", {}, lang) }));

  for (const field of FIELDS) {
    const disabled = field.proprietaryOnly === true && !firmwareAllowed;
    const selectId = `${idPrefix}nvreg-${field.key}`;
    const hintId = `${selectId}-hint`;
    const row = el("div", { class: "nvreg-field" });
    row.append(el("label", { for: selectId, text: expandText(field.labelKey, {}, lang) }));
    const select = el("select", { id: selectId, disabled });
    select.append(el("option", { value: "", text: expandText("update.nvreg.default", {}, lang) }));
    for (const opt of field.options) {
      select.append(el("option", { value: opt.value, text: expandText(opt.textKey, {}, lang) }));
    }
    const current = choice.values[field.key];
    select.value = current === undefined ? "" : String(current);
    select.addEventListener("change", () => {
      applySelection(choice, field.key, select.value);
      onChange?.();
    });
    const describedBy: string[] = [];
    if (field.hintKey) describedBy.push(hintId);
    if (disabled) describedBy.push(`${selectId}-unavailable`);
    if (describedBy.length > 0) select.setAttribute("aria-describedby", describedBy.join(" "));
    row.append(select);
    if (field.hintKey) {
      row.append(el("p", { class: "hint nvreg-hint", id: hintId, text: expandText(field.hintKey, {}, lang) }));
    }
    if (disabled) {
      row.append(
        el("p", {
          class: "hint nvreg-hint",
          id: `${selectId}-unavailable`,
          text: expandText("update.nvreg.gpu_firmware.unavailable", {}, lang),
        }),
      );
    }
    fs.append(row);
  }
  return fs;
}

function homeItemText(item: HomeNvregItem, lang: Lang): string {
  if ("not_loaded" in item.active) {
    return expandText("home.nvreg.not_loaded", { name: item.name, configured: item.configured }, lang);
  }
  if ("value" in item.active) {
    return expandText(
      item.matched ? "home.nvreg.matched" : "home.nvreg.mismatch",
      { name: item.name, configured: item.configured, active: item.active.value },
      lang,
    );
  }
  return expandText(
    "home.nvreg.unknown",
    { name: item.name, configured: item.configured, reason: item.active.unknown },
    lang,
  );
}

export function nvregReadingNode(home: HomeResponse, lang: Lang): HTMLElement | null {
  const reading = home.nvreg;
  if (reading === null || reading === undefined) return null;
  const value = el("div", { class: "gpu-readout" });
  if (reading.unknown !== undefined) {
    value.append(
      el("p", { class: "reading-value", text: "UNKNOWN" }),
      queryFailed(queryObjectKey("nvreg"), reading.unknown, null, lang),
    );
  } else {
    for (const item of reading.value.items) {
      value.append(el("p", { class: "reading-value", text: homeItemText(item, lang) }));
    }
  }
  const row = el("div", { class: "reading", id: "home-nvreg" });
  row.append(el("span", { class: "reading-label", text: expandText("home.nvreg", {}, lang) }), value);
  return row;
}
