// Uploads use XMLHttpRequest because it reports upload progress. API failures preserve error, params
// and optional raw output.

export interface ReasonField {
  key: string;
  params?: Record<string, unknown>;
}

export type Modules = "closed_only" | "open_only" | "either";

export type Reading<T> =
  | { value: T }
  | { not_loaded: true }
  | { unknown: ReasonField };

export interface UpdateBlocked {
  key: string;
  reason?: ReasonField;
}

export interface SetupProblem {
  key: string;
  params?: Record<string, unknown>;
  raw?: string;
}

export type CredentialsState =
  | "ok"
  | "username_invalid"
  | "setup_required"
  | { unreadable: string }
  | { unsaved: string };

export interface LoginInfo {
  logged_in: boolean;
  update_blocked?: UpdateBlocked[];
  setup: { problems: SetupProblem[]; username?: string; valid_hours?: number };
  credentials: CredentialsState;
  show_reset_help: boolean;
  // Show SSH sign-in only when the server explicitly reports ssh_enabled === true.
  ssh_enabled?: boolean;
}

export interface GpuReading {
  address: string;
  device: string;
  name?: string;
  modules: Modules;
  // Present only for a GPU the unlock supports.
  gpu_unlock?: "stable" | "experimental";
  last_branch?: number;
  first_branch?: number;
  usable_from_branch?: number;
  too_new: string[];
  too_old: string[];
}

export interface Unreadable {
  object: string;
  reason: ReasonField;
  raw?: string;
}

export interface VersionsResponse {
  items: { version: string }[];
  open_unbuildable: string[];
  unreadable: Unreadable[];
  gpus: GpuReading[];
  // Releases the server can unlock. Absent on an older response, which leaves the choice to the GPU.
  gpu_unlock_versions?: string[];
}

export interface HomeLink {
  exists: boolean;
  target?: string;
  points_to_canonical?: boolean;
  unknown?: ReasonField;
}

export interface OriginalSaved {
  saved: boolean;
  version?: string;
  saved_at?: number;
  unknown?: ReasonField;
}

export interface ActiveTask {
  task_id: string;
  status: string;
  state_read_error?: string;
}

export interface HomeGpuDevice {
  address: string;
  device: string;
  passthrough: boolean;
  name?: string;
}

export type HomeGpus =
  | { value: { devices: HomeGpuDevice[] }; unknown?: undefined }
  | { unknown: ReasonField; value?: undefined };

export interface HomeTaskRecord {
  task_id: string;
  status: string;
  phase: string | null;
  created_at: number | null;
  finished_at: number | null;
  interrupt_discovered_at: number | null;
  source: PlanDialogSource | null;
  version: string | null;
  gpu_unlock?: boolean;
}

export interface GpuUnlockCard {
  address: string;
  result: "not_cold" | "unlocked" | "next_boot" | "not_unlocked";
  line?: string;
}

// null when the merged image carries no unlock rule.
export type HomeGpuUnlock =
  | { value: { cards: GpuUnlockCard[]; reloaded_after_boot: boolean }; unknown?: undefined }
  | { unknown: ReasonField; value?: undefined }
  | null;

export interface NvregParams {
  NVreg_EnableResizableBar?: 0 | 1;
  NVreg_DynamicPowerManagement?: 0 | 1 | 2 | 3;
  NVreg_EnableStreamMemOPs?: 0 | 1;
  NVreg_EnableGpuFirmware?: 0 | 1;
}

export interface HomeNvregItem {
  name: string;
  configured: number;
  active: Reading<number>;
  matched: boolean;
}

export type HomeNvreg =
  | { value: { items: HomeNvregItem[] }; unknown?: undefined }
  | { unknown: ReasonField; value?: undefined }
  | null;

export interface NvregCheckItem {
  name: string;
  expected: number;
  observed: Reading<number>;
  ok: boolean;
}

export interface NvregCheckRecord {
  items: NvregCheckItem[];
  ok: boolean;
}

export interface HomeResponse {
  loaded_version: Reading<string>;
  canonical: { version: Reading<string>; sha256: Reading<string> };
  truenas_version: Reading<string>;
  kernel: Reading<string>;
  link: HomeLink;
  original_saved: OriginalSaved;
  gpus: HomeGpus;
  gpu_unlock?: HomeGpuUnlock;
  nvreg?: HomeNvreg;
  latest_task: HomeTaskRecord | { unknown: ReasonField } | null;
  interrupted: HomeTaskRecord | null;
  active_task: ActiveTask | { unknown: ReasonField } | null;
  update_blocked: UpdateBlocked[];
}

