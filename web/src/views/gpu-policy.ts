import {
  ApiError,
  getGpuPolicy,
  postApplyGpuPolicy,
  postResetGpuPolicy,
  putGpuPolicy,
  type ClockRange,
  type GpuPolicyApplyResult,
  type GpuPolicyEntry,
  type GpuPolicyMutationResponse,
  type GpuPolicyResponse,
  type LiveGpuCapabilities,
  type PolicyControlResult,
} from "../api.js";
import { closeDialog, makeDialog } from "../dialog.js";
import {
  apiErrorNotice,
  appendInline,
  clear,
  el,
  expand,
  expandText,
  queryFailed,
  renderNotice,
} from "../dom.js";
import type { App } from "../main.js";
import type { Lang } from "../messages.js";
import { stateReadErrorReasonKey } from "../rules.js";
import { guardSignedIn } from "../session-view.js";

const MAX_CLOCK_MHZ = 100_000;
const POWER_RE = /^\d{1,7}(?:\.\d{1,3})?$/;
const INT_RE = /^\d{1,6}$/;
const KNOWN_SETTING_REASONS = new Set([
  "value_unreadable",
  "command_failed",
  "gpu_not_found",
  "value_out_of_range",
  "readback_mismatch",
  "snapshot_failed",
  "driver_not_confirmed",
  "unsupported_architecture",
]);

export interface PolicyDraft {
  persistence: "" | "on" | "off";
  power: string;
  gpuMin: string;
  gpuMax: string;
  memMin: string;
  memMax: string;
}

function parsePositiveDecimal(raw: string): string | null {
  const s = raw.trim();
  if (!POWER_RE.test(s)) return null;
  const [wholeRaw, fracRaw = ""] = s.split(".");
  const whole = Number.parseInt(wholeRaw ?? "", 10);
  const frac = fracRaw.replace(/0+$/, "");
  if (!Number.isFinite(whole) || (whole === 0 && frac === "")) return null;
  return frac ? `${whole}.${frac}` : String(whole);
}

function parseClockPair(minRaw: string, maxRaw: string): ClockRange | null | "invalid" {
  const minStr = minRaw.trim();
  const maxStr = maxRaw.trim();
  if (minStr === "" && maxStr === "") return null;
  if (!INT_RE.test(minStr) || !INT_RE.test(maxStr)) return "invalid";
  const min = Number.parseInt(minStr, 10);
  const max = Number.parseInt(maxStr, 10);
  if (max < 1 || min > max || max > MAX_CLOCK_MHZ) return "invalid";
  return { min, max };
}

export function parsePolicyDraft(
  draft: PolicyDraft,
): { ok: true; entry: GpuPolicyEntry | null } | { ok: false; field: string } {
  const entry: GpuPolicyEntry = {};
  if (draft.persistence === "on") entry.persistence_mode = true;
  else if (draft.persistence === "off") entry.persistence_mode = false;

  if (draft.power.trim() !== "") {
    const power = parsePositiveDecimal(draft.power);
    if (power === null) return { ok: false, field: "power_limit_watts" };
    entry.power_limit_watts = power;
  }

  const gpuClock = parseClockPair(draft.gpuMin, draft.gpuMax);
  if (gpuClock === "invalid") return { ok: false, field: "gpu_locked_clocks_mhz" };
  if (gpuClock !== null) entry.gpu_locked_clocks_mhz = gpuClock;

  const memClock = parseClockPair(draft.memMin, draft.memMax);
  if (memClock === "invalid") return { ok: false, field: "memory_locked_clocks_mhz" };
  if (memClock !== null) entry.memory_locked_clocks_mhz = memClock;

  if (
    entry.persistence_mode === undefined &&
    entry.power_limit_watts === undefined &&
    entry.gpu_locked_clocks_mhz === undefined &&
    entry.memory_locked_clocks_mhz === undefined
  ) {
    return { ok: true, entry: null };
  }
  return { ok: true, entry };
}

function busSlug(bus: string): string {
  return bus.replace(/[^0-9a-f]/gi, "-");
}

function standardBus(bus: string): string {
  return bus.toLowerCase().replace(/^0000([0-9a-f]{4}):/, "$1:");
}

