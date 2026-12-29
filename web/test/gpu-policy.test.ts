import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import type { GpuPolicyResponse, GpuSettingsRecord, LiveGpuCapabilities } from "../src/api.js";
import { expandText } from "../src/dom.js";
import { gpuSettingsText, taskGpuSettingsText } from "../src/gpu-settings.js";
import { MESSAGES } from "../src/messages.js";
import { mountGpuPolicy, parsePolicyDraft } from "../src/views/gpu-policy.js";
import { FakeElement, FakeText, installDom } from "./dom-shim.js";

const BUS1 = "00000000:01:00.0";
const BUS2 = "00000000:02:00.0";

function walkElements(root: FakeElement): FakeElement[] {
  const out: FakeElement[] = [];
  const visit = (node: FakeElement): void => {
    out.push(node);
    for (const child of node.children) {
      if (child instanceof FakeElement) visit(child);
    }
  };
  visit(root);
  return out;
}

function sampleGpu(overrides: Partial<LiveGpuCapabilities> = {}): LiveGpuCapabilities {
  return {
    pci_bus_id: BUS1,
    name: "NVIDIA GeForce RTX 4090",
    compute_cap: "8.9",
    persistence_mode: true,
    power_limit_watts: "250",
    default_power_limit_watts: "450",
    min_power_limit_watts: "150",
    max_power_limit_watts: "450",
    current_graphics_clock_mhz: 210,
    max_graphics_clock_mhz: 3105,
    current_memory_clock_mhz: 405,
    max_memory_clock_mhz: 10501,
    gpu_clocks_supported: true,
    memory_clocks_supported: true,
    ...overrides,
  };
}

test("parsePolicyDraft validates bounded power and clock inputs", () => {
  const valid = parsePolicyDraft({
    persistence: "on",
    power: "250.5",
    gpuMin: "0",
    gpuMax: "2100",
    memMin: "5000",
    memMax: "10501",
  });
  assert.deepEqual(valid, {
    ok: true,
    entry: {
      persistence_mode: true,
      power_limit_watts: "250.5",
      gpu_locked_clocks_mhz: { min: 0, max: 2100 },
      memory_locked_clocks_mhz: { min: 5000, max: 10501 },
    },
  });

  const empty = parsePolicyDraft({
    persistence: "",
    power: "",
    gpuMin: "",
    gpuMax: "",
    memMin: "",
    memMax: "",
  });
  assert.deepEqual(empty, { ok: true, entry: null });

  assert.deepEqual(
    parsePolicyDraft({ persistence: "", power: "0", gpuMin: "", gpuMax: "", memMin: "", memMax: "" }),
    { ok: false, field: "power_limit_watts" },
  );
  assert.deepEqual(
    parsePolicyDraft({ persistence: "", power: "", gpuMin: "2000", gpuMax: "1500", memMin: "", memMax: "" }),
    { ok: false, field: "gpu_locked_clocks_mhz" },
  );
  assert.deepEqual(
    parsePolicyDraft({ persistence: "", power: "", gpuMin: "0", gpuMax: "", memMin: "", memMax: "" }),
    { ok: false, field: "gpu_locked_clocks_mhz" },
  );
  assert.deepEqual(
    parsePolicyDraft({ persistence: "", power: "", gpuMin: "", gpuMax: "", memMin: "0", memMax: "0" }),
    { ok: false, field: "memory_locked_clocks_mhz" },
  );
});