export interface GroupProblem {
  key: string;
  params?: Record<string, unknown>;
}

export interface GroupSummary {
  group_id: string;
  run: { sha256: string; fingerprint: string; candidates: string[] } | null;
  debs: Record<string, { version: string }>;
  missing: string[];
  toolkit_version: string | null;
  below_security_floor: boolean;
  problems: GroupProblem[];
}

export interface UploadFileInfo {
  kind: "run" | "deb";
  client_name: string;
  sha256: string;
  size: number;
  package?: string;
  version?: string;
  candidates?: string[];
}

export interface UploadFileResponse {
  file: UploadFileInfo;
  group: GroupSummary;
}

export type PlanSource =
  | { kind: "official"; version: string; gpus: string[]; gpu_unlock?: boolean; nvreg?: NvregParams }
  | { kind: "upload"; group_id: string; version: string; gpus: string[]; gpu_unlock?: boolean; nvreg?: NvregParams }
  | { kind: "local"; row_id: string };

export interface PlanDialogSource {
  kind: "official" | "upload" | "local";
  fingerprint?: string;
  sha256?: string;
  row_kind?: string;
}

export interface PlanDialog {
  source: PlanDialogSource;
  version: string;
  kernel: string;
  truenas_version: string;
  original: { saved: boolean; version?: string; saved_at?: number } | { unknown: ReasonField };
  save_available: boolean;
  confirmation: {
    original: "saved" | "save_available" | "unavailable";
    buttons: { button: "save" | "skip" | "start"; enabled: boolean }[];
    how: ReasonField;
    warnings: ReasonField[];
  };
}

export interface PrecheckFailure {
  item: string;
  object?: string;
  reason?: ReasonField;
  target?: string;
  row_kind?: string;
  target_kernel?: string;
  current_kernel?: string;
}

export interface GpuBlock {
  checked_at?: number;
  state: "busy" | "unreadable";

  read_reason?: ReasonField;
  users: ObjectEntry[];
  errors: CategoryError[];
}

export interface ObjectEntry {
  id?: string;
  name: string;
  type: "docker" | "incus";
  usage?: "in_use" | "requested" | "unknown";
}

export interface GpuSnapshot {
  checked_at?: number;
  state: "busy" | "idle" | "unreadable";
  users: ObjectEntry[];
  errors: CategoryError[];
  read_reason?: ReasonField;
}

export interface CategoryError {
  type: "docker" | "incus";
  reason: ReasonField;
  raw?: string;
}

export interface UncomputableItem {
  object: string;
  reason: ReasonField;
}

export interface PlanReady {
  result: "ready";
  plan_id: string;
  dialog: PlanDialog;
}

export interface PlanBlocked {
  result: "blocked";
  failures: PrecheckFailure[];
  gpu: GpuBlock | null;
}

export interface PlanUncomputable {
  result: "uncomputable";
  items: UncomputableItem[];
}

export type PlanResponse = PlanReady | PlanBlocked | PlanUncomputable;

export interface DriverRow {
  id: string;
  kind: "official" | "upload" | "original" | null;
  version: string | null;
  fingerprint: string | null;
  created_at: number | null;
  size: number | null;
  target_kernel: string | null;
  gpu_unlock_targets: string[] | null;
  nvreg?: NvregParams | null;
  status: "in_use" | "available" | "kernel_mismatch" | "UNKNOWN";
  keep: boolean | null;
  can_update: boolean;
  delete_blocked: "in_use" | "kept" | "unknown" | null;
}

export interface DeleteUnavailable {
  key: string;
  reason?: ReasonField;
}

export interface DriversResponse {
  rows: DriverRow[];
  kernel: string;
  delete_unavailable: DeleteUnavailable | null;
}

export interface TaskListItem {
  task_id: string;
  status: string;
  phase: string | null;
  source: PlanDialogSource | null;
  version: string | null;
  created_at: number | null;
  finished_at: number | null;
  interrupt_discovered_at: number | null;
  state_read_error?: string;
}

export interface UnitQuery {
  reason: ReasonField;
}

export interface TasksResponse {
  tasks: TaskListItem[];
  active_task: ActiveTask | { unknown: ReasonField } | null;
  unit_query: UnitQuery | null;
  state_dir: UnitQuery | null;
}

