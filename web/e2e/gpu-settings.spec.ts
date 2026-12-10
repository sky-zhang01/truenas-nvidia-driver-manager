import { test, expect, type Page } from "./local-test.js";
import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { setScenario, signIn } from "./helpers.js";

const TASK = "20260921T141320Z-3f9a0c12";
const SHOTS = resolve(process.env["NVM_COPY_DIR"] ?? "test-results/gpu-settings");
const bus = "00000000:01:00.0";
const snapshot = [{ pci_bus_id: bus, persistence_mode: true, power_limit: "250", default_power_limit: "450" }];
type State = "restored" | "failed" | "matched" | "driver_failed" | "busy" | "snapshot_failed" | "no_unload_read_failed" | "interrupted";

function settings(state: State) {
  const status = state === "restored" ? "restored" : state === "failed" ? "could_not_restore" : "already_matched";
  return {
    snapshot, snapshot_error: state.endsWith("read_failed") || state === "snapshot_failed" ? "command_failed" : null,
    skipped_reason: state === "driver_failed" || state === "busy" || state === "interrupted" ? "driver_not_confirmed" : null,
    restore: state === "interrupted" ? [] : [{ pci_bus_id: bus, persistence_mode: { status, reason: "command_failed" }, power_limit: { status, reason: "value_out_of_range" } }],
  };
}

function taskFields(state: State) {
  const beforeUnload = state === "busy" || state === "no_unload_read_failed";
  const failed = state === "busy" || state === "driver_failed";
  const patch: Record<string, unknown> = {
    replace: [{ pass: "update", unloaded: beforeUnload ? [] : ["nvidia_drm", "nvidia_modeset", "nvidia"], reloaded: [] }],
    gpu_settings: settings(state), recovery_material_kept: false,
  };
  if (failed) Object.assign(patch, {
    status: "FAILED", version_change: false, phase: state === "busy" ? "unload" : "write",
    checks: [], nvidia_smi_gpus: null, loaded_version_end: state === "busy" ? { value: "580.173.02" } : null,
    log: { lines: [{ t: 1790000060000, key: "log.finished", p: { status: "FAILED" } }], next: 1, reset: true },
    error: { code: state === "busy" ? "GPU_IN_USE" : "WRITE_FAILED", params: { occupancy: "busy" }, command: null, exit: null, raw: null },
    notice: state === "busy" ? { key: "notice.gpu_in_use", variant: "task", params: {} }
      : { key: "code.explanation", params: { code: "WRITE_FAILED" } },
  });
  if (state === "busy") patch["gpu_users"] = {
    users: [{ id: "docker:worker", name: "gpu-worker", type: "docker", usage: "in_use" }], errors: [],
  };
  if (state === "interrupted") Object.assign(patch, {
    status: "INTERRUPTED", phase: "write", version_change: false, recovery_material_kept: true,
    finished_at: null, interrupt_discovered_at: 1790000060000, checks: [], error: null,
    loaded_version_end: null, nvidia_smi_gpus: null,
    // The real task API has no notice for INTERRUPTED; do not inherit the successful fixture notice.
    notice: null, log: { lines: [], next: 0, reset: true },
  });
  return patch;
}

async function openTask(page: Page, language: string, state: State): Promise<void> {
  await page.route(`**/api/tasks/${TASK}*`, async (route) => {
    const response = await route.fetch();
    const detail = await response.json();
    // Keep the real success notice and GPU diagnostic from the fake host's completed task.
    await route.fulfill({ json: { ...detail, ...taskFields(state) } });
  });
  await page.goto("/");
  await signIn(page);
  await page.locator("#lang-control").selectOption(language);
  await page.locator("#theme-control").selectOption("focused-light");
  await page.goto(`/#/tasks/${TASK}`);
}

async function capture(page: Page, name: string, fullPage: boolean): Promise<void> {
  mkdirSync(SHOTS, { recursive: true });
  await page.locator(".task-notice").scrollIntoViewIfNeeded();
  await page.screenshot({ path: resolve(SHOTS, `${name}.png`), fullPage });
}