test("gpuSettingsText renders clock lock results, unsupported architecture, and policy_error in both languages", () => {
  const record: GpuSettingsRecord = {
    snapshot: [{ pci_bus_id: BUS1, persistence_mode: false, power_limit: "450", default_power_limit: "450" }],
    snapshot_error: null,
    skipped_reason: null,
    policy: {
      gpus: {
        [BUS1]: {
          gpu_locked_clocks_mhz: { min: 0, max: 2100 },
          memory_locked_clocks_mhz: { min: 5000, max: 10501 },
        },
      },
    },
    policy_error: null,
    restore: [
      {
        pci_bus_id: BUS1,
        persistence_mode: { status: "not_needed" },
        power_limit: { status: "not_needed" },
        gpu_locked_clocks: { status: "restored" },
        memory_locked_clocks: { status: "could_not_restore", reason: "unsupported_architecture" },
      },
    ],
  };

  for (const lang of ["en", "zh"] as const) {
    assert.ok(MESSAGES["gpu.settings.reason.unsupported_architecture"]?.[lang]);
    assert.ok(MESSAGES["gpu.settings.gpu_clocks"]?.[lang]);
    assert.ok(MESSAGES["gpu.settings.memory_clocks"]?.[lang]);
    const text = gpuSettingsText(record, lang);
    assert.ok(text, `${lang}: expected non-null summary`);
    assert.ok(text.includes("0-2100 MHz") || text.includes("0\u20132100 MHz"), `${lang}: ${text}`);
    assert.ok(text.includes("5000-10501 MHz") || text.includes("5000\u201310501 MHz"), `${lang}: ${text}`);
    assert.ok(
      text.includes(expandText("gpu.settings.reason.unsupported_architecture", {}, lang)),
      `${lang}: ${text}`,
    );
  }

  const corrupt: GpuSettingsRecord = {
    snapshot: [],
    snapshot_error: null,
    skipped_reason: null,
    restore: [],
    policy_error: "invalid",
  };
  for (const lang of ["en", "zh"] as const) {
    assert.ok(MESSAGES["gpu.settings.policy_unreadable"]?.[lang]);
    const text = gpuSettingsText(corrupt, lang);
    assert.ok(text, `${lang}: expected corrupt policy summary`);
    assert.ok(
      text.includes(expandText("state_read_error.reason.invalid", {}, lang)),
      `${lang}: ${text}`,
    );
  }
});

test("mountGpuPolicy renders labeled controls, architecture gates, and corrupt-file recovery", () => {
  installDom();
  const app = {
    lang: "en",
    signedIn: true,
    login: { logged_in: true, setup: { problems: [] }, credentials: "ok", show_reset_help: false },
    addCleanup: () => {},
    sessionEnded: () => {},
  } as unknown as Parameters<typeof mountGpuPolicy>[0];

  const data: GpuPolicyResponse = {
    pid_host_ok: true,
    policy_error: null,
    policy: {
      gpus: {
        [BUS1]: { persistence_mode: true, power_limit_watts: "250", gpu_locked_clocks_mhz: { min: 0, max: 2100 } },
      },
    },
    live: {
      value: [
        sampleGpu(),
        sampleGpu({
          pci_bus_id: BUS2,
          name: "NVIDIA GeForce GTX 1080",
          compute_cap: "6.1",
          gpu_clocks_supported: false,
          memory_clocks_supported: false,
        }),
      ],
    },
  };

  const container = new FakeElement("main");
  mountGpuPolicy(app, container as unknown as HTMLElement, data);
  const nodes = walkElements(container);
  const cards = nodes.filter((n) => n.className.split(/\s+/).includes("gpu-policy-card"));
  assert.equal(cards.length, 2, "renders one card per GPU");

  // Every form input and select has a matching label[for].
  const controls = nodes.filter((n) => n.tagName === "INPUT" || n.tagName === "SELECT");
  assert.ok(controls.length >= 12, `expected 6 controls per GPU, got ${controls.length}`);
  const labelFors = new Set(
    nodes
      .filter((n) => n.tagName === "LABEL")
      .map((n) => n.getAttribute("for"))
      .filter((v): v is string => Boolean(v)),
  );
  for (const control of controls) {
    assert.ok(control.id, "control must have an id");
    assert.ok(labelFors.has(control.id), `missing label for ${control.id}`);
  }

  // Pascal card (BUS2) disables both GPU and memory clock inputs; Ada card (BUS1) enables them.
  const bus1GpuMax = nodes.find((n) => n.id.includes("00000000-01-00-0") && n.id.endsWith("-gpu-max"));
  const bus2GpuMax = nodes.find((n) => n.id.includes("00000000-02-00-0") && n.id.endsWith("-gpu-max"));
  const bus2MemMax = nodes.find((n) => n.id.includes("00000000-02-00-0") && n.id.endsWith("-mem-max"));
  assert.ok(bus1GpuMax && bus2GpuMax && bus2MemMax, "clock inputs exist");
  const isDisabled = (node: FakeElement): boolean =>
    Boolean((node as unknown as { disabled?: boolean }).disabled);
  assert.equal(isDisabled(bus1GpuMax), false);
  assert.equal(isDisabled(bus2GpuMax), true);
  assert.equal(isDisabled(bus2MemMax), true);

  // Corrupt policy file renders an alert notice and recovery button.
  const corruptBox = new FakeElement("main");
  mountGpuPolicy(app, corruptBox as unknown as HTMLElement, {
    pid_host_ok: true,
    policy: null,
    policy_error: { key: "gpu_policy.unreadable", params: { reason: "invalid" } },
    live: { value: [sampleGpu()] },
  });
  const corruptNodes = walkElements(corruptBox);
  assert.ok(corruptNodes.some((n) => n.getAttribute("role") === "alert"));
  assert.ok(
    corruptNodes.some((n) => n.tagName === "BUTTON" && n.className.includes("gpu-policy-clear-corrupt")),
  );
});