function settingReasonText(reason: string | null | undefined, lang: Lang): string {
  const key = KNOWN_SETTING_REASONS.has(reason ?? "") ? reason : "unknown";
  return expandText(`gpu.settings.reason.${key}`, {}, lang);
}

function formatControlResult(itemKey: string, res: PolicyControlResult, lang: Lang): string | null {
  if (res.status === "not_needed") return null;
  const item = expandText(itemKey, {}, lang);
  if (res.status === "could_not_apply") {
    return expandText(
      "gpu_policy.status.could_not_apply",
      { item, reason: settingReasonText(res.reason, lang) },
      lang,
    );
  }
  return expandText(`gpu_policy.status.${res.status}`, { item }, lang);
}

function renderResultsNotice(results: GpuPolicyApplyResult[], lang: Lang): HTMLElement {
  const sep = lang === "zh" ? "\uff1b" : "; ";
  const items: string[] = [];
  let anyFailure = false;
  for (const row of results) {
    const pairs: [string, PolicyControlResult][] = [
      ["gpu_policy.item.persistence", row.persistence_mode],
      ["gpu_policy.item.power", row.power_limit],
      ["gpu_policy.item.gpu_clocks", row.gpu_locked_clocks],
      ["gpu_policy.item.memory_clocks", row.memory_locked_clocks],
    ];
    for (const [key, res] of pairs) {
      if (res.status === "could_not_apply") anyFailure = true;
      const text = formatControlResult(key, res, lang);
      if (text) items.push(results.length > 1 ? `${standardBus(row.pci_bus_id)}: ${text}` : text);
    }
  }
  if (items.length === 0) {
    return renderNotice("gpu_policy.nothing_applied", {}, lang, { role: "status" });
  }
  return renderNotice(
    anyFailure ? "gpu_policy.applied_partial" : "gpu_policy.applied_ok",
    { items: items.join(sep) },
    lang,
    { role: "status" },
  );
}

function renderResetNotice(
  res: GpuPolicyMutationResponse,
  clearedPolicy: boolean,
  lang: Lang,
): DocumentFragment {
  const frag = document.createDocumentFragment();
  if (res.policy_cleared ?? clearedPolicy) {
    frag.append(renderNotice("gpu_policy.file_cleared", {}, lang, { role: "status" }));
  }
  if (res.reset_error) {
    frag.append(renderNotice("gpu_policy.reset_failed", { reason: res.reset_error }, lang));
  } else if (res.results.length === 0 && "unknown" in res.live && res.live.unknown) {
    frag.append(renderNotice("gpu_policy.reset_failed", { reason: res.live.unknown }, lang));
  } else {
    frag.append(renderResultsNotice(res.results, lang));
  }
  return frag;
}

function readingRow(label: string, value: string): HTMLElement {
  const row = el("div", { class: "reading" });
  row.append(el("span", { class: "reading-label", text: label }));
  row.append(el("span", { class: "reading-value", text: value }));
  return row;
}

function renderPolicyError(err: unknown, target: HTMLElement, lang: Lang): void {
  if (err instanceof ApiError && err.key === "gpu_policy.unreadable") {
    const code = typeof err.params["reason"] === "string" ? err.params["reason"] : "io_error";
    target.append(
      renderNotice(
        "gpu_policy.unreadable",
        { reason: { key: stateReadErrorReasonKey(code), params: {} } },
        lang,
      ),
    );
    return;
  }
  if (err instanceof ApiError && err.key === "gpu_policy.unsaved") {
    const code = typeof err.params["reason"] === "string" ? err.params["reason"] : "reason.io_error";
    target.append(
      renderNotice("gpu_policy.unsaved", { reason: { key: code, params: {} } }, lang),
    );
    return;
  }
  target.append(apiErrorNotice(err, lang));
}

