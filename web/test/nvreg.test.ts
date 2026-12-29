import { test } from "node:test";
import assert from "node:assert/strict";

import type { CheckRecord, GpuReading, HomeResponse, NvregCheckRecord } from "../src/api.js";
import { expandText } from "../src/dom.js";
import { MESSAGES } from "../src/messages.js";
import { checkFailureItems, checkItems, normalizeReason } from "../src/rules.js";
import { installDom, domShim, FakeElement, FakeText } from "./dom-shim.js";

function walk(node: FakeElement): FakeElement[] {
  const out: FakeElement[] = [];
  for (const child of node.children) {
    if (child instanceof FakeElement) out.push(child, ...walk(child));
  }
  return out;
}

function textOf(node: FakeElement | FakeText): string {
  if (node instanceof FakeText) return node.textContent;
  return node.children.map(textOf).join("\n");
}

function recordEvents(): Map<FakeElement, Map<string, Array<() => void>>> {
  installDom();
  const recorded = new Map<FakeElement, Map<string, Array<() => void>>>();
  const doc = domShim();
  const create = doc.createElement.bind(doc);
  doc.createElement = (tagName: string): FakeElement => {
    const node = create(tagName);
    node.addEventListener = ((type: string, listener: () => void): void => {
      const byType = recorded.get(node) ?? new Map();
      const list = byType.get(type) ?? [];
      list.push(listener);
      byType.set(type, list);
      recorded.set(node, byType);
    }) as FakeElement["addEventListener"];
    return node;
  };
  return recorded;
}

const gpu = (address: string, modules: GpuReading["modules"]): GpuReading => ({
  address,
  device: modules === "closed_only" ? "1b80" : modules === "open_only" ? "2b85" : "2684",
  name: modules === "closed_only" ? "GTX 1080" : modules === "open_only" ? "RTX 5090" : "RTX 4090",
  modules,
  too_new: [],
  too_old: [],
});

test("nvregChoiceNode renders strictly the 4 whitelisted controls and gates NVreg_EnableGpuFirmware to proprietary builds", async () => {
  const events = recordEvents();
  const { nvregChoiceNode, nvregPayload, nvregAllowsGpuFirmware } = await import("../src/nvreg.js");

  const closedGpu = [gpu("0000:01:00.0", "closed_only")];
  const openGpu = [gpu("0000:01:00.0", "either")];
  const blackwellGpu = [gpu("0000:01:00.0", "open_only")];

  assert.equal(nvregAllowsGpuFirmware(closedGpu, "580.178.04"), true);
  assert.equal(nvregAllowsGpuFirmware(openGpu, "580.178.04"), false);
  assert.equal(nvregAllowsGpuFirmware(blackwellGpu, "580.178.04"), false);
  assert.equal(nvregAllowsGpuFirmware([], "580.178.04"), false);
  assert.equal(nvregAllowsGpuFirmware(closedGpu, "470.256.02"), false);

  // Proprietary build enables all 4 selects and updates choice cleanly.
  const propChoice: Record<string, unknown> = { values: {} };
  const propNode = nvregChoiceNode(
    "en",
    closedGpu,
    propChoice as never,
    "580.178.04",
    "",
  ) as unknown as FakeElement;
  const selects = walk(propNode).filter((n) => n.tagName === "SELECT") as Array<
    FakeElement & { id: string; value: string; disabled: boolean }
  >;
  assert.deepEqual(
    selects.map((s) => s.id),
    [
      "nvreg-NVreg_EnableResizableBar",
      "nvreg-NVreg_DynamicPowerManagement",
      "nvreg-NVreg_EnableStreamMemOPs",
      "nvreg-NVreg_EnableGpuFirmware",
    ],
  );
  assert.equal(selects[3]?.disabled, false);

  selects[0]!.value = "1";
  for (const fn of events.get(selects[0]!)?.get("change") ?? []) fn();
  selects[1]!.value = "2";
  for (const fn of events.get(selects[1]!)?.get("change") ?? []) fn();
  selects[3]!.value = "0";
  for (const fn of events.get(selects[3]!)?.get("change") ?? []) fn();

  assert.deepEqual(nvregPayload(propChoice as never), {
    NVreg_EnableResizableBar: 1,
    NVreg_DynamicPowerManagement: 2,
    NVreg_EnableGpuFirmware: 0,
  });

  // Switching to an open-module GPU disables and clears NVreg_EnableGpuFirmware while keeping other params.
  const openNode = nvregChoiceNode(
    "en",
    openGpu,
    propChoice as never,
    "580.178.04",
    "",
  ) as unknown as FakeElement;
  const openSelects = walk(openNode).filter((n) => n.tagName === "SELECT") as Array<
    FakeElement & { id: string; value: string; disabled: boolean }
  >;
  assert.equal(openSelects[3]?.disabled, true);
  assert.deepEqual(nvregPayload(propChoice as never), {
    NVreg_EnableResizableBar: 1,
    NVreg_DynamicPowerManagement: 2,
  });

  // Empty choice returns undefined so unconfigured plans omit the nvreg key.
  assert.equal(nvregPayload({ values: {} }), undefined);

  // Zh rendering uses catalog messages cleanly.
  const zhNode = nvregChoiceNode("zh", openGpu, { values: {} }, "580.178.04", "upload-") as unknown as FakeElement;
  assert.ok(textOf(zhNode).includes(MESSAGES["update.nvreg.legend"]!.zh));
  assert.ok(textOf(zhNode).includes(MESSAGES["update.nvreg.gpu_firmware.unavailable"]!.zh));
});