class InteractiveElement extends FakeElement {
  value = "";
  disabled = false;
  open = false;
  tabIndex = 0;
  dataset: Record<string, string> = {};
  private handlers = new Map<string, ((ev: Event) => void)[]>();

  override addEventListener(): void;
  override addEventListener(type: string, listener: (ev: Event) => void): void;
  override addEventListener(type?: string, listener?: (ev: Event) => void): void {
    if (!type || !listener) return;
    const list = this.handlers.get(type) ?? [];
    list.push(listener);
    this.handlers.set(type, list);
  }

  click(): void {
    if (this.disabled) return;
    for (const fn of this.handlers.get("click") ?? []) fn(new Event("click"));
  }

  showModal(): void {
    this.open = true;
  }

  close(): void {
    this.open = false;
  }
}

function installInteractiveDom(): { body: InteractiveElement } {
  const body = new InteractiveElement("body");
  (globalThis as unknown as { HTMLElement: unknown }).HTMLElement = FakeElement;
  (globalThis as unknown as { document: unknown }).document = {
    body,
    createElement: (tag: string) => new InteractiveElement(tag),
    createTextNode: (text: string) => new FakeText(text),
    createDocumentFragment: () => new InteractiveElement("#fragment"),
    querySelectorAll: () => [],
    getElementById: () => null,
  };
  return { body };
}

function walkInteractive(root: FakeElement): InteractiveElement[] {
  return walkElements(root) as InteractiveElement[];
}

function makeApp(lang: "en" | "zh" = "en"): Parameters<typeof mountGpuPolicy>[0] {
  return {
    lang,
    signedIn: true,
    login: { logged_in: true, setup: { problems: [] }, credentials: "ok", show_reset_help: false },
    addCleanup: () => {},
    sessionEnded: () => {},
  } as unknown as Parameters<typeof mountGpuPolicy>[0];
}

const settled = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