function renderLiveSummary(gpu: LiveGpuCapabilities, lang: Lang): HTMLElement {
  const box = el("div", { class: "gpu-policy-live" });
  const unavailable = expandText("gpu_policy.value.unavailable", {}, lang);

  const pmText =
    gpu.persistence_mode === true
      ? expandText("gpu_policy.value.enabled", {}, lang)
      : gpu.persistence_mode === false
        ? expandText("gpu_policy.value.disabled", {}, lang)
        : unavailable;
  box.append(readingRow(expandText("gpu_policy.live.persistence", {}, lang), pmText));

  const powerText =
    gpu.power_limit_watts !== null &&
    gpu.default_power_limit_watts !== null &&
    gpu.min_power_limit_watts !== null &&
    gpu.max_power_limit_watts !== null
      ? expandText(
          "gpu_policy.value.power_detail",
          {
            current: gpu.power_limit_watts,
            default: gpu.default_power_limit_watts,
            min: gpu.min_power_limit_watts,
            max: gpu.max_power_limit_watts,
          },
          lang,
        )
      : gpu.power_limit_watts !== null
        ? `${gpu.power_limit_watts} W`
        : unavailable;
  box.append(readingRow(expandText("gpu_policy.live.power", {}, lang), powerText));

  const gpuClockText =
    gpu.current_graphics_clock_mhz !== null && gpu.max_graphics_clock_mhz !== null
      ? expandText(
          "gpu_policy.value.clock_detail",
          { current: gpu.current_graphics_clock_mhz, max: gpu.max_graphics_clock_mhz },
          lang,
        )
      : gpu.current_graphics_clock_mhz !== null
        ? `${gpu.current_graphics_clock_mhz} MHz`
        : unavailable;
  box.append(readingRow(expandText("gpu_policy.live.gpu_clock", {}, lang), gpuClockText));

  const memClockText =
    gpu.current_memory_clock_mhz !== null && gpu.max_memory_clock_mhz !== null
      ? expandText(
          "gpu_policy.value.clock_detail",
          { current: gpu.current_memory_clock_mhz, max: gpu.max_memory_clock_mhz },
          lang,
        )
      : gpu.current_memory_clock_mhz !== null
        ? `${gpu.current_memory_clock_mhz} MHz`
        : unavailable;
  box.append(readingRow(expandText("gpu_policy.live.mem_clock", {}, lang), memClockText));

  return box;
}

export function renderGpuPolicy(app: App, container: HTMLElement): void {
  const lang = app.lang;
  void (async () => {
    let data: GpuPolicyResponse;
    try {
      data = await getGpuPolicy();
    } catch (err) {
      if (!container.isConnected) return;
      if (err instanceof ApiError && err.isSessionEnded) {
        app.sessionEnded();
        return;
      }
      container.append(apiErrorNotice(err, lang));
      return;
    }
    if (!(await guardSignedIn(app, container))) return;
    mountGpuPolicy(app, container, data);
  })();
}