export interface LogLine {
  t: number;
  key: string;
  p: Record<string, unknown>;
}

export interface LogTail {
  lines: LogLine[];
  next: number;
  reset: boolean;
}

export interface Notice {
  key: string;
  variant?: string;
  params?: Record<string, unknown>;
  // The unlock sentence of a successful update with the unlock.
  unlock?: string;
}

export interface TaskError {
  code: string;
  params: Record<string, unknown>;
  command: string[] | null;
  exit: unknown;
  raw: string | null;
}

export interface ClockRange {
  min: number;
  max: number;
}

export interface GpuPolicyEntry {
  persistence_mode?: boolean;
  power_limit_watts?: string;
  gpu_locked_clocks_mhz?: ClockRange;
  memory_locked_clocks_mhz?: ClockRange;
}

export interface GpuPolicyFile {
  gpus: Record<string, GpuPolicyEntry>;
}

export type PolicyActionStatus =
  | "applied"
  | "reset"
  | "already_matched"
  | "could_not_apply"
  | "not_needed";

export interface PolicyControlResult {
  status: PolicyActionStatus;
  reason?: string | null;
}

export interface GpuPolicyApplyResult {
  pci_bus_id: string;
  persistence_mode: PolicyControlResult;
  power_limit: PolicyControlResult;
  gpu_locked_clocks: PolicyControlResult;
  memory_locked_clocks: PolicyControlResult;
}

export interface LiveGpuCapabilities {
  pci_bus_id: string;
  name: string;
  compute_cap: string | null;
  persistence_mode: boolean | null;
  power_limit_watts: string | null;
  default_power_limit_watts: string | null;
  min_power_limit_watts: string | null;
  max_power_limit_watts: string | null;
  current_graphics_clock_mhz: number | null;
  max_graphics_clock_mhz: number | null;
  current_memory_clock_mhz: number | null;
  max_memory_clock_mhz: number | null;
  gpu_clocks_supported: boolean | null;
  memory_clocks_supported: boolean | null;
}

export type LiveGpuReading =
  | { value: LiveGpuCapabilities[]; unknown?: undefined }
  | { unknown: ReasonField; value?: undefined };

export interface GpuPolicyResponse {
  policy: GpuPolicyFile | null;
  policy_error: ReasonField | null;
  live: LiveGpuReading;
  pid_host_ok: boolean;
}

export interface GpuPolicyMutationResponse {
  policy: GpuPolicyFile | null;
  policy_cleared?: boolean;
  results: GpuPolicyApplyResult[];
  reset_error?: ReasonField | null;
  live: LiveGpuReading;
}

export interface GpuSettingResult {
  status: "restored" | "already_matched" | "could_not_restore" | "not_needed";
  reason?: string | null;
}

export interface GpuSettingsRecord {
  snapshot: {
    pci_bus_id: string;
    persistence_mode: boolean | null;
    power_limit: string | number | null;
    default_power_limit: string | number | null;
  }[];
  snapshot_error: string | null;
  restore: {
    pci_bus_id: string;
    persistence_mode: GpuSettingResult;
    power_limit: GpuSettingResult;
    gpu_locked_clocks?: GpuSettingResult | null;
    memory_locked_clocks?: GpuSettingResult | null;
  }[];
  skipped_reason: string | null;
  policy?: GpuPolicyFile | null;
  policy_error?: string | null;
}

export interface TaskDetail {
  recovery_material_kept: boolean;
  released_by?: string;
  released_at?: number;
  task_id: string;
  status: string;
  state_read_error?: string | null;
  state_note: { state_read_error: string; kept_as: string | null } | null;
  phase: string | null;
  created_at: number | null;
  finished_at: number | null;
  interrupt_discovered_at: number | null;
  plan: Record<string, unknown> | null;
  loaded_version_start: Reading<string> | null;
  loaded_version_end: Reading<string> | null;
  download: { done_bytes?: number; total_bytes?: number } | null;
  replace: ReplaceRecord[];
  checks: CheckRecord[];
  restore: RestoreRecord | null;
  error: TaskError | null;
  gpu_users: { checked_at?: number; users: ObjectEntry[]; errors: CategoryError[] } | null;
  nvidia_smi_gpus?: Reading<{ name: string; pci_address: string }[]> | null;
  gpu_settings?: GpuSettingsRecord | null;
  version_change: boolean;
  /** Present only while this running task has been waiting for the GPU for about three seconds. */
  waiting_gpu?: boolean;
  notice: Notice | null;
  log: LogTail;
  unit_query: UnitQuery | null;
}

