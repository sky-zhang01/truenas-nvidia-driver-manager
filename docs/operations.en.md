# Operations guide

[简体中文](operations.zh-CN.md)

## Updating a driver, step by step

The short version is in the [README](../README.md#update-your-driver). This section has the details behind each step.

**1. Choose GPUs and a driver.**

1. Open Update driver in the menu on the left (at the bottom on a narrow screen). With more than one NVIDIA GPU, tick the GPUs that will use the driver.
2. Open the "Official NVIDIA versions" list and pick a version. It shows the newest version of each driver series that builds on this host. For another version, choose the last item, "Other version…", and type the version number. Versions that NVIDIA's website does not have are refused before the update starts.
3. If you are unsure, open "NVIDIA website ↗", find "Latest Production Branch", and pick that version here if it is listed.
4. Click Check and continue.

For offline use or your own files, choose Upload files manually… (see [Manual uploads](#manual-uploads-and-returning-from-confirmation)). The manager can take a driver from three places: the official NVIDIA list (the host downloads it), files you upload, or a local driver it saved before (no download).

<img src="images/update-en.png" width="900" alt="The Update driver page: choose an official NVIDIA driver version and click Check and continue.">

**2. Check GPU use.** While the check runs, the page lists the apps that use or request the GPU and refreshes the list by itself. Stop the apps marked "Using the GPU now"; the check then continues on its own. If the GPU is still in use after about 30 seconds, the result window shows when the list was taken. Stop the apps and choose "Check again". The manager never stops apps for you.

**3. Confirm the update.** Check the source, version and system in the confirmation window. Choose "Save original driver and start" when it is offered, or "Start update" when the original is already saved.

<img src="images/plan-en.png" width="900" alt="The Confirm the update window for an official NVIDIA version, with the buttons Save original driver and start, Start without saving original driver and Back to selection.">

**4. Follow the task.** The task page shows the current stage, with the live log further down. Only one update runs at a time, and it keeps running if you close the browser. Downloading and building share a default limit of 30 minutes (`NVM_BUILD_TIMEOUT_MINUTES`). Building makes the driver ready for the current kernel. If the limit runs out before the driver file is replaced, the update stops and the file stays unchanged.

<img src="images/running-en.png" width="900" alt="A task in progress, with the current stage.">

**5. Verify the result.** The task ends as Succeeded, the post-update check shows your new version, and Home shows the same version.

Before unloading a loaded NVIDIA driver, the manager saves the readable persistence mode and power limit for each GPU. After the update or the restored original driver passes its check, it applies any saved persistent GPU policy first (persistence mode, power limit, and locked clocks) and falls back to the pre-swap snapshot for persistence mode and power limits that the policy does not set, then reads each setting back. A first install without a previously loaded driver also applies any saved policy once the check passes. The task page reports changes, restoration failures, and unreadable policy files. An update that stops before unloading leaves settings alone; after unloading, settings are applied only when the driver is confirmed working. Settings application never changes the task result.

<img src="images/success-en.png" width="900" alt="A finished task that reports Update complete.">

**6. Restart GPU apps.** Restart the GPU apps that were running before the change. The task page lists affected apps under "Driver version changed". Apps that report "Driver/library version mismatch" also need a restart.

## Choosing a driver for your GPU

- **Which kind of driver module.** For driver versions 555 and later, the manager looks at the GPUs you ticked. If any of them needs the closed-source module (this includes Maxwell, Pascal and Volta cards), it builds the closed-source module. Otherwise it builds the open-source one. The last driver series that supports Maxwell, Pascal and Volta is 580. Those three card generations have not been tested on TrueNAS 27.
- **Older cards.** A version in the list does not promise that it works with your GPU or apps. Read the checks and warnings before you confirm. An old GPU only sees the versions it can use.
- **Kepler cards** (including some GTX 600 and 700 models): choose official 470.256.02. It is offered on TrueNAS 25.10 (kernel 6.12) and TrueNAS 27 (kernel 6.18). The manager downloads Debian's community compatibility patches and applies them. Patching and compiling have been tested against the kernels of TrueNAS 25.10.7 and 27.0.0-RC.1. Loading, display and CUDA (NVIDIA's software for running calculations on the GPU) on real Kepler hardware have not been verified. NVIDIA no longer maintains the 470 series or publishes security fixes for it. Use it only for GPUs that have no other supported driver.
- **Patches apply only to the official 470.256.02 build.** Manually uploaded 470 installers do not receive them. The patch archive has to be downloaded over the network, so it cannot be placed in `manager/build-kit/` beforehand. The build packages can be.
- **IBT.** These Debian patches make 470 refuse to load when the kernel has IBT (Indirect Branch Tracking, a CPU security feature) turned on. The patch notes name Intel 11th-generation and newer CPUs. In the TrueNAS Shell, run `grep '^flags[[:space:]]*:' /proc/cpuinfo | grep -c -w ibt` to count the lines that report `ibt`. A result of 0 only means this command found no match; it does not show that 470 can load. With no match the command also exits with status 1.

## Local drivers

The Local drivers page lists the drivers the manager has built or saved. You can switch to a driver that was built for the current kernel without downloading it again. Drivers built for a different kernel show "Kernel mismatch". To use one, select that version on Update driver if it is listed, or upload its installer again; the update rebuilds the driver for the current kernel. An original driver saved for a different kernel cannot be used. A driver built with the unlock shows "· with full-speed unlock" in the Source column. A driver built with whitelisted `NVreg_*` module parameters shows "· with NVreg parameters".

<img src="images/drivers-en.png" width="900" alt="The Local drivers page with the driver in use marked.">

## Persistent GPU policy

The **GPU policy** page stores a per-GPU `nvidia-smi` policy in `<data-directory>/manager/gpu-policy.json`, keyed by canonical PCI bus ID. Because the file lives in the manager's data directory on your storage pool, it survives container restarts and TrueNAS upgrades without modifying the TrueNAS root filesystem or installing host systemd units.

**Supported controls.** Each GPU entry can manage any combination of four headless controls (leave a control blank or Unmanaged to keep it unmanaged):

1. **Persistence mode** (`nvidia-smi -pm 1` or `-pm 0`).
2. **Power limit** (`nvidia-smi -pl <watts>`), range-checked against the card's reported minimum and maximum power limits.
3. **GPU locked clocks** (`nvidia-smi -lgc <min>,<max>` / `-rgc`), available on Volta and newer GPUs (compute capability 7.0+).
4. **Memory locked clocks** (`nvidia-smi -lmc <min>,<max>` / `-rmc`), available on Ampere and newer GPUs (compute capability 8.0+).

**When the policy applies.**

1. **At container startup.** Once after the app container starts and passes startup checks (covering host reboots when deployed with `restart: unless-stopped`), provided no driver replacement task is running. Startup application is bounded and isolated: a missing driver or failed `nvidia-smi` call is logged and never prevents the web UI from starting.
2. **After a verified driver update or original-driver restoration.** Automatically runs after `SUCCEEDED` or `STOCK_RESTORED` checks pass, taking precedence over the pre-swap snapshot for any control set in the policy. Post-swap policy application is informational only and never changes the task result.
3. **On demand.** From the **GPU policy** page (Save & apply, Apply saved policy, Reset GPU) or its HTTP endpoints when no replacement task is running.

**Readback and hardware limits.** Every control is checked against live hardware limits and compute capability before execution and verified by readback afterward. Real NVIDIA hardware may round locked clock targets to supported clock steps or throttle below `min` under power or thermal limits; readback reports any mismatch directly instead of hiding it. If `gpu-policy.json` becomes unreadable, the manager reports the failure and offers a confirmed reset action to clear the file.

**Scope boundaries.** This feature does not run a fan-control polling loop (server BMC/IPMI fan control stays in charge), does not apply NvAPI voltage-frequency curves or overclock offsets, and does not include binary driver patching (`keylase/nvidia-patch`).

## Return to the saved original driver

In Local drivers, choose a usable Original row, click Restore this version, and confirm the plan. This uses the saved driver image without downloading or building. The original is the driver file at the permanent path when you first choose to save it for the current kernel and TrueNAS version; the manager does not determine whether TrueNAS supplied it. It requires an original compatible with the current kernel and TrueNAS version; an NVIDIA download cannot supply that saved image.

The automatic restore path runs after a replacement's driver check fails, when a usable original
copy exists. It does not cover every download, build, unload, or write failure, and restoration
can fail too. With `STOCK_RESTORED`, the original driver is back and the requested update failed.
Inspect task check records and loaded versions; app availability must be checked separately.

## After a TrueNAS upgrade

Every TrueNAS upgrade, including a minor one such as 25.10.7 to 25.10.8, installs a new copy of the system called a boot environment. The previous one stays so you can go back; TrueNAS deletes it during an upgrade only when the boot pool is short of space and the old environment is not set to "Keep". The driver file is part of the system, so the upgrade replaces it with the one that ships with the new TrueNAS release, and the driver you installed with the manager stays in the previous boot environment. Your account, task history and saved drivers are on your storage pool, in the folder you set up for the manager when you installed it, so they are still there after the upgrade. You do not need to restore the original driver before you upgrade.

**1. After the upgrade, open Home and check these items.**

- "TrueNAS version" shows the release you upgraded to. "Current kernel" may or may not change; some upgrades keep the same kernel.
- "Loaded driver version" usually shows the driver that ships with the new release. That driver may not support your graphics card. For example, the driver in TrueNAS 25.10 does not support Maxwell, Pascal or Volta cards, so apps cannot use such a card. In that case, install a version that supports your card as in step 2.
- "Original driver for the current kernel and TrueNAS version" shows "Not saved". The manager keeps one original for each combination of kernel and TrueNAS version, and the upgrade changed that combination, so you save a new one.
- If the kernel changed, drivers built for the old kernel show "Kernel mismatch" on Local drivers, and you cannot switch to them directly.

**2. Decide whether to change the driver.** The release notes of the new TrueNAS version say which driver it ships. If that driver suits your graphics card and apps, there is nothing to do. To change it, first stop every app that uses the GPU. Besides media servers that transcode, monitoring tools that keep nvidia-smi running in the background also hold the GPU; while such a tool is running, the check waits about 30 seconds and then shows "Cannot update: GPU in use". Then pick the case that fits:

- The kernel did not change and Local drivers has a driver you built for this kernel. It shows "Available". Choose it and click "Check this version and continue". Nothing is downloaded or built.
- Otherwise, follow [Updating a driver, step by step](#updating-a-driver-step-by-step) again and choose the version you used before or a newer one. The manager builds the driver for the current kernel.

When the confirmation window offers "Save original driver and start", choose it. This keeps the driver that ships with the new release, so you can go back to it later. When the task succeeds, check the driver version on Home, then start the apps you stopped. Also restart the apps listed under "Driver version changed" on the task page.

After an upgrade you do not need to touch the NVIDIA driver switch in the TrueNAS settings.

**Going back to the previous TrueNAS release.** In TrueNAS, open System → Boot, choose "Activate" for the previous boot environment and restart. You are back on the previous release, with the driver you installed there. System settings go back to what that boot environment had, and changes you made after the upgrade do not come with you. The data on your storage pools and your apps do not go back to their state before the upgrade. Any security problems that the previous release had not fixed come back too. The TrueNAS documentation recommends going back only in two cases: a storage pool upgrade in the new release causes a problem, or the configuration is broken and you cannot reach the system console.

## Troubleshooting and reporting a problem

First read the home-page blockers, task status, error, and check records. Download/build failures
can come from unreachable NVIDIA, Docker Hub, or Debian snapshot endpoints. For the official
`470.256.02` driver on `6.12` or `6.18` kernels, the host also downloads a community patch archive
from snapshot.debian.org, the same source as the build packages. Fix connectivity
or prepare the offline inputs in the [deployment guide](deploy.en.md), then confirm a new plan.
Do not repeatedly submit while a task is running or its state is unreadable.

For a public issue, include the manager version/image tag, TrueNAS and kernel versions, GPU
model, selected source and target, task status, and redacted logs. Remove host addresses, local
paths, credentials, cookies, tokens, and private keys. Report suspected vulnerabilities through
[SECURITY.md](../SECURITY.md). Keep unresolved recovery files until the manager's checks allow
release; do not delete task directories to bypass a block.

If the version list is empty or a download fails, first check that the host can reach NVIDIA's download site, Docker Hub and Debian's package archive. Check your firewall and DNS (DNS turns a site name into an address), then read the task log. The versions shown also depend on the GPUs you ticked.

If the setup code is rejected, expired or missing: reload the manager page, because an expired code is replaced by a new one in the logs. Then copy the code from the newest log line that contains `SETUP CODE:` (the newest line is at the bottom). If there is no such line, restart the app from Apps → Installed, wait a minute and read the logs again. If the page says to try again later, wait the number of seconds shown; wrong codes and wrong passwords share one limit. To reset the account, see [Forgot the password](#forgot-the-password-resetting-the-administrator-account).

If a tool you used before puts its own driver back at boot, a restart may replace the driver this manager installed. The manager does not change that tool's boot settings. You decide whether to turn it off.

## Manual uploads and returning from confirmation

On Update driver, choose Upload files manually…. The window lists one `.run` driver
installer and four amd64 toolkit `.deb` packages of the same version, with official download
links beside each row. The four packages are the NVIDIA Container Toolkit, which lets apps in containers use the GPU; a `.deb` file is a Debian software package, and amd64 means it is for 64-bit Intel or AMD computers. The toolkit version comes from the official index, with `1.20.3-1` used
when it cannot be read. Skip `-dev`, `-dbg` and checksum files. The driver version at the top
only generates download links; the file content determines the version to install.

Choosing files starts the upload immediately, with `.deb` files first and `.run` last. Check
each row's state, reason and suggested action. The footer shows the ready count while files are incomplete, then a completion summary. The progress
bar has no percentage while the manager reads a file. Cancel upload asks for confirmation,
deletes the partial file and keeps files already received. Use Clear and start again to
replace the whole group. Unused-file notices can be dismissed individually.

Once all five are ready, choose Check and continue. The window stays open during the check
and on failure so you can resolve the problem. It opens confirmation only after success.
Back to selection returns to the checklist with the files kept. Canceling a plan releases its lock
on the staged files. Once the task starts, its uploaded files cannot be replaced. Fingerprints
and checksums are under File details in confirmation.

The manager checks content, architecture and versions and runs the installer's own integrity
check at build time. It does not verify NVIDIA signatures or compare official checksums. Passing
these checks does not prove the source is trustworthy. Offline builds also need the build image
and packages in the [deployment guide](deploy.en.md).

## SSH key sign-in

Register SSH public keys on the Account page. To sign in, expand "Sign in with an SSH key",
copy the one-time challenge, sign it in your terminal, and paste back the signature.
Password sign-in remains available.

- Accepted key algorithms: `ssh-ed25519`, `ecdsa-sha2-nistp256`, `ecdsa-sha2-nistp384`
  (no RSA, sk-* or certificates). At most 5 keys.
- Only public keys and signatures reach the server. Private key material pasted into a
  public-key, comment or signature field is refused and cleared before transmission.
- Registration lives in the "SSH sign-in keys" section of the Account page; keys can be
  registered immediately after setup.
- The terminal signing command (replace `<challenge>` with the current challenge on
  the page):

  ```sh
  printf '%s' '<challenge>' | ssh-keygen -Y sign -f ~/.ssh/id_ed25519 -n nvm-login
  ```

  ssh-agent / 1Password work too (the export must be its own line):

  ```sh
  export SSH_AUTH_SOCK=~/.1password/agent.sock
  printf '%s' '<challenge>' | ssh-keygen -Y sign -f <(ssh-add -L) -n nvm-login
  ```

  With several keys in the agent, `<(ssh-add -L)` silently picks the first one; use
  the signing command under each key on the Account page, or point `-f`
  at the registered public key file. 1Password needs its SSH agent enabled in its
  settings.
- Deleting a key immediately ends every signed-in session (this browser receives a
  replacement cookie and stays online; other devices sign in again); password
  sign-in is unaffected.
- Failed SSH sign-ins, failed password sign-ins, and wrong setup codes share one rate-limit bucket.

## Forgot the password: resetting the administrator account

The credentials file lives in the data directory:
`<data-directory>/manager/secrets/web-credentials.json`. To reset it:

1. Open the host's Shell in the TrueNAS web UI (System → Shell) or log in to the host
   over SSH. The app's own Shell button cannot be used: the image is empty-base (`scratch`) and
   carries no shell (see the [deployment guide](deploy.en.md)).
2. Delete the credentials file. This resets the account and removes all registered SSH keys;
   it does not delete drivers or tasks:

   ```sh
   rm '<data-directory>/manager/secrets/web-credentials.json'
   ```

3. Without restarting the app, reload the manager page. It shows setup and writes a new
   code to the app logs. In TrueNAS, open Apps → Installed → this app → Workloads and click
   the container row's document icon, View Logs. Copy the whole code from `msg` in the newest
   JSON log message containing `SETUP CODE:`.
4. Enter that code on the manager page, choose and repeat a new password, and click
   Create administrator. Register any needed SSH public keys again.

Notes:

- Deleting this file removes the account, its SSH keys and all existing sessions. Task state,
  local driver records and the saved original are unaffected. The data folder is the host directory
  you entered in the YAML volume mapping; the login page shows a generic credentials path with
  a data-folder placeholder.
- A code works once, expires after 24 hours, and is invalidated by an app restart. After expiry,
  reopening the page or submitting setup writes a new code; copy the code from `msg` in the
  newest log message containing `SETUP CODE:`. A live code is never replaced just because
  someone submits a wrong code.
- The setup code appears only in the `msg` of the `setup_code_issued` app log event. It is never
  written to task logs or task state. App log readers and collectors can see it while it is live;
  redact setup-code messages before sharing logs. Passwords, hashes, challenges, signatures,
  full public keys and session tokens are not logged.
- Setup, password and SSH sign-in share rate limits. Once the quota is exhausted, a correct
  code or password is temporarily refused too; wait for the displayed retry time. There is no
  permanent lockout. A reachable attacker can delay sign-ins by exhausting the quota; restrict
  access to a trusted management network. Restarting clears the quota and invalidates any
  pending setup code.
- Setup codes and passwords need a trusted connection; plain HTTP exposes both in transit.
  Configure a TLS front end when a trusted management LAN is insufficient.

Returning to 0.2.0 after creating an account through setup is unsupported. Keep the pre-upgrade
backup if you need to return to that release.

## Backup and restore

- Back up the data directory: the credentials file, the persistent GPU policy (`<data-dir>/manager/gpu-policy.json`), the task state and logs, and the local driver
  records (including the saved original driver file).
- `<data-dir>/manager/build-kit-cache/` holds the verified build packages (about 88 MiB). It can be
  deleted at any time; the next build downloads those packages again.
- `<data-dir>/manager/gpu-unlock/firmware/` holds the verified unlock firmware (about 114 MB) once an update with the unlock has run. It can be deleted at any time; the next update with the unlock generates it again from the installer.
- To restore, put the whole data directory back in place and start the app with the same compose
  file. The credentials file decides the account and password in use; restore it too and you do not
  have to rebuild the account.

## Loaded module alignment

After update or original-driver restoration, the loaded kernel driver version is read. The task enters Aligning loaded driver modules if another component loaded the previous image's modules, the version file is missing, or different image bytes with the same version leave the full version text unchanged. During restoration the title starts with Restoring the original driver. Unparseable text proceeds directly to the post-update check.

Before the image is written, again before the alignment round unloads anything, and again before
a restore unload, the manager reads `/proc/modules`. If the GPU is in use it waits, re-reading
about every 0.2 seconds, for at most about 30 seconds, and continues as soon as every `nvidia*`
module's reference count drops to the number of modules that depend on it. An unreadable reading
does not wait. Container start, health checks, and `exec` through the NVIDIA runtime can hold
the GPU for a moment. On TrueNAS 27, after the `nvidia` module loads, `nvidia-cdi-refresh` holds
the GPU for about 10 seconds, which is inside that wait. The update stops only when the GPU is
still in use after the wait: no module is unloaded and the file on the permanent path stays
unchanged. The alignment round and the restore pass wait the same way. If the alignment round is
still busy after the wait, that round does not unload or reload, and the normal post-update check
decides the result.

An `rmmod` that fails because the module is in use uses the same interval and the same cap of
about 30 seconds, then tries `rmmod` again. Container health checks and `exec` through
`nvidia-container-runtime` can open an idle GPU for about two seconds, about every three seconds,
so the occupancy reading can already be idle while the following `rmmod` is still refused. The
program does not force-unload (`rmmod -f`), stop or mask any service, or change Docker
configuration. If the first unload is still refused after the wait, the task fails, modules
already unloaded are loaded again in reverse order, and the file on the permanent path stays
unchanged. If an alignment-round unload is still refused after the wait, that round stops and
the normal post-update check decides the result. Each wait is recorded with how long it lasted,
how many retries it made, and how it ended.

Reload targets are `nvidia`, `nvidia_drm`, and `nvidia_modeset`, plus any other driver module
that was loaded when the task started, such as `nvidia_uvm`. Modules that others depend on load
first. The restore pass and the alignment round use that same stored set. When the start reading
cannot be read, the previous rule stays: an empty unload reloads `nvidia`, then `nvidia_drm`,
then `nvidia_modeset`.

This stage makes at most one additional unload/reload round from the current module list. If the
core module cannot be removed, dependent modules are not reloaded. The reload targets stored at
the start stay fixed; this stage neither rewrites nor refreshes the image. Its actions and version
readings are recorded separately from the first round. The normal post-update check still decides
the result: an unsuccessful update can restore the saved original once; an unsuccessful restore
ends with a restore-check failure.

## Kernel module parameters (`NVreg_*`)

For official downloads and manual uploads, you can optionally configure up to 4 safe whitelisted NVIDIA kernel module parameters before building `nvidia.raw`:

| Parameter | Allowed values | Notes |
|---|---|---|
| `NVreg_EnableResizableBar` | `0` or `1` (driver default `0`) | Enables Resizable BAR support in the driver. Requires **Above 4G Decoding** and **Resizable BAR** enabled in the motherboard BIOS. |
| `NVreg_DynamicPowerManagement` | `0`, `1`, `2`, or `3` (`0`=NEVER, `1`=COARSE, `2`=FINE, `3`=DEFAULT) | Controls runtime RTD3 power management. Server boards that do not expose ACPI `_PR3` degrade runtime power management to `NEVER`. |
| `NVreg_EnableStreamMemOPs` | `0` or `1` (driver default `0`) | Enables CUDA Stream Memory Operations (`cuStreamWaitValue*` / `cuStreamWriteValue*`). |
| `NVreg_EnableGpuFirmware` | `0` or `1` | Controls GSP firmware. Strictly limited to **proprietary** kernel-module builds (`kernel_module_type: proprietary`), because `open-gpu-kernel-modules` forces GSP firmware on and ignores `0`. |

**How it is packaged.** When at least one parameter is configured, the build writes `/usr/lib/modprobe.d/nvm-nvreg.conf` inside `nvidia.raw` containing only `options nvidia <key>=<value> ...`. Because TrueNAS symlinks `/lib -> /usr/lib`, host `modprobe` reads `/usr/lib/modprobe.d/nvm-nvreg.conf` natively without modifying `/etc/modprobe.d/nvidia.conf` (keeping any `softdep nvidia pre: vfio-pci` isolation rule intact). When no parameter is configured, `nvm-nvreg.conf` is omitted completely.

**Excluded and banned parameters.** `NVreg_UsePageAttributeTable` is excluded by policy (outside the 4-parameter whitelist), and dangerous parameters (`NVreg_TemporaryFilePath`, `NVreg_RegistryDwords*`, `NVreg_InitializeSystemMemoryAllocations=0`, `NVreg_EnableDbgBreakpoint`, `NVreg_ModifyDeviceFiles`, `NVreg_DeviceFile*`, `NVreg_RestrictProfilingToAdminUsers`, `NVreg_EnableDebuggerInterface`) are explicitly banned and rejected at input validation.

**Verification and automatic rollback.** Before a built row is delivered, the runner verifies that `usr/lib/modprobe.d/nvm-nvreg.conf` inside `nvidia.raw` matches the planned bytes (or is absent when unconfigured). After the driver switch, the post-update check reads `/proc/driver/nvidia/params` line by line (`<ShortName>: <u32>`, mapping `NVreg_EnableResizableBar` to `EnableResizableBar`, `NVreg_DynamicPowerManagement` to `DynamicPowerManagement`, `NVreg_EnableStreamMemOPs` to `EnableStreamMemOPs`, and `NVreg_EnableGpuFirmware` to `EnableGpuFirmware`). If `/proc/driver/nvidia/params` is missing, unreadable, non-UTF-8, omits a configured key, repeats a target key, has a non-`u32` or malformed value, or reports a value different from the expected one, the check fails and the runner triggers automatic restoration of the saved original driver (`STOCK_RESTORED`).

**Home and Local drivers.** When the merged image carries `/usr/lib/modprobe.d/nvm-nvreg.conf`, Home displays a read-only "Kernel module parameters" row comparing each configured value with its active `/proc/driver/nvidia/params` value (showing the failure reason beside `UNKNOWN` when unreadable or malformed, or "driver not loaded" when `/sys/module/nvidia` is absent). Local driver rows remember the parameters they were built with; switching to such a local row re-verifies those parameters after the switch. To clear configured parameters, update to a driver built without them or restore the saved original.

## Full-speed GPU unlock (gpu-unlock)

This optional feature lifts the half-rate limit GeForce cards put on FP16, BF16 and TF32 tensor math with FP32 accumulation. It uses the GPL-2.0-only kernel module of Zagitta/gpu-unlock 2.0.0, vendored unchanged in `third_party/gpu-unlock/` (see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)). The throughput gain can be measured only on real cards, and this project has not measured it. The feature is off by default.

**Choosing it.** The choice is made per update, for an official download or uploaded files: on Update driver tick "Add the full-speed GPU unlock (gpu-unlock)" under the version list (the manual-upload window has the same box). It takes effect from the next boot.

- Only driver release 610.43.03 supports it.
- Support is shown by series (chip codes in parentheses): RTX 30 (GA10x) is stable; RTX 40 (AD10x) and RTX 20 (TU10x) are experimental; RTX 50 (GB20x) is not supported. The Update page and the manual-upload window show this as one line under the box. The manager reads each card's PCI device ID (its hardware identifier) and unlocks the ticked cards that support it, so you do not need to look up your model. When none of the ticked GPUs is supported, the box cannot be ticked. The confirmation window warns once for each experimental series among the cards being unlocked, for example "The unlock for the RTX 40 series is still experimental and may be unstable."
- Asking for the unlock with another driver version, or with no supported GPU (through the API), is refused with `plan.source_invalid.gpu_unlock_unsupported` (HTTP 422): "The selected GPUs or this driver version do not support the unlock."
- A local driver row follows its own record: it keeps the unlock it was built with. If one of its targets is not a counted GPU now, the confirmation window says that GPU will not be unlocked.

**Targets.** The targets are the ticked GPUs that support the unlock. They are written as PCI addresses into the image's rule (`options gpu_unlock targets=…`); the page shows models, not addresses. A GPU isolated for a virtual machine is never a target. If you move a card to another slot, its address changes, it is no longer a target, and Home shows it as not unlocked; build again.

**What the image gains.** The image carries `usr/lib/modules/<kernel>/extra/gpu_unlock.ko`, the module indexes from depmod, `usr/lib/modprobe.d/gpu-unlock.conf` (the rule `softdep nvidia pre: vfio-pci gpu_unlock` and the `options gpu_unlock targets=…` line), 16 firmware files under `usr/lib/firmware/gpu-unlock/610.43.03/`, and licenses under `usr/share/licenses/gpu-unlock*/`. The 16 firmware files total about 114 MB uncompressed (113,940,488 bytes), but `nvidia.raw` grows far less: the two large ones, `gsp_ga10x.bin` and `gsp_tu10x.bin`, are the same files driver 610.43.03 already installs under `usr/lib/firmware/nvidia/610.43.03/`, and the image stores identical files once. In the VM test, 610.43.03 built with the unlock was 237,568 bytes (about 0.24 MB) larger than without it, on both TrueNAS 25.10.7 and 27.0.0-RC.1.

**Firmware.** The program does not ship firmware. It generates the files on the host, in process, from the NVIDIA 610.43.03 installer. With the current table an unlock update always installs 610.43.03, so the task uses its own installer (downloaded or uploaded) and downloads nothing extra. The output is checked against 17 fixed SHA-256 values (16 firmware files and NVIDIA-LICENSE) and cached in `<data-directory>/manager/gpu-unlock/firmware/610.43.03/`; later updates reuse it. If the file cannot give the fixed files, the task fails with `gpu_unlock_installer_unusable` ("this file cannot be used to turn on the unlock") and the driver is untouched. The firmware stage counts toward `NVM_BUILD_TIMEOUT_MINUTES`.

**Offline hosts.** Download `NVIDIA-Linux-x86_64-610.43.03-no-compat32.run` on a connected computer, upload it as the driver in the manual-upload window, and tick the unlock box. Nothing is downloaded. The other offline inputs are the same as for any upload (see the [deployment guide](deploy.en.md)).

**Task stages.** An update with the unlock has two more stages:

- "Generating the unlock files" runs before the build. A local driver row is not built, so it has no such stage.
- "Test-loading the unlock program (no card is unlocked)" runs after the build and before the driver file is replaced; for a local row, before the modules are unloaded. It loads the module with `insmod` and no targets, so it unlocks no GPU. If the kernel refuses the module, the task ends with `gpu_unlock_module_rejected` ("this computer refused to load the unlock program") and the driver is untouched. If the module is already loaded, the test load is skipped.

The other unlock failures — `gpu_unlock_firmware_failed` ("the unlock files could not be prepared"), `gpu_unlock_module_build_failed` ("the unlock program could not be built") and `gpu_unlock_install_failed` ("the unlock program, its settings and the unlock files could not be added to the driver") — also happen before the driver file is replaced. If the task stops after the test load, an unlock program that does nothing may still be loaded. It goes away the next time the computer starts; it unlocks nothing.

**Success check.** For an update whose image has the rule, the post-update check adds an item, "protection for cards given to a virtual machine (vfio-pci holds those cards and must start before the driver)": vfio-pci must load before gpu_unlock and nvidia. If it does not, the check fails and the task switches back to the saved original automatically (`STOCK_RESTORED`). Whether gpu_unlock loads before nvidia is only recorded. If it does not, the success page says "The settings for the full-speed GPU unlock did not take effect on this computer. The next time the computer starts, the unlock will not happen. The driver still works as usual." Otherwise it says "The full-speed GPU unlock is installed. It takes effect the next time the computer starts."

**Home page reading.** When the merged image carries the rule, Home shows a "Full-speed GPU unlock" reading with one line per target card. The reading is read-only and never triggers anything.

- "<model>: unlocked".
- "<model>: needs a full power-off. Shut the computer down, switch the power off, then turn it on again.".
- "<model>: the unlock is installed. It takes effect the next time the computer starts.".
- "<model>: not unlocked. System log: <kernel log line>", or "<model>: not unlocked. The unlock did not run the last time the computer started." when there is no line.

After a driver reload since the boot, a note adds "The driver was loaded again after this startup. Check the unlock status after the next startup." A restart from the TrueNAS UI may not power the GPU off, so a card can report "needs a full power-off". Shut the host down, cut power, and boot again.

**Isolated GPUs.** The image's rule keeps vfio-pci first, so GPUs isolated for virtual machines stay on vfio-pci.

**Removing the unlock.** Update to any driver without it: an official version without the box ticked, a local row built without the unlock, or the saved original. Local driver rows built with the unlock show "· with full-speed unlock" in the Source column.

**Limits.**

- Turning the NVIDIA driver switch off and on in the TrueNAS settings does not remove the unlock. TrueNAS deletes and re-creates the link `/run/extensions/nvidia.raw` and restarts Docker, but the file at the permanent path stays as it is. To remove the unlock, update to a driver without it (see "Removing the unlock" above).
- The module is unsigned, like the program's `nvidia.ko`. With enforced module signatures neither loads.

## Interrupted tasks

A replacement runs in a host systemd unit and can survive an app-container restart. If the host
restarts, loses power, or the runner ends before recording a terminal result, reconciliation can
mark the task `INTERRUPTED`. The notice at the top of the home page says what the step it stopped on
means, and the task page's details give that step and the task id.

- Stopped while reading the version, saving the original, downloading or building: the driver file on
  the permanent path was not replaced and the driver on the host did not change. Choose a version and
  update again.
- Stopped while unloading the driver modules: the driver file was not replaced, but driver modules
  may already be unloaded.
- Stopped while writing, refreshing or reloading, or during the matching unload, write, refresh or
  reload of a restore: this page cannot tell whether the driver file was replaced, and driver modules
  may be unloaded without having been loaded again.
- Stopped during either module alignment stage: the driver file has already been written.
  Modules may be unloaded without having been loaded again. Reconciliation keeps the stage and
  its separate attempt records; it does not resume the task or start another update automatically.
- Stopped after the test load of an update with the unlock: an unlock program that does nothing may still be loaded. It goes away the next time the computer starts, and the home page says so. It unlocks nothing.
- What to do: check the loaded driver version on the home page and the check records in the task
  details to see the host's current state, then choose a version and update again. If modules did not
  come back and applications cannot use the GPU, check the current image and arrange a maintenance
  window before considering a host restart
  so the system can merge the current sysext image and load its modules again. This is not a
  guarantee of recovery from a damaged or unsuitable image.
- An unsettled task keeps its directory and inputs until a later task finishes with a verified
  replacement or restore. During an idle refresh, the manager releases them automatically only
  after checking that the later task's library image and permanent image still match, its target
  modules are loaded, both driver version readings match, and the host's writable mount and
  read-only properties are reset. A reboot or re-merge is allowed when those readings still match.
  Any retained task with host leftovers blocks release for all tasks and refuses a new update.
- A terminal task whose directory is retained offers Release recovery material. After
  confirmation it runs the same checks immediately and explains any refusal; it cannot force
  release. The state file and log stay as history, including the release time and the later task's
  id. If directory removal fails after the release is recorded, the next idle refresh retries it.
- The `<id>-build` image in the local driver library uses separate space. Releasing task inputs
  keeps that image; delete it separately in the local drivers table when it is no longer needed.

When the GPU is busy, the list appears beside the update button after a fixed-height placeholder within about one second and refreshes silently about every two seconds. The task page shows it below the waiting message. Stop applications marked "Using the GPU now" and the wait continues automatically; terminal notices retain the usage labels and snapshot time if the wait expires. Check again retries the same selection. Cancel waiting ends only the browser check; the server check finishes naturally and an immediate retry may queue. Task waits have no cancellation. Disappeared applications show "✓ Stopped" for about four seconds, or disappear immediately with reduced motion. The manager never stops applications for the user.

GPU-user queries list Docker apps and Incus instances. The manager first calls `container.query` (including its device list), then uses `virt.instance.*` only when the host reports that the first API does not exist. If neither API exists, the instance list is empty. "Using the GPU now" means that container's own processes currently have `/dev/nvidia*` or NVIDIA-driven `/dev/dri` devices open. "Requested only" means GPU configuration exists but no device is open. Only those processes' fd link targets are read; processes outside the list, process names, command lines and environments are not inspected. Any unreadable step is "Unknown", as are instances without reliable member-process information. The list sorts using, unknown and requested-only applications in that order. The task page also shows the GPU names and PCI addresses reported by a read-only `nvidia-smi` query during each post-replacement check, or the read failure reason. This is diagnostic only: it does not decide success or trigger recovery. After a recovery check, the row describes that latest check.


## Logs

- Task logs are at `manager/state/<task-id>.log` in the data directory; the task page shows their
  tail.
- The lines this program writes to `docker logs` are English, one JSON object per line, readable
  directly with `docker logs <container-name>`.
- `task_cleanup` (`task cleanup finished`) is written once when the task directory is deleted.
  Retaining a directory or repeating an already completed cleanup writes no completion line.
  `host_reset` records an observed host change with `task_id` and `step`: `delete_temp_file`,
  `unmount_writable_mount`, or `restore_readonly`. An unchanged host writes no reset line;
  failures are reported separately as `task_cleanup_step_failed` with the step and reason.