for (const language of ["en", "zh"]) {
  test(`task settings restoration follows the result and names the GPU in ${language}`, async ({ page, request }) => {
    await setScenario(request, "readme_landing");
    await page.setViewportSize({ width: 1280, height: 1000 });
    await openTask(page, language, "restored");
    const line = page.locator(".task-gpu-settings");
    await expect(line).toHaveCount(1);
    await expect(line).toContainText(language === "en" ? "NVIDIA GeForce RTX 4090 (0000:01:00.0)" : "NVIDIA GeForce RTX 4090（0000:01:00.0）");
    await expect(line).not.toContainText(bus);
    await expect(line).toContainText("250 W");
    await expect(line).toContainText(language === "en" ? "persistence mode" : "持久模式");
    await expect(page.locator(".task-notice .notice-title").first()).toHaveText(language === "en" ? "Update complete" : "更新完成");
    expect(await line.evaluate((node) => Boolean(node.previousElementSibling?.classList.contains("notice")))).toBe(true);
    await capture(page, `task-settings-restored-${language}`, true);
  });

  test(`settings failures keep the result notice and fit mobile in ${language}`, async ({ page, request }) => {
    await setScenario(request, "readme_landing");
    await page.setViewportSize({ width: 390, height: 844 });
    await openTask(page, language, "failed");
    const line = page.locator(".task-gpu-settings");
    await expect(line).toHaveCount(1);
    await expect(line).toContainText(language === "en" ? "command failed" : "命令执行失败");
    await expect(line).toContainText(language === "en" ? "outside the driver's allowed range" : "超出驱动允许范围");
    await expect(line).toContainText("250 W");
    await expect(page.locator(".task-notice .notice-title").first()).toHaveText(language === "en" ? "Update complete" : "更新完成");
    expect(await line.evaluate((node) => Boolean(node.previousElementSibling?.classList.contains("notice")))).toBe(true);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
    await capture(page, `task-settings-failed-${language}`, false);
  });
}

test("settings that already matched add no task notice", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await openTask(page, "en", "matched");
  await expect(page.locator(".task-state")).toContainText("Succeeded");
  await expect(page.locator(".task-gpu-settings")).toHaveCount(0);
});

test("a driver failure after unloading uses a reason that does not claim a check ran", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await openTask(page, "en", "driver_failed");
  await expect(page.locator(".task-state")).toContainText("Failed");
  await expect(page.locator(".task-gpu-settings")).toHaveText("GPU settings were not restored because the driver was not confirmed working.");
});

test("GPU-in-use before unloading keeps settings copy absent", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await page.setViewportSize({ width: 1280, height: 1000 });
  await openTask(page, "zh", "busy");
  await expect(page.locator(".task-state")).toContainText("失败");
  await expect(page.locator(".task-notice .notice-title")).toHaveText("更新已停止：显卡正被使用");
  await expect(page.locator(".task-gpu-settings")).toHaveCount(0);
  await expect(page.locator(".log-tail")).toContainText("任务结束：失败");
  await capture(page, "task-settings-gpu-in-use-zh", true);
});

test("a snapshot read failure before any unload stays out of the task result", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await openTask(page, "en", "no_unload_read_failed");
  await expect(page.locator(".task-notice .notice-title")).toHaveText("Update complete");
  await expect(page.locator(".task-gpu-settings")).toHaveCount(0);
});

test("a snapshot read failure is still reported once modules were unloaded", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await openTask(page, "en", "snapshot_failed");
  await expect(page.locator(".task-gpu-settings")).toHaveText("GPU settings could not be saved before reload (command failed).");
});

test("an interrupted task reports skipped settings without claiming a driver check ran", async ({ page, request }) => {
  await setScenario(request, "readme_landing");
  await openTask(page, "en", "interrupted");
  await expect(page.locator(".task-state")).toContainText("Interrupted");
  await expect(page.locator(".task-notice .notice")).toHaveCount(0);
  await expect(page.locator(".task-gpu-settings")).toHaveText("GPU settings were not restored because the driver was not confirmed working.");
  await expect(page.locator(".task-terminal")).not.toContainText("Post-update check readings");
});
