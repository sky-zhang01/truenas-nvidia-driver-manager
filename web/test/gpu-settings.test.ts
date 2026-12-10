import { test } from "node:test";
import assert from "node:assert/strict";
import { gpuSettingsText } from "../src/gpu-settings.js";
import type { GpuSettingsRecord, GpuSettingResult } from "../src/api.js";

const bus = "00000000:01:00.0";
const result = (status: GpuSettingResult["status"], reason?: string): GpuSettingResult => ({ status, reason });
function record(persistence: GpuSettingResult, power: GpuSettingResult): GpuSettingsRecord {
  return {
    snapshot: [{ pci_bus_id: bus, persistence_mode: true, power_limit: 65, default_power_limit: 70 }],
    snapshot_error: null, skipped_reason: null,
    restore: [{ pci_bus_id: bus, persistence_mode: persistence, power_limit: power }],
  };
}

test("restored settings name the item, GPU and user's wattage in both languages", () => {
  const state = record(result("restored"), result("restored"));
  assert.equal(gpuSettingsText(state, "en"), "GPU settings: persistence mode on 0000:01:00.0 restored; power limit of 65 W on 0000:01:00.0 restored.");
  assert.equal(gpuSettingsText(state, "zh"), "显卡设置：0000:01:00.0的持久模式已恢复；0000:01:00.0的功耗上限（65 W）已恢复。");
});

test("default settings and settings that already matched do not add a notice", () => {
  for (const status of ["not_needed", "already_matched"] as const) {
    assert.equal(gpuSettingsText(record(result(status), result(status)), "en"), null);
  }
  assert.equal(gpuSettingsText(undefined, "zh"), null);
  assert.equal(gpuSettingsText(null, "en"), null);
});

test("failure is informational and identifies the unreadable item without inventing wattage", () => {
  const state = record(result("could_not_restore", "value_unreadable"), result("could_not_restore", "value_out_of_range"));
  assert.equal(gpuSettingsText(state, "en"), "GPU settings: persistence mode on 0000:01:00.0 could not be restored (value could not be read); power limit of 65 W on 0000:01:00.0 could not be restored (outside the driver's allowed range).");
  state.snapshot[0].power_limit = null;
  assert.match(gpuSettingsText(state, "zh")!, /无法读取|超出驱动允许范围/);
  assert.equal(gpuSettingsText(state, "en")!.includes("null W"), false);
});

test("failed final driver checks report settings skipped and default-only tasks remain silent", () => {
  const state = record(result("not_needed"), result("not_needed"));
  state.skipped_reason = "driver_not_confirmed";
  assert.equal(gpuSettingsText(state, "en"), "GPU settings were not restored because the driver was not confirmed working.");
  state.snapshot[0].persistence_mode = false;
  state.snapshot[0].power_limit = "70";
  assert.equal(gpuSettingsText(state, "en"), null);
});

test("missing GPU and unknown failures remain localized", () => {
  const state = record(result("could_not_restore", "gpu_not_found"), result("could_not_restore", "unexpected"));
  assert.match(gpuSettingsText(state, "en")!, /GPU not found after reload/);
  assert.match(gpuSettingsText(state, "zh")!, /重新加载后未找到显卡/);
  assert.equal(gpuSettingsText(state, "zh")!.includes("unexpected"), false);
});

test("snapshot failures and known setting failure classes have translated copy", () => {
  const state = record(result("not_needed"), result("not_needed"));
  state.snapshot_error = "command_failed";
  assert.equal(gpuSettingsText(state, "en"), "GPU settings could not be saved before reload (command failed).");
  state.snapshot_error = null;
  for (const reason of ["command_failed", "readback_mismatch", "snapshot_failed", "driver_not_confirmed"]) {
    state.restore[0].persistence_mode = result("could_not_restore", reason);
    const zh = gpuSettingsText(state, "zh")!;
    assert.equal(zh.includes(reason), false);
    assert.equal(zh.includes("原因未知"), false);
  }
});

test("the owner-approved GPU naming and persistence wording is preserved", () => {
  const state = record(result("restored"), result("restored"));
  state.snapshot[0].power_limit = "250";
  assert.equal(gpuSettingsText(state, "zh", [{ name: "RTX 4090", pci_address: "0000:01:00.0" }]),
    "显卡设置：RTX 4090（0000:01:00.0）的持久模式已恢复；RTX 4090（0000:01:00.0）的功耗上限（250 W）已恢复。");
});

test("GPU address display removes only zero extension and keeps distinct wider domains", () => {
  const state = record(result("restored"), result("not_needed"));
  for (const [stored, displayed] of [
    ["00000001:01:00.0", "0001:01:00.0"],
    ["00010000:01:00.0", "00010000:01:00.0"],
    ["ffffffff:01:00.0", "ffffffff:01:00.0"],
  ]) {
    state.snapshot[0].pci_bus_id = stored!;
    state.restore[0].pci_bus_id = stored!;
    assert.equal(gpuSettingsText(state, "en", [{ name: "Other card", pci_address: "0000:01:00.0" }]),
      `GPU settings: persistence mode on ${displayed} restored.`);
  }
});