export interface UnloadWait {
  module: string;
  waited_ms: number;
  retries: number;
  result: "unloaded" | "refused" | "unreadable" | "other";
}

export interface ReplaceRecord {
  pass: "update" | "restore";
  unloaded: string[];
  unload_waits?: UnloadWait[];
  occupancy_waits?: { waited_ms: number; result: "released" | "still_in_use" }[];
  module_correction?: {
    trigger: "version_mismatch" | "version_missing" | "unchanged_module";
    expected: string;
    version_before: Reading<string>;
    version_after: Reading<string> | null;
    modules_before: string[];
    unloads: { module: string; exit: unknown; reason: ReasonField | { stderr: string } | null }[];
    waits?: UnloadWait[];
    occupancy_waits?: { waited_ms: number; result: "released" | "still_in_use" }[];
    reloaded: ReplaceRecord["reloaded"];
    stop_reason: ReasonField | { stderr: string } | null;
  };
  reloaded: {
    module: string;
    ok: boolean;
    reason?: ReasonField | { stderr: string } | null;
  }[];
}

export interface CheckRecord {
  pass: "update" | "restore";
  since_before: Reading<number>;
  since_after: Reading<number>;
  refresh_ok: boolean;
  nvidia_smi: Reading<string>;
  proc_version: Reading<string>;
  expected: string;
  version_ok: boolean;
  passed: boolean;
  load_order?: LoadOrderRecord;
  nvreg?: NvregCheckRecord;
}

export interface LoadOrderRecord {
  show_depends: Reading<string>;
  nvidia_conf: Reading<boolean>;
  vfio_pci_first: boolean;
  gpu_unlock_before_nvidia: boolean;
}

export interface RestoreRecord {
  decision: "restore" | "none";
  reason: string | null;
  read_reason: string | null;
  original: { row_id: string; version: string; saved_at: number } | null;
}

export class ApiError extends Error {
  readonly status: number;
  readonly key: string;
  readonly params: Record<string, unknown>;
  readonly raw: string | undefined;
  readonly body: unknown;

  constructor(
    status: number,
    key: string,
    params: Record<string, unknown>,
    raw: string | undefined,
    body: unknown,
  ) {
    super(`${status} ${key}`);
    this.name = "ApiError";
    this.status = status;
    this.key = key;
    this.params = params;
    this.raw = raw;
    this.body = body;
  }

  get isSessionEnded(): boolean {
    return this.status === 401 && this.key === "auth.required";
  }
}

function parseError(status: number, text: string): ApiError {
  let body: unknown = null;
  try {
    body = JSON.parse(text);
  } catch {
    body = text;
  }
  const obj = (body ?? {}) as { error?: unknown; params?: unknown; raw?: unknown };
  const key = typeof obj.error === "string" ? obj.error : "internal";
  const params =
    typeof obj.params === "object" && obj.params !== null
      ? (obj.params as Record<string, unknown>)
      : {};
  const raw = typeof obj.raw === "string" ? obj.raw : undefined;
  return new ApiError(status, key, params, raw, body);
}

const TOKEN_STORAGE_KEY = "nvm.token";