test("save only with 470-style unknown compute capability preserves disabled clock locks on PUT", async () => {
  installInteractiveDom();
  const calls: { url: string; method: string; body: Record<string, unknown> }[] = [];
  const oldFetch = globalThis.fetch;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    calls.push({ url: String(input), method: init?.method ?? "GET", body });
    return new Response(
      JSON.stringify({
        policy: { gpus: { [BUS1]: body["policy"] } },
        results: [],
        live: { value: [sampleGpu({ compute_cap: null, gpu_clocks_supported: null, memory_clocks_supported: null })] },
      }),
      { status: 200 },
    );
  }) as typeof fetch;

  try {
    const container = new InteractiveElement("main");
    const initial: GpuPolicyResponse = {
      pid_host_ok: true,
      policy_error: null,
      policy: {
        gpus: {
          [BUS1]: {
            persistence_mode: true,
            power_limit_watts: "250",
            gpu_locked_clocks_mhz: { min: 0, max: 2100 },
            memory_locked_clocks_mhz: { min: 5000, max: 10501 },
          },
        },
      },
      live: {
        value: [
          sampleGpu({
            compute_cap: null,
            gpu_clocks_supported: null,
            memory_clocks_supported: null,
          }),
        ],
      },
    };
    mountGpuPolicy(makeApp("en"), container as unknown as HTMLElement, initial);
    const nodes = walkInteractive(container);
    const powerInput = nodes.find((n) => n.id.endsWith("-power"));
    const saveOnlyBtn = nodes.find(
      (n) => n.tagName === "BUTTON" && n.textContent === expandText("gpu_policy.save_only", {}, "en"),
    );
    assert.ok(powerInput && saveOnlyBtn, "power input and save-only button exist");
    powerInput.value = "240";
    saveOnlyBtn.click();
    await settled();

    assert.equal(calls.length, 1);
    assert.equal(calls[0]!.method, "PUT");
    assert.equal(calls[0]!.url, "/api/gpu-policy");
    assert.deepEqual(calls[0]!.body, {
      pci_bus_id: BUS1,
      apply: false,
      policy: {
        persistence_mode: true,
        power_limit_watts: "240",
        gpu_locked_clocks_mhz: { min: 0, max: 2100 },
        memory_locked_clocks_mhz: { min: 5000, max: 10501 },
      },
    });
  } finally {
    globalThis.fetch = oldFetch;
  }
});

test("saved GPU with live.unknown disables both clock pairs with explanation and retains stored values on save", async () => {
  for (const lang of ["en", "zh"] as const) {
    installInteractiveDom();
    const calls: { body: Record<string, unknown> }[] = [];
    const oldFetch = globalThis.fetch;
    globalThis.fetch = (async (_input: RequestInfo | URL, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
      calls.push({ body });
      return new Response(
        JSON.stringify({
          policy: { gpus: { [BUS1]: body["policy"] } },
          results: [],
          live: { unknown: { key: "reason.exit_status", params: { code: 1 } } },
        }),
        { status: 200 },
      );
    }) as typeof fetch;

    try {
      const container = new InteractiveElement("main");
      const initial: GpuPolicyResponse = {
        pid_host_ok: true,
        policy_error: null,
        policy: {
          gpus: {
            [BUS1]: {
              persistence_mode: true,
              power_limit_watts: "250",
              gpu_locked_clocks_mhz: { min: 0, max: 2100 },
              memory_locked_clocks_mhz: { min: 5000, max: 10501 },
            },
          },
        },
        live: { unknown: { key: "reason.exit_status", params: { code: 1 } } },
      };
      mountGpuPolicy(makeApp(lang), container as unknown as HTMLElement, initial);
      const nodes = walkInteractive(container);
      for (const suffix of ["-gpu-min", "-gpu-max", "-mem-min", "-mem-max"]) {
        const input = nodes.find((n) => n.id.endsWith(suffix));
        assert.ok(input, `${lang}: missing ${suffix}`);
        assert.equal(input.disabled, true, `${lang}: ${suffix} must be disabled when live is unknown`);
      }
      const explanation = expandText("gpu_policy.hint.arch_unknown", {}, lang);
      assert.ok(
        container.textContent.includes(explanation),
        `${lang}: expected localized clock-disable explanation`,
      );

      const powerInput = nodes.find((n) => n.id.endsWith("-power"))!;
      const saveOnlyBtn = nodes.find(
        (n) => n.tagName === "BUTTON" && n.textContent === expandText("gpu_policy.save_only", {}, lang),
      )!;
      powerInput.value = "240";
      saveOnlyBtn.click();
      await settled();

      assert.equal(calls.length, 1);
      assert.deepEqual(calls[0]!.body, {
        pci_bus_id: BUS1,
        apply: false,
        policy: {
          persistence_mode: true,
          power_limit_watts: "240",
          gpu_locked_clocks_mhz: { min: 0, max: 2100 },
          memory_locked_clocks_mhz: { min: 5000, max: 10501 },
        },
      });
    } finally {
      globalThis.fetch = oldFetch;
    }
  }
});

