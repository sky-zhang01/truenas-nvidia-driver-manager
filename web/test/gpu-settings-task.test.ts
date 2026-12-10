import { test } from "node:test";
import assert from "node:assert/strict";
import { taskGpuSettingsText } from "../src/gpu-settings.js";
import { expandText } from "../src/dom.js";
import { logParams } from "../src/views/tasks.js";
import type { GpuSettingsRecord, ReplaceRecord, TaskDetail } from "../src/api.js";

type Detail = Pick<TaskDetail, "gpu_settings" | "replace" | "nvidia_smi_gpus">;
const bus = "00000000:01:00.0";
function detail(): Detail {
  return {
    gpu_settings: {
      snapshot: [{ pci_bus_id: bus, persistence_mode: true, power_limit: "250", default_power_limit: "450" }],
      snapshot_error: null, skipped_reason: null,
      restore: [{ pci_bus_id: bus, persistence_mode: { status: "restored" }, power_limit: { status: "not_needed" } }],
    },
    replace: [{ pass: "update", unloaded: ["nvidia"], reloaded: [] }],
    nvidia_smi_gpus: { value: [{ name: "Post-check card", pci_address: bus }] },
  };
}

function correction(exit: unknown): NonNullable<ReplaceRecord["module_correction"]> {
  return {
    trigger: "version_mismatch", expected: "580.178.04", version_before: { value: "580.173.02" },
    version_after: null, modules_before: ["nvidia"], reloaded: [], stop_reason: null,
    unloads: [{ module: "nvidia", exit, reason: null }],
  };
}

test("no confirmed module unload suppresses all settings messages", () => {
  const task = detail();
  task.replace[0].unloaded = [];
  const state = task.gpu_settings as GpuSettingsRecord;
  for (const [snapshot_error, skipped_reason] of [[null, null], ["command_failed", null], [null, "driver_not_confirmed"]]) {
    state.snapshot_error = snapshot_error!;
    state.skipped_reason = skipped_reason!;
    assert.equal(taskGpuSettingsText(task, "en"), null);
  }
  task.replace = [];
  assert.equal(taskGpuSettingsText(task, "en"), null);
});

test("only a successful correction unload is evidence that settings may have reset", () => {
  const task = detail();
  task.replace[0].unloaded = [];
  for (const exit of [{ code: 1 }, { signal: 9 }, { timed_out: true }, null]) {
    task.replace[0].module_correction = correction(exit);
    assert.equal(taskGpuSettingsText(task, "en"), null);
  }
  task.replace[0].module_correction = correction({ code: 0 });
  assert.match(taskGpuSettingsText(task, "en")!, /Post-check card \(0000:01:00.0\)/);
});

test("a correction wait that confirms removal counts even after a nonzero rmmod exit", () => {
  const task = detail();
  task.replace[0].unloaded = [];
  task.replace[0].module_correction = {
    ...correction({ code: 1 }), waits: [{ module: "nvidia", waited_ms: 200, retries: 1, result: "unloaded" }],
  };
  assert.match(taskGpuSettingsText(task, "en")!, /restored/);
});

test("post-check names precede home names and unreadable diagnostics use the existing home snapshot", () => {
  const task = detail();
  const home = { value: { devices: [{ name: "Home card", address: "0000:01:00.0", device: "2684", passthrough: false }] } };
  assert.match(taskGpuSettingsText(task, "en", home)!, /Post-check card/);
  task.nvidia_smi_gpus = { unknown: { key: "reason.io_error", params: {} } };
  assert.match(taskGpuSettingsText(task, "zh", home)!, /Home card（0000:01:00.0）/);
  assert.equal(taskGpuSettingsText(task, "en"), "GPU settings: persistence mode on 0000:01:00.0 restored.");
});

test("unreadable initial values and an empty no-device snapshot need no settings notice", () => {
  const task = detail();
  task.gpu_settings = {
    snapshot: [{ pci_bus_id: bus, persistence_mode: null, power_limit: null, default_power_limit: null }],
    snapshot_error: null, skipped_reason: null,
    restore: [{ pci_bus_id: bus, persistence_mode: { status: "not_needed" }, power_limit: { status: "not_needed" } }],
  };
  assert.equal(taskGpuSettingsText(task, "zh"), null);
  task.gpu_settings.snapshot = [];
  task.gpu_settings.restore = [];
  assert.equal(taskGpuSettingsText(task, "en"), null);
});

test("the failed snapshot log reports the actual failure without claiming a saved snapshot", () => {
  const params = logParams("log.gpu_settings_snapshot_failed", { snapshot_error: "command_failed" });
  assert.equal(expandText("log.gpu_settings_snapshot_failed", params, "en"), "GPU settings could not be read before the update: command failed.");
  assert.equal(expandText("log.gpu_settings_snapshot_failed", params, "zh"), "更新前未能读取显卡设置：命令执行失败。");
});