function readToken(): string | null {
  try {
    return sessionStorage.getItem(TOKEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

function rememberToken(token: unknown): void {
  if (typeof token !== "string" || token.length === 0) return;
  try {
    sessionStorage.setItem(TOKEN_STORAGE_KEY, token);
  } catch {
    // A failed local token write leaves the cookie; the next request must confirm the session.
  }
}

export function clearToken(): void {
  try {
    sessionStorage.removeItem(TOKEN_STORAGE_KEY);
  } catch {
    // Storage may be unavailable; there is no further local state to clear.
  }
}

function withToken(path: string, init?: RequestInit): RequestInit {
  const headers = new Headers(init?.headers);
  if (path.startsWith("/api") && !headers.has("X-NVM-Token")) {
    const token = readToken();
    if (token) headers.set("X-NVM-Token", token);
  }
  return { credentials: "same-origin", ...init, headers };
}

async function request(path: string, init?: RequestInit): Promise<Response> {
  const res = await fetch(path, withToken(path, init));
  if (!res.ok) {
    throw parseError(res.status, await res.text());
  }
  return res;
}

export async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await request(path, init);
  return (await res.json()) as T;
}

function jsonInit(method: string, body: unknown): RequestInit {
  return {
    method,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  };
}

export function getLogin(): Promise<LoginInfo> {
  return apiFetch<LoginInfo>("/api/login");
}

export async function postLogin(
  username: string,
  password: string,
): Promise<{ token?: string }> {
  const next = await apiFetch<{ token?: string }>(
    "/api/login",
    jsonInit("POST", { username, password }),
  );
  rememberToken(next.token);
  return next;
}

export async function postSetup(code: string, newPassword: string): Promise<{ token?: string }> {
  const next = await apiFetch<{ token?: string }>(
    "/api/setup",
    jsonInit("POST", { code, new_password: newPassword }),
  );
  rememberToken(next.token);
  return next;
}

export async function postPassword(newPassword: string): Promise<{ token?: string }> {
  const next = await apiFetch<{ token?: string }>(
    "/api/password",
    jsonInit("POST", { new_password: newPassword }),
  );
  rememberToken(next.token);
  return next;
}

export function postLogout(): Promise<Record<string, never>> {
  return apiFetch<Record<string, never>>("/api/logout", { method: "POST" });
}

export interface SshChallenge {
  challenge_id: string;
  challenge: string;
  namespace: string;
  expires_in_s: number;
}

export interface SshKeyItem {
  id: string;
  algorithm: string;
  fingerprint: string;
  comment: string;
  public_key: string;
  added_at: number;
}

export function requestSshChallenge(): Promise<SshChallenge> {
  return apiFetch<SshChallenge>("/api/ssh/challenge", jsonInit("POST", {}));
}

export async function postSshLogin(
  challengeId: string,
  signature: string,
): Promise<{ token?: string }> {
  const next = await apiFetch<{ token?: string }>(
    "/api/ssh/login",
    jsonInit("POST", { challenge_id: challengeId, signature }),
  );
  rememberToken(next.token);
  return next;
}

export function getSshKeys(): Promise<{ items: SshKeyItem[] }> {
  return apiFetch<{ items: SshKeyItem[] }>("/api/ssh/keys");
}

export function postSshKey(publicKey: string, comment: string): Promise<SshKeyItem> {
  return apiFetch<SshKeyItem>(
    "/api/ssh/keys",
    jsonInit("POST", { public_key: publicKey, comment }),
  );
}

export async function deleteSshKey(id: string): Promise<{ token?: string }> {
  const next = await apiFetch<{ token?: string }>(
    `/api/ssh/keys/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
  rememberToken(next.token);
  return next;
}

export function getHome(): Promise<HomeResponse> {
  return apiFetch<HomeResponse>("/api/home");
}

export function getGpuUsers(): Promise<GpuSnapshot> {
  return apiFetch<GpuSnapshot>("/api/gpu-users");
}

export function getGpuPolicy(): Promise<GpuPolicyResponse> {
  return apiFetch<GpuPolicyResponse>("/api/gpu-policy");
}

export function putGpuPolicy(
  pciBusId: string,
  policy: GpuPolicyEntry | null,
  apply: boolean,
): Promise<GpuPolicyMutationResponse> {
  return apiFetch<GpuPolicyMutationResponse>(
    "/api/gpu-policy",
    jsonInit("PUT", { pci_bus_id: pciBusId, policy, apply }),
  );
}

export function postApplyGpuPolicy(pciBusId?: string | null): Promise<GpuPolicyMutationResponse> {
  return apiFetch<GpuPolicyMutationResponse>(
    "/api/gpu-policy/apply",
    jsonInit("POST", pciBusId ? { pci_bus_id: pciBusId } : {}),
  );
}

export function postResetGpuPolicy(
  pciBusId: string | null,
  clearPolicy: boolean,
): Promise<GpuPolicyMutationResponse> {
  return apiFetch<GpuPolicyMutationResponse>(
    "/api/gpu-policy/reset",
    jsonInit("POST", { pci_bus_id: pciBusId, clear_policy: clearPolicy }),
  );
}

export function getVersions(): Promise<VersionsResponse> {
  return apiFetch<VersionsResponse>("/api/versions");
}

export function openUploadGroup(): Promise<{ group_id: string }> {
  return apiFetch<{ group_id: string }>("/api/uploads", { method: "POST" });
}

export function getCurrentUpload(): Promise<GroupSummary | null> {
  return apiFetch<GroupSummary | null>("/api/uploads/current");
}

export function getUploadToolkitVersion(): Promise<{ version: string; fallback: boolean }> {
  return apiFetch("/api/uploads/toolkit-version");
}

export function recoverUploadPlan(): Promise<Record<string, never>> {
  return apiFetch("/api/uploads/current/cancel-plan", jsonInit("POST", {}));
}

export function cancelPlan(id: string): Promise<Record<string, never>> {
  return apiFetch(`/api/plans/${encodeURIComponent(id)}/cancel`, jsonInit("POST", {}));
}

export function putUploadFile(
  groupId: string,
  clientName: string,
  file: File,
  onProgress?: (sent: number, total: number) => void,
  signal?: AbortSignal,
): Promise<UploadFileResponse> {
  return new Promise<UploadFileResponse>((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    const path = `/api/uploads/${encodeURIComponent(groupId)}/files?name=${encodeURIComponent(
      clientName,
    )}`;
    xhr.open("PUT", path);
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    const token = readToken();
    if (token) xhr.setRequestHeader("X-NVM-Token", token);
    xhr.upload.addEventListener("progress", (ev) => {
      if (onProgress && ev.lengthComputable) onProgress(ev.loaded, ev.total);
    });
    // Tiny files may have no intermediate progress event. Sending is complete,
    // but the server may still be inspecting the file before answering.
    xhr.upload.addEventListener("load", () => onProgress?.(file.size, file.size));
    xhr.addEventListener("error", () => {
      reject(new ApiError(0, "upload.interrupted", { file_name: clientName }, undefined, null));
    });
    xhr.addEventListener("abort", () => {
      reject(new ApiError(0, "upload.interrupted", { file_name: clientName }, undefined, null));
    });
    xhr.addEventListener("load", () => {
      if (xhr.status >= 200 && xhr.status < 300) {
        try {
          resolve(JSON.parse(xhr.responseText) as UploadFileResponse);
        } catch {
          reject(parseError(xhr.status, xhr.responseText));
        }
      } else {
        reject(parseError(xhr.status, xhr.responseText));
      }
    });
    // Abort rejects with the same upload.interrupted shape as a transport failure.
    signal?.addEventListener("abort", () => xhr.abort(), { once: true });
    xhr.send(file);
    // An already-aborted signal must prevent the upload too.
    if (signal?.aborted) xhr.abort();
  });
}

export function postPlan(source: PlanSource, signal?: AbortSignal): Promise<PlanResponse> {
  return apiFetch<PlanResponse>("/api/plans", { ...jsonInit("POST", { source }), ...(signal ? { signal } : {}) });
}

export function postTask(
  planId: string,
  button: "save" | "skip" | "start",
): Promise<{ task_id: string }> {
  return apiFetch<{ task_id: string }>("/api/tasks", jsonInit("POST", { plan_id: planId, button }));
}

export function getTasks(): Promise<TasksResponse> {
  return apiFetch<TasksResponse>("/api/tasks");
}

export function getTask(id: string, after?: number): Promise<TaskDetail> {
  const query = after === undefined ? "" : `?after=${after}`;
  return apiFetch<TaskDetail>(`/api/tasks/${encodeURIComponent(id)}${query}`);
}

export function releaseTask(id: string): Promise<TaskDetail> {
  return apiFetch<TaskDetail>(`/api/tasks/${encodeURIComponent(id)}/release`, { method: "POST" });
}

export function getDrivers(): Promise<DriversResponse> {
  return apiFetch<DriversResponse>("/api/drivers");
}

export function deleteDrivers(ids: string[]): Promise<{ deleted: string[] }> {
  return apiFetch<{ deleted: string[] }>("/api/drivers/delete", jsonInit("POST", { ids }));
}

export function setKeep(id: string, keep: boolean): Promise<DriverRow> {
  return apiFetch<DriverRow>(
    `/api/drivers/${encodeURIComponent(id)}/keep`,
    jsonInit("PUT", { keep }),
  );
}

// Only an explicit unknown reading matches; callers decide how to report absent or malformed values.
export function isUnknown(r: unknown): r is { unknown: ReasonField } {
  return (
    r !== null &&
    typeof r === "object" &&
    (r as { unknown?: unknown }).unknown !== undefined
  );
}