test("reset all with failed inventory query renders failed reset notice in EN and ZH and reports file clearing separately", async () => {
  for (const lang of ["en", "zh"] as const) {
    // 1. Reset all (clear_policy: false) after page load, inventory query fails.
    installInteractiveDom();
    const oldFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          policy: { gpus: { [BUS1]: { power_limit_watts: "250" } } },
          policy_cleared: false,
          results: [],
          reset_error: { key: "reason.exit_status", params: { code: 1 } },
          live: { unknown: { key: "reason.exit_status", params: { code: 1 } } },
        }),
        { status: 200 },
      )) as typeof fetch;

    try {
      const container = new InteractiveElement("main");
      mountGpuPolicy(makeApp(lang), container as unknown as HTMLElement, {
        pid_host_ok: true,
        policy_error: null,
        policy: { gpus: { [BUS1]: { power_limit_watts: "250" } } },
        live: { value: [sampleGpu()] },
      });
      const nodes = walkInteractive(container);
      const resetAllBtn = nodes.find(
        (n) => n.tagName === "BUTTON" && n.textContent === expandText("gpu_policy.reset_all", {}, lang),
      )!;
      resetAllBtn.click();
      await settled();

      const pageNotice = walkInteractive(container).find((n) => n.className.includes("gpu-policy-notice"))!;
      const alerts = walkInteractive(pageNotice).filter((n) => n.getAttribute("role") === "alert");
      assert.equal(alerts.length, 1, `${lang}: expected failed reset alert, got: ${pageNotice.textContent}`);
      assert.equal(
        pageNotice.textContent.includes(expandText("gpu_policy.nothing_applied", {}, lang)),
        false,
        `${lang}: must not show nothing_applied on inventory failure`,
      );
      assert.ok(
        pageNotice.textContent.includes(expandText("reason.exit_status", { code: 1 }, lang)),
        `${lang}: expected failure reason in notice: ${pageNotice.textContent}`,
      );
    } finally {
      globalThis.fetch = oldFetch;
    }

    // 2. Corrupt file recovery (clear_policy: true) with failed inventory query reports file clearing and reset failure separately.
    const { body } = installInteractiveDom();
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          policy: { gpus: {} },
          policy_cleared: true,
          results: [],
          reset_error: { key: "reason.exit_status", params: { code: 1 } },
          live: { unknown: { key: "reason.exit_status", params: { code: 1 } } },
        }),
        { status: 200 },
      )) as typeof fetch;

    try {
      const container = new InteractiveElement("main");
      mountGpuPolicy(makeApp(lang), container as unknown as HTMLElement, {
        pid_host_ok: true,
        policy: null,
        policy_error: { key: "gpu_policy.unreadable", params: { reason: "invalid" } },
        live: { value: [sampleGpu()] },
      });
      const recoverBtn = walkInteractive(container).find((n) =>
        n.className.includes("gpu-policy-clear-corrupt"),
      )!;
      recoverBtn.click();
      const confirmBtn = walkInteractive(body).find(
        (n) => n.tagName === "BUTTON" && n.className.includes("btn-danger"),
      )!;
      confirmBtn.click();
      await settled();

      const pageNotice = walkInteractive(container).find((n) => n.className.includes("gpu-policy-notice"))!;
      const notices = walkInteractive(pageNotice).filter((n) => n.className.includes("notice"));
      assert.ok(
        notices.length >= 2,
        `${lang}: expected separate notices for file clearing and reset failure, got ${notices.length}: ${pageNotice.textContent}`,
      );
      assert.ok(
        notices.some((n) => n.getAttribute("role") === "status"),
        `${lang}: expected status notice for cleared policy file`,
      );
      assert.ok(
        notices.some((n) => n.getAttribute("role") === "alert"),
        `${lang}: expected alert notice for failed GPU reset`,
      );
    } finally {
      globalThis.fetch = oldFetch;
    }
  }
});