export function mountGpuPolicy(
  app: App,
  container: HTMLElement,
  initialData: GpuPolicyResponse,
): void {
  const lang = app.lang;
  let data = initialData;
  let busy = false;

  clear(container);
  container.append(el("h2", { text: expandText("nav.gpu_policy", {}, lang) }));
  const intro = el("p", { class: "hint" });
  appendInline(
    intro,
    expand("gpu_policy.intro", {}, lang).segments.flatMap((s) => s.nodes),
    lang,
  );
  container.append(intro);

  const globalActions = el("div", { class: "actions" });
  const applyAllBtn = el("button", {
    type: "button",
    class: "btn-primary",
    text: expandText("gpu_policy.apply_all", {}, lang),
  });
  const resetAllBtn = el("button", {
    type: "button",
    text: expandText("gpu_policy.reset_all", {}, lang),
  });
  const refreshBtn = el("button", {
    type: "button",
    text: expandText("gpu_policy.refresh", {}, lang),
  });
  globalActions.append(applyAllBtn, resetAllBtn, refreshBtn);

  const pageNotice = el("div", { class: "gpu-policy-notice" });
  const cardsBox = el("div", { class: "gpu-policy-list" });
  container.append(globalActions, pageNotice, cardsBox);

  const refreshData = async (): Promise<void> => {
    const next = await getGpuPolicy();
    if (!container.isConnected) return;
    data = next;
    renderBody();
  };

  const runAction = (work: () => Promise<void>): void => {
    if (busy) return;
    busy = true;
    renderGlobalState();
    void (async () => {
      try {
        await work();
      } catch (err) {
        if (!container.isConnected) return;
        if (err instanceof ApiError && err.isSessionEnded) {
          app.sessionEnded();
          return;
        }
        clear(pageNotice);
        renderPolicyError(err, pageNotice, lang);
      } finally {
        busy = false;
        if (container.isConnected) renderGlobalState();
      }
    })();
  };

  const renderGlobalState = (): void => {
    const hasSaved = Object.keys(data.policy?.gpus ?? {}).length > 0;
    const hasLive = "value" in data.live && (data.live.value?.length ?? 0) > 0;
    applyAllBtn.disabled = busy || !data.pid_host_ok || !hasSaved || data.policy_error !== null;
    resetAllBtn.disabled = busy || !data.pid_host_ok || !hasLive;
    refreshBtn.disabled = busy;
  };

  applyAllBtn.addEventListener("click", () => {
    runAction(async () => {
      clear(pageNotice);
      const res = await postApplyGpuPolicy(null);
      if (!container.isConnected) return;
      data = { ...data, policy: res.policy, policy_error: null, live: res.live };
      renderBody();
      pageNotice.append(renderResultsNotice(res.results, lang));
    });
  });

  resetAllBtn.addEventListener("click", () => {
    runAction(async () => {
      clear(pageNotice);
      const res = await postResetGpuPolicy(null, false);
      if (!container.isConnected) return;
      data = { ...data, policy: res.policy ?? data.policy, live: res.live };
      renderBody();
      pageNotice.append(renderResetNotice(res, false, lang));
    });
  });

  refreshBtn.addEventListener("click", () => {
    runAction(async () => {
      clear(pageNotice);
      await refreshData();
    });
  });

  const openClearCorruptDialog = (trigger: HTMLElement): void => {
    const exp = expand("gpu_policy.clear_corrupt_confirm", {}, lang);
    const segText = (kind: "title" | "body"): string =>
      exp.segments
        .find((s) => s.kind === kind)
        ?.nodes.map((n) => n.text)
        .join("") ?? "";
    const { dialog, show } = makeDialog({ title: segText("title"), trigger });
    dialog.append(el("p", { text: segText("body") }));
    const confirmBtn = el("button", {
      type: "button",
      class: "btn-danger",
      text: expandText("gpu_policy.clear_corrupt", {}, lang),
    });
    const cancelBtn = el("button", {
      type: "button",
      text: expandText("dialog.close", {}, lang),
    });
    const dismiss = (): void => {
      closeDialog(dialog);
      dialog.remove();
    };
    cancelBtn.addEventListener("click", dismiss);
    confirmBtn.addEventListener("click", () => {
      dismiss();
      runAction(async () => {
        clear(pageNotice);
        const res = await postResetGpuPolicy(null, true);
        if (!container.isConnected) return;
        data = { ...data, policy: res.policy, policy_error: null, live: res.live };
        renderBody();
        pageNotice.append(renderResetNotice(res, true, lang));
      });
    });
    const btnRow = el("div", { class: "dialog-buttons" });
    btnRow.append(confirmBtn, cancelBtn);
    dialog.append(btnRow);
    show();
  };

  const renderCard = (
    bus: string,
    live: LiveGpuCapabilities | null,
    saved: GpuPolicyEntry | undefined,
  ): HTMLElement => {
    const slug = busSlug(bus);
    const card = el("section", { class: "gpu-policy-card" });

    const head = el("div", { class: "gpu-policy-head" });
    const title = live?.name
      ? expandText("gpu.settings.gpu", { name: live.name, address: standardBus(bus) }, lang)
      : standardBus(bus);
    head.append(el("h3", { class: "gpu-policy-title", text: title }));
    const metaText = live
      ? live.compute_cap
        ? expandText("gpu_policy.compute_cap", { cap: live.compute_cap }, lang)
        : expandText("gpu_policy.compute_cap_unknown", {}, lang)
      : expandText("gpu_policy.offline_badge", {}, lang);
    head.append(el("span", { class: "gpu-policy-meta", text: metaText }));
    card.append(head);

    if (live) {
      card.append(renderLiveSummary(live, lang));
    }

    const form = el("form", { class: "gpu-policy-form" });
    const fields = el("div", { class: "gpu-policy-grid" });

    // 1. Persistence mode
    const pmId = `gpu-policy-${slug}-pm`;
    const pmGroup = el("div", { class: "gpu-policy-field" });
    const pmLabel = el("label", { for: pmId });
    appendInline(pmLabel, expand("gpu_policy.field.persistence", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const pmSelect = el("select", { id: pmId, name: "persistence_mode" }) as HTMLSelectElement;
    pmSelect.append(
      el("option", { value: "", text: expandText("gpu_policy.option.unmanaged", {}, lang) }),
      el("option", { value: "on", text: expandText("gpu_policy.option.on", {}, lang) }),
      el("option", { value: "off", text: expandText("gpu_policy.option.off", {}, lang) }),
    );
    pmSelect.value =
      saved?.persistence_mode === true ? "on" : saved?.persistence_mode === false ? "off" : "";
    pmGroup.append(pmLabel, pmSelect);
    fields.append(pmGroup);

    // 2. Power limit
    const powerId = `gpu-policy-${slug}-power`;
    const powerGroup = el("div", { class: "gpu-policy-field" });
    const powerLabel = el("label", { for: powerId });
    appendInline(powerLabel, expand("gpu_policy.field.power", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const powerInput = el("input", {
      id: powerId,
      name: "power_limit_watts",
      type: "text",
      value: saved?.power_limit_watts ?? "",
    }) as HTMLInputElement;
    powerInput.setAttribute("inputmode", "decimal");
    const powerHint =
      live?.min_power_limit_watts && live.max_power_limit_watts
        ? expandText(
            "gpu_policy.hint.power_range",
            { min: live.min_power_limit_watts, max: live.max_power_limit_watts },
            lang,
          )
        : expandText("gpu_policy.hint.power_plain", {}, lang);
    powerGroup.append(powerLabel, powerInput, el("p", { class: "hint", text: powerHint }));
    fields.append(powerGroup);

    // 3. GPU locked clocks (Volta+)
    const gpuClockDisabled = live?.gpu_clocks_supported !== true;
    const gpuMinId = `gpu-policy-${slug}-gpu-min`;
    const gpuMaxId = `gpu-policy-${slug}-gpu-max`;
    const gpuClockGroup = el("div", { class: "gpu-policy-field" });
    const gpuClockPair = el("div", { class: "gpu-policy-pair" });
    const gpuMinWrap = el("div", {});
    const gpuMinLabel = el("label", { for: gpuMinId });
    appendInline(gpuMinLabel, expand("gpu_policy.field.gpu_min", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const gpuMinInput = el("input", {
      id: gpuMinId,
      name: "gpu_clock_min",
      type: "number",
      min: "0",
      max: String(live?.max_graphics_clock_mhz ?? MAX_CLOCK_MHZ),
      step: "1",
      disabled: gpuClockDisabled,
      value: saved?.gpu_locked_clocks_mhz ? String(saved.gpu_locked_clocks_mhz.min) : "",
    }) as HTMLInputElement;
    gpuMinWrap.append(gpuMinLabel, gpuMinInput);

    const gpuMaxWrap = el("div", {});
    const gpuMaxLabel = el("label", { for: gpuMaxId });
    appendInline(gpuMaxLabel, expand("gpu_policy.field.gpu_max", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const gpuMaxInput = el("input", {
      id: gpuMaxId,
      name: "gpu_clock_max",
      type: "number",
      min: "1",
      max: String(live?.max_graphics_clock_mhz ?? MAX_CLOCK_MHZ),
      step: "1",
      disabled: gpuClockDisabled,
      value: saved?.gpu_locked_clocks_mhz ? String(saved.gpu_locked_clocks_mhz.max) : "",
    }) as HTMLInputElement;
    gpuMaxWrap.append(gpuMaxLabel, gpuMaxInput);
    gpuClockPair.append(gpuMinWrap, gpuMaxWrap);

    const gpuClockHint =
      live?.gpu_clocks_supported === false
        ? expandText("gpu_policy.hint.gpu_clock_unsupported", {}, lang)
        : gpuClockDisabled
          ? expandText("gpu_policy.hint.arch_unknown", {}, lang)
          : expandText(
              "gpu_policy.hint.gpu_clock_range",
              { max: live?.max_graphics_clock_mhz ?? MAX_CLOCK_MHZ },
              lang,
            );
    gpuClockGroup.append(gpuClockPair, el("p", { class: "hint", text: gpuClockHint }));
    fields.append(gpuClockGroup);

    // 4. Memory locked clocks (Ampere+)
    const memClockDisabled = live?.memory_clocks_supported !== true;
    const memMinId = `gpu-policy-${slug}-mem-min`;
    const memMaxId = `gpu-policy-${slug}-mem-max`;
    const memClockGroup = el("div", { class: "gpu-policy-field" });
    const memClockPair = el("div", { class: "gpu-policy-pair" });
    const memMinWrap = el("div", {});
    const memMinLabel = el("label", { for: memMinId });
    appendInline(memMinLabel, expand("gpu_policy.field.mem_min", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const memMinInput = el("input", {
      id: memMinId,
      name: "mem_clock_min",
      type: "number",
      min: "0",
      max: String(live?.max_memory_clock_mhz ?? MAX_CLOCK_MHZ),
      step: "1",
      disabled: memClockDisabled,
      value: saved?.memory_locked_clocks_mhz ? String(saved.memory_locked_clocks_mhz.min) : "",
    }) as HTMLInputElement;
    memMinWrap.append(memMinLabel, memMinInput);

    const memMaxWrap = el("div", {});
    const memMaxLabel = el("label", { for: memMaxId });
    appendInline(memMaxLabel, expand("gpu_policy.field.mem_max", {}, lang).segments.flatMap((s) => s.nodes), lang);
    const memMaxInput = el("input", {
      id: memMaxId,
      name: "mem_clock_max",
      type: "number",
      min: "1",
      max: String(live?.max_memory_clock_mhz ?? MAX_CLOCK_MHZ),
      step: "1",
      disabled: memClockDisabled,
      value: saved?.memory_locked_clocks_mhz ? String(saved.memory_locked_clocks_mhz.max) : "",
    }) as HTMLInputElement;
    memMaxWrap.append(memMaxLabel, memMaxInput);
    memClockPair.append(memMinWrap, memMaxWrap);

    const memClockHint =
      live?.memory_clocks_supported === false
        ? expandText("gpu_policy.hint.mem_clock_unsupported", {}, lang)
        : memClockDisabled
          ? expandText("gpu_policy.hint.arch_unknown", {}, lang)
          : expandText(
              "gpu_policy.hint.mem_clock_range",
              { max: live?.max_memory_clock_mhz ?? MAX_CLOCK_MHZ },
              lang,
            );
    memClockGroup.append(memClockPair, el("p", { class: "hint", text: memClockHint }));
    fields.append(memClockGroup);

    const cardNotice = el("div", { class: "gpu-policy-card-notice" });
    const rowActions = el("div", { class: "actions" });
    const saveApplyBtn = el("button", {
      type: "submit",
      class: "btn-primary",
      disabled: !data.pid_host_ok || live === null || data.policy_error !== null,
      text: expandText("gpu_policy.save_apply", {}, lang),
    });
    const saveOnlyBtn = el("button", {
      type: "button",
      disabled: data.policy_error !== null,
      text: expandText("gpu_policy.save_only", {}, lang),
    });
    const resetGpuBtn = el("button", {
      type: "button",
      disabled: !data.pid_host_ok || live === null,
      text: expandText("gpu_policy.reset_gpu", {}, lang),
    });
    rowActions.append(saveApplyBtn, saveOnlyBtn, resetGpuBtn);

    if (saved) {
      const clearBtn = el("button", {
        type: "button",
        disabled: data.policy_error !== null,
        text: expandText("gpu_policy.clear_gpu", {}, lang),
      });
      clearBtn.addEventListener("click", () => {
        runAction(async () => {
          clear(cardNotice);
          const res = await putGpuPolicy(bus, null, false);
          if (!container.isConnected) return;
          data = { ...data, policy: res.policy, policy_error: null, live: res.live };
          renderBody();
          pageNotice.append(renderNotice("gpu_policy.saved", {}, lang, { role: "status" }));
        });
      });
      rowActions.append(clearBtn);
    }

    const submitDraft = (apply: boolean): void => {
      clear(cardNotice);
      const parsed = parsePolicyDraft({
        persistence: pmSelect.value as "" | "on" | "off",
        power: powerInput.value,
        gpuMin: gpuClockDisabled ? "" : gpuMinInput.value,
        gpuMax: gpuClockDisabled ? "" : gpuMaxInput.value,
        memMin: memClockDisabled ? "" : memMinInput.value,
        memMax: memClockDisabled ? "" : memMaxInput.value,
      });
      if (!parsed.ok) {
        cardNotice.append(
          renderNotice("gpu_policy.invalid", { field: parsed.field }, lang),
        );
        return;
      }
      let entry = parsed.entry;
      if (gpuClockDisabled && saved?.gpu_locked_clocks_mhz) {
        entry = {
          ...(entry ?? {}),
          gpu_locked_clocks_mhz: { ...saved.gpu_locked_clocks_mhz },
        };
      }
      if (memClockDisabled && saved?.memory_locked_clocks_mhz) {
        entry = {
          ...(entry ?? {}),
          memory_locked_clocks_mhz: { ...saved.memory_locked_clocks_mhz },
        };
      }
      runAction(async () => {
        clear(pageNotice);
        const res = await putGpuPolicy(bus, entry, apply);
        if (!container.isConnected) return;
        data = { ...data, policy: res.policy, policy_error: null, live: res.live };
        renderBody();
        if (apply) {
          pageNotice.append(renderResultsNotice(res.results, lang));
        } else {
          pageNotice.append(renderNotice("gpu_policy.saved", {}, lang, { role: "status" }));
        }
      });
    };

    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      submitDraft(true);
    });
    saveOnlyBtn.addEventListener("click", () => submitDraft(false));
    resetGpuBtn.addEventListener("click", () => {
      runAction(async () => {
        clear(pageNotice);
        const res = await postResetGpuPolicy(bus, false);
        if (!container.isConnected) return;
        data = { ...data, policy: res.policy ?? data.policy, live: res.live };
        renderBody();
        pageNotice.append(renderResetNotice(res, false, lang));
      });
    });

    form.append(fields, rowActions, cardNotice);
    card.append(form);
    return card;
  };

  const renderBody = (): void => {
    clear(cardsBox);
    renderGlobalState();

    if (data.policy_error) {
      const code =
        typeof data.policy_error.params?.["reason"] === "string"
          ? data.policy_error.params["reason"]
          : "io_error";
      cardsBox.append(
        renderNotice(
          "gpu_policy.unreadable",
          { reason: { key: stateReadErrorReasonKey(code), params: {} } },
          lang,
        ),
      );
      const recoverBtn = el("button", {
        type: "button",
        class: "btn-danger gpu-policy-clear-corrupt",
        disabled: !data.pid_host_ok,
        text: expandText("gpu_policy.clear_corrupt", {}, lang),
      });
      recoverBtn.addEventListener("click", () => openClearCorruptDialog(recoverBtn));
      cardsBox.append(el("div", { class: "actions" }, [recoverBtn]));
    }

    if ("unknown" in data.live && data.live.unknown) {
      cardsBox.append(
        queryFailed("gpu_policy.query_object", data.live.unknown, null, lang),
      );
    }

    const liveMap = new Map<string, LiveGpuCapabilities>();
    if ("value" in data.live && data.live.value) {
      for (const gpu of data.live.value) liveMap.set(gpu.pci_bus_id, gpu);
    }
    const savedMap = data.policy?.gpus ?? {};
    const buses = Array.from(new Set([...liveMap.keys(), ...Object.keys(savedMap)])).sort();

    if (buses.length === 0) {
      cardsBox.append(el("p", { class: "hint", text: expandText("gpu_policy.empty", {}, lang) }));
      return;
    }

    for (const bus of buses) {
      cardsBox.append(renderCard(bus, liveMap.get(bus) ?? null, savedMap[bus]));
    }
  };

  renderBody();
}