test("nvregReadingNode renders absent, matched, mismatched, not_loaded, and unknown home statuses", async () => {
  installDom();
  const { nvregReadingNode } = await import("../src/nvreg.js");
  const baseHome = (nvreg: HomeResponse["nvreg"]): HomeResponse =>
    ({
      loaded_version: { value: "580.178.04" },
      canonical: { version: { value: "580.178.04" }, sha256: { value: "aa" } },
      truenas_version: { value: "25.10.7" },
      kernel: { value: "6.12" },
      link: { exists: true, points_to_canonical: true },
      original_saved: { saved: false },
      gpus: { value: { devices: [] } },
      nvreg,
      latest_task: null,
      interrupted: null,
      active_task: null,
      update_blocked: [],
    }) as HomeResponse;

  assert.equal(nvregReadingNode(baseHome(null), "en"), null);
  assert.equal(nvregReadingNode(baseHome(undefined), "en"), null);

  const activeNode = nvregReadingNode(
    baseHome({
      value: {
        items: [
          { name: "NVreg_EnableResizableBar", configured: 1, active: { value: 1 }, matched: true },
          { name: "NVreg_DynamicPowerManagement", configured: 2, active: { value: 0 }, matched: false },
          { name: "NVreg_EnableStreamMemOPs", configured: 1, active: { not_loaded: true }, matched: false },
          { name: "NVreg_EnableGpuFirmware", configured: 0, active: { unknown: { key: "reason.io_error", params: {} } }, matched: false },
        ],
      },
    }),
    "en",
  ) as unknown as FakeElement;
  const enText = textOf(activeNode);
  assert.match(enText, /NVreg_EnableResizableBar = 1 \(active: 1\)/);
  assert.match(enText, /NVreg_DynamicPowerManagement = 2 \(active: 0, does not match configuration\)/);
  assert.match(enText, /NVreg_EnableStreamMemOPs = 1 \(driver not loaded\)/);
  assert.match(enText, /NVreg_EnableGpuFirmware = 0 \(active: UNKNOWN/);
  assert.ok(enText.includes(MESSAGES["reason.io_error"]!.en));

  for (const lang of ["en", "zh"] as const) {
    const missingNode = nvregReadingNode(
      baseHome({
        value: {
          items: [
            {
              name: "NVreg_EnableResizableBar",
              configured: 1,
              active: { unknown: { key: "reason.file_missing", params: {} } },
              matched: false,
            },
          ],
        },
      }),
      lang,
    ) as unknown as FakeElement;
    const deniedNode = nvregReadingNode(
      baseHome({
        value: {
          items: [
            {
              name: "NVreg_EnableResizableBar",
              configured: 1,
              active: { unknown: { key: "reason.permission_denied", params: {} } },
              matched: false,
            },
          ],
        },
      }),
      lang,
    ) as unknown as FakeElement;
    const missingText = textOf(missingNode);
    const deniedText = textOf(deniedNode);
    assert.ok(missingText.includes("UNKNOWN"), `${lang}: missingText=${missingText}`);
    assert.ok(deniedText.includes("UNKNOWN"), `${lang}: deniedText=${deniedText}`);
    assert.ok(
      missingText.includes(MESSAGES["reason.file_missing"]![lang]),
      `${lang}: expected localized file_missing reason in ${missingText}`,
    );
    assert.ok(
      deniedText.includes(MESSAGES["reason.permission_denied"]![lang]),
      `${lang}: expected localized permission_denied reason in ${deniedText}`,
    );
    assert.notEqual(missingText, deniedText, `${lang}: distinct reasons must render distinctly`);
  }

  const unknownNode = nvregReadingNode(
    baseHome({ unknown: { key: "reason.format_unrecognized", params: {} } }),
    "en",
  ) as unknown as FakeElement;
  assert.match(textOf(unknownNode), /UNKNOWN/);
  assert.ok(unknownNode.textContent.includes(MESSAGES["query.object.nvreg"]!.en));
});

test("checkItems, checkFailureItems, logParams, and normalizeReason handle nvreg", async () => {
  installDom();
  const { logParams } = await import("../src/views/tasks.js");

  const makeCheck = (nvreg: NvregCheckRecord | undefined): CheckRecord => ({
    pass: "update",
    since_before: { value: 1 },
    since_after: { value: 2 },
    refresh_ok: true,
    nvidia_smi: { value: "580.178.04" },
    proc_version: { value: "580.178.04" },
    expected: "580.178.04",
    version_ok: true,
    passed: nvreg?.ok ?? true,
    ...(nvreg ? { nvreg } : {}),
  });

  assert.equal(checkItems(makeCheck(undefined)).length, 2);

  const passingRec: NvregCheckRecord = {
    ok: true,
    items: [{ name: "NVreg_EnableResizableBar", expected: 1, observed: { value: 1 }, ok: true }],
  };
  const passItems = checkItems(makeCheck(passingRec));
  assert.equal(passItems.length, 3);
  assert.equal(passItems[2]?.check_item.key, "check.item.nvreg");
  assert.equal(passItems[2]?.observed.params?.["values"], "NVreg_EnableResizableBar=1");
  assert.equal(passItems[2]?.expected.params?.["values"], "NVreg_EnableResizableBar=1");
  assert.deepEqual(checkFailureItems(makeCheck(passingRec)), []);

  const failingRec: NvregCheckRecord = {
    ok: false,
    items: [
      { name: "NVreg_EnableResizableBar", expected: 1, observed: { value: 0 }, ok: false },
      { name: "NVreg_DynamicPowerManagement", expected: 2, observed: { unknown: { key: "reason.file_missing", params: {} } }, ok: false },
    ],
  };
  const failures = checkFailureItems(makeCheck(failingRec));
  assert.equal(failures.length, 1);
  assert.equal(failures[0]?.check_item.key, "check.item.nvreg");
  assert.equal(
    failures[0]?.observed.params?.["values"],
    "NVreg_EnableResizableBar=0, NVreg_DynamicPowerManagement=UNKNOWN",
  );
  assert.equal(
    failures[0]?.expected.params?.["values"],
    "NVreg_EnableResizableBar=1, NVreg_DynamicPowerManagement=2",
  );

  // Task log rendering for log.check_item with check_item === "nvreg".
  const lp = logParams("log.check_item", {
    check_item: "nvreg",
    passed: false,
    items: failingRec.items,
  });
  assert.deepEqual(lp["check_item"], { key: "check.item.nvreg", params: {} });
  assert.deepEqual(lp["check_result"], { key: "check.fail", params: {} });
  const enLog = expandText("log.check_item", lp, "en");
  assert.match(enLog, /NVreg_EnableResizableBar=0/);
  assert.match(enLog, /NVreg_EnableResizableBar=1/);
  const zhLog = expandText("log.check_item", lp, "zh");
  assert.ok(zhLog.includes(MESSAGES["check.item.nvreg"]!.zh));

  // Build reason normalization.
  for (const code of ["nvreg_install_failed", "artifact.nvreg_files", "artifact.nvreg_unexpected"]) {
    const normalized = normalizeReason(code);
    assert.equal(normalized.key, `build.${code}`);
    assert.ok(MESSAGES[normalized.key], normalized.key);
  }
  assert.ok(MESSAGES["log.build_step.nvreg_install"]);
  assert.ok(MESSAGES["plan.source_invalid.nvreg_proprietary_only"]);
});

interface InteractiveElement extends Omit<FakeElement, "querySelector" | "addEventListener"> {
  value: string;
  checked: boolean;
  disabled: boolean;
  hidden: boolean;
  open: boolean;
  tabIndex: number;
  selectedIndex: number;
  selectionStart: number | null;
  selectionEnd: number | null;
  dataset: Record<string, string>;
  style: { maxHeight: string; removeProperty: (prop: string) => void };
  showModal: () => void;
  close: () => void;
  setSelectionRange: (start: number, end: number) => void;
  getBoundingClientRect: () => { height: number };
  contains: (target: unknown) => boolean;
  replaceWith: (...nodes: (FakeElement | FakeText)[]) => void;
  querySelector: (selector: string) => FakeElement | null;
  querySelectorAll: (selector: string) => FakeElement[];
  addEventListener: (type: string, listener: (ev: unknown) => void) => void;
  dispatch: (type: string) => void;
}

const asInteractive = (node: FakeElement | undefined): InteractiveElement =>
  node as unknown as InteractiveElement;

function matchesSimpleSelector(node: FakeElement, selector: string): boolean {
  for (const part of selector.split(",").map((s) => s.trim())) {
    if (part.startsWith("#") && node.id === part.slice(1)) return true;
    if (part.startsWith(".") && node.className.split(/\s+/).includes(part.slice(1))) return true;
    const roleMatch = part.match(/^\[role="([^"]+)"\]$/);
    if (roleMatch && node.getAttribute("role") === roleMatch[1]) return true;
  }
  return false;
}

function installInteractiveDom(): {
  body: InteractiveElement;
  cleanup: () => void;
} {
  installDom();
  const doc = domShim();
  const prevGlobals = {
    HTMLElement: (globalThis as Record<string, unknown>)["HTMLElement"],
    HTMLInputElement: (globalThis as Record<string, unknown>)["HTMLInputElement"],
    HTMLDialogElement: (globalThis as Record<string, unknown>)["HTMLDialogElement"],
    window: (globalThis as Record<string, unknown>)["window"],
  };

  const enhance = (node: FakeElement): InteractiveElement => {
    const listeners = new Map<string, Array<(ev: unknown) => void>>();
    const elNode = Object.assign(node, {
      value: "",
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      tabIndex: 0,
      selectedIndex: -1,
      selectionStart: null as number | null,
      selectionEnd: null as number | null,
      dataset: {} as Record<string, string>,
      style: {
        maxHeight: "",
        removeProperty(): void {
          this.maxHeight = "";
        },
      },
      showModal(): void {
        this.open = true;
      },
      close(): void {
        this.open = false;
      },
      setSelectionRange(start: number, end: number): void {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      getBoundingClientRect(): { height: number } {
        return { height: 240 };
      },
      contains(target: unknown): boolean {
        if (target === node) return true;
        return walk(node).includes(target as FakeElement);
      },
      prepend(...nodes: (FakeElement | FakeText)[]): void {
        const first = node.firstChild;
        for (const item of nodes) {
          if (item instanceof FakeElement) node.insertBefore(item, first);
          else node.append(item);
        }
      },
      replaceWith(...nodes: (FakeElement | FakeText)[]): void {
        const parent = node.parent;
        if (!parent) return;
        const next = node.nextSibling;
        node.remove();
        for (const item of nodes) {
          if (item instanceof FakeElement) parent.insertBefore(item, next);
          else parent.append(item);
        }
      },
      querySelector(selector: string): FakeElement | null {
        return walk(node).find((n) => matchesSimpleSelector(n, selector)) ?? null;
      },
      querySelectorAll(selector: string): FakeElement[] {
        return walk(node).filter((n) => matchesSimpleSelector(n, selector));
      },
      addEventListener(type: string, listener: (ev: unknown) => void): void {
        const list = listeners.get(type) ?? [];
        list.push(listener);
        listeners.set(type, list);
      },
      dispatch(type: string): void {
        for (const fn of listeners.get(type) ?? []) {
          fn({
            preventDefault(): void {},
            stopImmediatePropagation(): void {},
          });
        }
      },
    }) as unknown as InteractiveElement;
    return elNode;
  };

  const body = enhance(new FakeElement("body"));
  doc.createElement = (tagName: string): FakeElement => enhance(new FakeElement(tagName)) as unknown as FakeElement;
  Object.assign(doc, {
    body,
    activeElement: null,
    getElementById(id: string): FakeElement | null {
      return walk(body as unknown as FakeElement).find((n) => n.id === id) ?? null;
    },
    querySelectorAll(selector: string): FakeElement[] {
      return walk(body as unknown as FakeElement).filter((n) => matchesSimpleSelector(n, selector));
    },
  });

  (globalThis as Record<string, unknown>)["HTMLElement"] = FakeElement;
  (globalThis as Record<string, unknown>)["HTMLInputElement"] = FakeElement;
  (globalThis as Record<string, unknown>)["HTMLDialogElement"] = FakeElement;
  (globalThis as Record<string, unknown>)["window"] = { setTimeout, clearTimeout };

  return {
    body,
    cleanup(): void {
      for (const [k, v] of Object.entries(prevGlobals)) {
        if (v === undefined) delete (globalThis as Record<string, unknown>)[k];
        else (globalThis as Record<string, unknown>)[k] = v;
      }
    },
  };
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

async function assertUploadVersionSwitchClearsGsp(mode: "manual" | "choose"): Promise<void> {
  const { body, cleanup } = installInteractiveDom();
  const prevFetch = globalThis.fetch;
  const cleanups: Array<() => void> = [];
  const postedPlans: Array<Record<string, unknown>> = [];

  const readyDebs = {
    "libnvidia-container1": { version: "1.20.3-1", sha256: "a".repeat(64), size: 10, client_name: "libnvidia-container1_1.20.3-1_amd64.deb" },
    "libnvidia-container-tools": { version: "1.20.3-1", sha256: "b".repeat(64), size: 10, client_name: "libnvidia-container-tools_1.20.3-1_amd64.deb" },
    "nvidia-container-toolkit-base": { version: "1.20.3-1", sha256: "c".repeat(64), size: 10, client_name: "nvidia-container-toolkit-base_1.20.3-1_amd64.deb" },
    "nvidia-container-toolkit": { version: "1.20.3-1", sha256: "d".repeat(64), size: 10, client_name: "nvidia-container-toolkit_1.20.3-1_amd64.deb" },
  };
  const currentGroup = {
    group_id: "grp-test-nvreg",
    run: {
      sha256: "e".repeat(64),
      size: 100,
      client_name: "NVIDIA-Linux-x86_64-custom.run",
      candidates: mode === "choose" ? ["580.178.04", "470.256.02"] : [],
    },
    debs: readyDebs,
    toolkit_version: "1.20.3-1",
    below_security_floor: false,
    problems: [],
  };

  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit): Promise<Response> => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url === "/api/versions") {
      return new Response(
        JSON.stringify({
          items: [{ version: "580.178.04" }, { version: "470.256.02" }],
          open_unbuildable: [],
          unreadable: [],
          gpus: [gpu("0000:01:00.0", "closed_only")],
          gpu_unlock_versions: [],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    if (url === "/api/uploads/current/cancel-plan") {
      return new Response(JSON.stringify({}), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/uploads/current") {
      return new Response(JSON.stringify(currentGroup), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/uploads/toolkit-version") {
      return new Response(JSON.stringify({ version: "1.20.3-1", fallback: false }), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/plans") {
      postedPlans.push(JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>);
      return new Response(
        JSON.stringify({ result: "blocked", failures: [], gpu: null }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;

  try {
    const { renderUpdate } = await import("../src/views/update.js");
    const container = domShim().createElement("div");
    body.append(container);
    const app = {
      lang: "en" as const,
      loginError: null,
      signedIn: true,
      login: { logged_in: true, update_blocked: [], setup: { problems: [] }, credentials: "ok", show_reset_help: false },
      refreshLogin: async (): Promise<void> => {},
      addCleanup: (fn: () => void): void => { cleanups.push(fn); },
      sessionEnded: (): void => {},
      render: (): void => {},
    };

    renderUpdate(app as never, container as never);
    await flushMicrotasks();

    // 1. Select 580.178.04 on Update page with GTX 1080.
    const versionSelect = asInteractive(walk(container).find((n) => n.id === "version-select"));
    assert.ok(versionSelect, `${mode}: version-select mounted`);
    versionSelect.value = "580.178.04";
    versionSelect.dispatch("change");

    // 2. Open the Upload dialog.
    const uploadEntryBtn = asInteractive(
      walk(container).find(
        (n) => n.tagName === "BUTTON" && n.textContent === MESSAGES["upload.entry.button"]!.en,
      ),
    );
    assert.ok(uploadEntryBtn, `${mode}: upload entry button mounted`);
    uploadEntryBtn.dispatch("click");
    await flushMicrotasks();

    const dialog = walk(body as unknown as FakeElement).find((n) => n.tagName === "DIALOG");
    assert.ok(dialog, `${mode}: upload dialog opened`);

    // Ensure starting Upload version is 580.178.04.
    if (mode === "manual") {
      const manualInput = asInteractive(walk(dialog).find((n) => n.id === "upload-version-input"));
      assert.ok(manualInput, "manual: upload-version-input mounted");
      manualInput.value = "580.178.04";
      manualInput.dispatch("input");
    } else {
      const radio580 = asInteractive(walk(dialog).find((n) => n.id === "version-580.178.04"));
      assert.ok(radio580, "choose: version-580.178.04 radio mounted");
      radio580.checked = true;
      radio580.dispatch("change");
    }

    // 3. Set ReBAR=1 and NVreg_EnableGpuFirmware=0 while 580.178.04 is active on GTX 1080.
    const rebarSelect = asInteractive(
      walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableResizableBar"),
    );
    const gspSelect = asInteractive(
      walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableGpuFirmware"),
    );
    assert.ok(rebarSelect && gspSelect, `${mode}: upload nvreg selects mounted`);
    assert.equal(gspSelect.disabled, false, `${mode}: GSP enabled for 580.178.04 on GTX 1080`);

    rebarSelect.value = "1";
    rebarSelect.dispatch("change");
    gspSelect.value = "0";
    gspSelect.dispatch("change");

    // 4. Switch the Upload version from 580.178.04 -> 470.256.02.
    if (mode === "manual") {
      const manualInput = asInteractive(walk(dialog).find((n) => n.id === "upload-version-input"));
      assert.ok(manualInput, "manual: upload-version-input still present");
      manualInput.value = "470.256.02";
      manualInput.dispatch("input");
    } else {
      const radio470 = asInteractive(walk(dialog).find((n) => n.id === "version-470.256.02"));
      assert.ok(radio470, "choose: version-470.256.02 radio mounted");
      radio470.checked = true;
      radio470.dispatch("change");
    }

    // 5. Assert GSP control is now disabled and cleared.
    const gspAfter = asInteractive(
      walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableGpuFirmware"),
    );
    assert.ok(gspAfter, `${mode}: upload GSP select present after version switch`);
    assert.equal(gspAfter.disabled, true, `${mode}: GSP must be disabled on 470.256.02`);
    assert.equal(gspAfter.value, "", `${mode}: GSP value must be cleared on 470.256.02`);

    // 6. Submit the upload plan and assert outgoing payload omits NVreg_EnableGpuFirmware.
    const submitBtn = asInteractive(
      walk(dialog).find((n) => n.tagName === "BUTTON" && n.className.includes("btn-primary")),
    );
    assert.ok(submitBtn, `${mode}: upload submit button present`);
    assert.equal(submitBtn.getAttribute("aria-disabled"), "false", `${mode}: submit enabled`);
    submitBtn.dispatch("click");
    await flushMicrotasks();

    assert.equal(postedPlans.length, 1, `${mode}: expected exactly one POST /api/plans`);
    const source = postedPlans[0]?.["source"] as Record<string, unknown>;
    assert.equal(source["kind"], "upload");
    assert.equal(source["version"], "470.256.02");
    assert.deepEqual(
      source["nvreg"],
      { NVreg_EnableResizableBar: 1 },
      `${mode}: outgoing request must omit NVreg_EnableGpuFirmware`,
    );
  } finally {
    for (const fn of cleanups.splice(0)) fn();
    globalThis.fetch = prevFetch;
    cleanup();
  }
}

test("Update view Upload dialog disables, clears, and omits NVreg_EnableGpuFirmware on manual version input switch 580.178.04 to 470.256.02", async () => {
  await assertUploadVersionSwitchClearsGsp("manual");
});

test("Update view Upload dialog disables, clears, and omits NVreg_EnableGpuFirmware on candidate-version radio switch 580.178.04 to 470.256.02", async () => {
  await assertUploadVersionSwitchClearsGsp("choose");
});

test("Update view Upload dialog disables and clears NVreg_EnableGpuFirmware when manual installer version is cleared regardless of 580.178.04 download link", async () => {
  const { body, cleanup } = installInteractiveDom();
  const prevFetch = globalThis.fetch;
  const cleanups: Array<() => void> = [];

  const currentGroup = {
    group_id: "grp-test-nvreg-manual-clear",
    run: {
      sha256: "f".repeat(64),
      size: 100,
      client_name: "NVIDIA-Linux-x86_64-custom.run",
      candidates: [] as string[],
    },
    debs: {},
    toolkit_version: null,
    below_security_floor: false,
    problems: [],
  };

  globalThis.fetch = (async (input: string | URL | Request): Promise<Response> => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url === "/api/versions") {
      return new Response(
        JSON.stringify({
          items: [{ version: "580.178.04" }, { version: "470.256.02" }],
          open_unbuildable: [],
          unreadable: [],
          gpus: [gpu("0000:01:00.0", "closed_only")],
          gpu_unlock_versions: [],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    if (url === "/api/uploads/current/cancel-plan") {
      return new Response(JSON.stringify({}), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/uploads/current") {
      return new Response(JSON.stringify(currentGroup), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/uploads/toolkit-version") {
      return new Response(JSON.stringify({ version: "1.20.3-1", fallback: false }), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;

  try {
    const { renderUpdate } = await import("../src/views/update.js");
    const container = domShim().createElement("div");
    body.append(container);
    const app = {
      lang: "en" as const,
      loginError: null,
      signedIn: true,
      login: { logged_in: true, update_blocked: [], setup: { problems: [] }, credentials: "ok", show_reset_help: false },
      refreshLogin: async (): Promise<void> => {},
      addCleanup: (fn: () => void): void => { cleanups.push(fn); },
      sessionEnded: (): void => {},
      render: (): void => {},
    };

    renderUpdate(app as never, container as never);
    await flushMicrotasks();

    const uploadEntryBtn = asInteractive(
      walk(container).find(
        (n) => n.tagName === "BUTTON" && n.textContent === MESSAGES["upload.entry.button"]!.en,
      ),
    );
    assert.ok(uploadEntryBtn, "upload entry button mounted");
    uploadEntryBtn.dispatch("click");
    await flushMicrotasks();

    const dialog = walk(body as unknown as FakeElement).find((n) => n.tagName === "DIALOG");
    assert.ok(dialog, "upload dialog opened");

    const getManualInput = () => asInteractive(walk(dialog).find((n) => n.id === "upload-version-input"));
    const getLinkSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-link-version"));
    const getGspSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableGpuFirmware"));
    const getRebarSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableResizableBar"));

    assert.ok(getManualInput(), "upload-version-input mounted");
    assert.ok(getLinkSelect(), "upload-link-version mounted while toolkit files are pending");

    // 1. Enter 470.256.02 as manual installer version, then pick 580.178.04 in download selector.
    getManualInput().value = "470.256.02";
    getManualInput().dispatch("input");
    getLinkSelect().value = "580.178.04";
    getLinkSelect().dispatch("change");
    assert.equal(getGspSelect().disabled, true, "GSP disabled for 470.256.02 manual version");
    assert.equal(getGspSelect().value, "", "GSP cleared for 470.256.02 manual version");

    // 2. Clear the entire manual installer version field while download link remains 580.178.04.
    getManualInput().value = "";
    getManualInput().dispatch("input");
    assert.equal(getGspSelect().disabled, true, "GSP must stay disabled when manual version is cleared");
    assert.equal(getGspSelect().value, "", "GSP must stay cleared when manual version is cleared");

    // 3. Enter 580.178.04, select ReBAR=1 and GSP=0, then clear manual version field -> GSP disabled & cleared.
    getManualInput().value = "580.178.04";
    getManualInput().dispatch("input");
    assert.equal(getGspSelect().disabled, false, "GSP enabled for 580.178.04 manual version");
    getRebarSelect().value = "1";
    getRebarSelect().dispatch("change");
    getGspSelect().value = "0";
    getGspSelect().dispatch("change");

    getManualInput().value = "";
    getManualInput().dispatch("input");
    assert.equal(getGspSelect().disabled, true, "GSP must be disabled after clearing 580.178.04 manual version");
    assert.equal(getGspSelect().value, "", "GSP value 0 must be cleared after clearing 580.178.04 manual version");
    assert.equal(getRebarSelect().value, "1", "non-GSP nvreg parameter must be preserved");

    // 4. Re-entering 580.178.04 confirms prior GSP=0 was purged (starts at ""), and partial invalid input disables & clears again.
    getManualInput().value = "580.178.04";
    getManualInput().dispatch("input");
    assert.equal(getGspSelect().disabled, false, "GSP re-enabled for 580.178.04");
    assert.equal(getGspSelect().value, "", "purged GSP selection must not resurrect on re-entering 580.178.04");

    getGspSelect().value = "0";
    getGspSelect().dispatch("change");
    getManualInput().value = "580";
    getManualInput().dispatch("input");
    assert.equal(getGspSelect().disabled, true, "GSP must be disabled for incomplete/invalid manual version");
    assert.equal(getGspSelect().value, "", "GSP must be cleared for incomplete/invalid manual version");

    // Leave module-level uploadManualVersion clean for subsequent tests.
    getManualInput().value = "";
    getManualInput().dispatch("input");
  } finally {
    for (const fn of cleanups.splice(0)) fn();
    globalThis.fetch = prevFetch;
    cleanup();
  }
});

test("Update view Upload dialog disables and clears NVreg_EnableGpuFirmware when installer has multiple unselected candidates regardless of 580.178.04 download link", async () => {
  const { body, cleanup } = installInteractiveDom();
  const prevFetch = globalThis.fetch;
  const cleanups: Array<() => void> = [];

  const currentGroup = {
    group_id: "grp-test-nvreg-multi-unselected",
    run: {
      sha256: "9".repeat(64),
      size: 100,
      client_name: "NVIDIA-Linux-x86_64-multi.run",
      candidates: ["580.178.04", "470.256.02"],
    },
    debs: {},
    toolkit_version: null,
    below_security_floor: false,
    problems: [],
  };

  let resolveCurrentUpload: ((res: Response) => void) | null = null;

  globalThis.fetch = (async (input: string | URL | Request): Promise<Response> => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url === "/api/versions") {
      return new Response(
        JSON.stringify({
          items: [{ version: "580.178.04" }, { version: "470.256.02" }],
          open_unbuildable: [],
          unreadable: [],
          gpus: [gpu("0000:01:00.0", "closed_only")],
          gpu_unlock_versions: [],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    if (url === "/api/uploads/current/cancel-plan") {
      return new Response(JSON.stringify({}), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    if (url === "/api/uploads/current") {
      return new Promise<Response>((resolve) => {
        resolveCurrentUpload = resolve;
      });
    }
    if (url === "/api/uploads/toolkit-version") {
      return new Response(JSON.stringify({ version: "1.20.3-1", fallback: false }), { status: 200, headers: { "Content-Type": "application/json" } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;

  try {
    const { renderUpdate } = await import("../src/views/update.js");
    const container = domShim().createElement("div");
    body.append(container);
    const app = {
      lang: "en" as const,
      loginError: null,
      signedIn: true,
      login: { logged_in: true, update_blocked: [], setup: { problems: [] }, credentials: "ok", show_reset_help: false },
      refreshLogin: async (): Promise<void> => {},
      addCleanup: (fn: () => void): void => { cleanups.push(fn); },
      sessionEnded: (): void => {},
      render: (): void => {},
    };

    renderUpdate(app as never, container as never);
    await flushMicrotasks();

    // Select 580.178.04 on Update page so the upload dialog opens with 580.178.04 as the download link.
    const versionSelect = asInteractive(walk(container).find((n) => n.id === "version-select"));
    assert.ok(versionSelect, "version-select mounted");
    versionSelect.value = "580.178.04";
    versionSelect.dispatch("change");

    const uploadEntryBtn = asInteractive(
      walk(container).find(
        (n) => n.tagName === "BUTTON" && n.textContent === MESSAGES["upload.entry.button"]!.en,
      ),
    );
    assert.ok(uploadEntryBtn, "upload entry button mounted");
    uploadEntryBtn.dispatch("click");
    await flushMicrotasks();

    const dialog = walk(body as unknown as FakeElement).find((n) => n.tagName === "DIALOG");
    assert.ok(dialog, "upload dialog opened");

    const getLinkSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-link-version"));
    const getGspSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableGpuFirmware"));
    const getRebarSelect = () => asInteractive(walk(dialog).find((n) => n.id === "upload-nvreg-NVreg_EnableResizableBar"));

    // Pre-select ReBAR=1 and GSP=0 while no installer has loaded yet and download link is 580.178.04.
    assert.equal(getGspSelect().disabled, false, "GSP enabled before an installer is loaded");
    getRebarSelect().value = "1";
    getRebarSelect().dispatch("change");
    getGspSelect().value = "0";
    getGspSelect().dispatch("change");

    // Resolve /api/uploads/current with a .run that has multiple unselected candidates.
    assert.ok(resolveCurrentUpload, "/api/uploads/current request issued");
    (resolveCurrentUpload as (res: Response) => void)(
      new Response(JSON.stringify(currentGroup), { status: 200, headers: { "Content-Type": "application/json" } }),
    );
    await flushMicrotasks();

    const radio580 = asInteractive(walk(dialog).find((n) => n.id === "version-580.178.04"));
    const radio470 = asInteractive(walk(dialog).find((n) => n.id === "version-470.256.02"));
    assert.ok(radio580 && radio470, "both candidate radios mounted");
    assert.equal(radio580.checked, false, "580 candidate starts unselected");
    assert.equal(radio470.checked, false, "470 candidate starts unselected");
    assert.equal(getLinkSelect().value, "580.178.04", "download link remains 580.178.04");

    assert.equal(getGspSelect().disabled, true, "GSP must be disabled when multiple candidates are unselected");
    assert.equal(getGspSelect().value, "", "pre-selected GSP=0 must be cleared when multiple candidates are unselected");
    assert.equal(getRebarSelect().value, "1", "non-GSP nvreg parameter must be preserved");

    // Changing download selector back to 580.178.04 must still keep GSP disabled and cleared.
    getLinkSelect().value = "";
    getLinkSelect().dispatch("change");
    getLinkSelect().value = "580.178.04";
    getLinkSelect().dispatch("change");
    assert.equal(getGspSelect().disabled, true, "GSP must stay disabled when download selector changes to 580.178.04");
    assert.equal(getGspSelect().value, "", "GSP must stay cleared when download selector changes to 580.178.04");

    // Explicitly confirming the 580.178.04 radio re-enables GSP with a cleared value.
    radio580.checked = true;
    radio580.dispatch("change");
    assert.equal(getGspSelect().disabled, false, "GSP enabled after confirming 580.178.04 candidate");
    assert.equal(getGspSelect().value, "", "GSP remains cleared until explicitly re-selected");
  } finally {
    for (const fn of cleanups.splice(0)) fn();
    globalThis.fetch = prevFetch;
    cleanup();
  }
});