test("taskGpuSettingsText renders first-install skipped policy record in both languages", () => {
  const detail = {
    replace: [],
    nvidia_smi_gpus: null,
    gpu_settings: {
      snapshot: [],
      snapshot_error: null,
      restore: [],
      skipped_reason: "driver_not_confirmed",
      policy: { gpus: { [BUS1]: { persistence_mode: true } } },
      policy_error: null,
    },
  };
  for (const lang of ["en", "zh"] as const) {
    const text = taskGpuSettingsText(detail, lang);
    assert.ok(text, `${lang}: expected skipped notice on first-install failed check with saved policy`);
    assert.ok(
      text.includes(expandText("gpu.settings.reason.driver_not_confirmed", {}, lang)),
      `${lang}: ${text}`,
    );
  }
});

test("taskGpuSettingsText renders both skip reason and policy_error on failed first-install with corrupt policy in EN and ZH", () => {
  const detail = {
    replace: [],
    nvidia_smi_gpus: null,
    gpu_settings: {
      snapshot: [],
      snapshot_error: null,
      restore: [],
      skipped_reason: "driver_not_confirmed",
      policy: null,
      policy_error: "invalid",
    },
  };
  for (const lang of ["en", "zh"] as const) {
    const text = taskGpuSettingsText(detail, lang);
    assert.ok(text, `${lang}: expected combined notice on failed first-install with corrupt policy`);
    const skipText = expandText(
      "gpu.settings.skipped",
      { reason: expandText("gpu.settings.reason.driver_not_confirmed", {}, lang) },
      lang,
    );
    const policyErrText = expandText(
      "gpu.settings.policy_unreadable",
      { reason: expandText("state_read_error.reason.invalid", {}, lang) },
      lang,
    );
    assert.ok(text.includes(skipText), `${lang}: missing skip reason in "${text}"`);
    assert.ok(text.includes(policyErrText), `${lang}: missing policy_error in "${text}"`);
  }
});

test("gpu-policy.test.ts source file contains strictly ASCII bytes (< 128)", () => {
  let dir = dirname(fileURLToPath(import.meta.url));
  let sourcePath: string | null = null;
  for (let up = 0; up < 4; up += 1) {
    const candidate = join(dir, "test", "gpu-policy.test.ts");
    try {
      readFileSync(candidate, "utf8");
      sourcePath = candidate;
      break;
    } catch {
      const sibling = join(dir, "gpu-policy.test.ts");
      try {
        readFileSync(sibling, "utf8");
        sourcePath = sibling;
        break;
      } catch {
        dir = join(dir, "..");
      }
    }
  }
  assert.ok(sourcePath, "could not locate web/test/gpu-policy.test.ts");
  const bytes = new TextEncoder().encode(readFileSync(sourcePath, "utf8"));
  const nonAscii: number[] = [];
  for (let i = 0; i < bytes.length; i += 1) {
    if (bytes[i]! >= 128) nonAscii.push(i);
  }
  assert.deepEqual(nonAscii, [], `non-ASCII byte offsets in ${sourcePath}: ${nonAscii.join(",")}`);
});
