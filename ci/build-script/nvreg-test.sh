#!/usr/bin/env bash
# Docker-free local checks for NVreg modprobe configuration packaging in
# docker/build-driver.sh (also invoked by ci/build-script/test.sh).
set -Eeuo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
BUILD_SCRIPT="${REPO_ROOT}/docker/build-driver.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

passed=0
check() {
    local title="$1"
    shift
    if "$@"; then
        printf 'PASS nvreg-script: %s\n' "${title}"
        passed=$((passed + 1))
    else
        printf 'FAIL nvreg-script: %s\n' "${title}" >&2
        exit 1
    fi
}
rejects() { if "$@"; then return 1; else return 0; fi; }

awk '/^nvreg_install_conf\(\) \{/ { copy=1 } copy { print } copy && /^}/ { copy=0 }' \
    "${BUILD_SCRIPT}" > "${WORK}/functions.sh"
. "${WORK}/functions.sh"
check 'production script defines nvreg_install_conf helper' declare -F nvreg_install_conf >/dev/null

# Verify script wiring and ordering: nvreg_install runs only when NVM_NVREG_CONF=1,
# after MARK and before depmod, without touching /etc/modprobe.d/nvidia.conf or
# containing gpu_unlock/gpu-unlock substrings.
check 'script gates nvreg install on NVM_NVREG_CONF=1' grep -qF 'if [ "${NVM_NVREG_CONF:-}" = 1 ]; then' "${BUILD_SCRIPT}"
check 'script emits NVM:STEP:nvreg_install' grep -qF 'step nvreg_install' "${BUILD_SCRIPT}"
check 'script installs /in/nvm-nvreg.conf to /usr/lib/modprobe.d/nvm-nvreg.conf' \
    grep -qF 'nvreg_install_conf /in/nvm-nvreg.conf /usr/lib/modprobe.d/nvm-nvreg.conf' "${BUILD_SCRIPT}"
check 'script fails with nvreg_install_failed on install error' \
    grep -qF 'fail nvreg_install_failed' "${BUILD_SCRIPT}"
check 'script never writes under /etc/modprobe.d/' \
    bash -c "! grep -v '^[[:space:]]*#' '${BUILD_SCRIPT}' | grep -qF '/etc/modprobe.d/'"

mark_line="$(grep -n '^touch "\${MARK}"$' "${BUILD_SCRIPT}" | head -n 1 | cut -d: -f1)"
nvreg_line="$(grep -n 'step nvreg_install' "${BUILD_SCRIPT}" | head -n 1 | cut -d: -f1)"
depmod_line="$(grep -n '^step depmod$' "${BUILD_SCRIPT}" | head -n 1 | cut -d: -f1)"
check 'nvreg_install runs after MARK and before depmod' \
    test -n "${mark_line}" -a -n "${nvreg_line}" -a -n "${depmod_line}" \
    -a "${nvreg_line}" -gt "${mark_line}" -a "${nvreg_line}" -lt "${depmod_line}"

# Verify filename contains neither gpu_unlock nor gpu-unlock.
check 'conf filename has no gpu_unlock or gpu-unlock substring' \
    bash -c 'case "/usr/lib/modprobe.d/nvm-nvreg.conf" in *gpu_unlock*|*gpu-unlock*) exit 1 ;; *) exit 0 ;; esac'

# Functional tests of nvreg_install_conf.
SRC="${WORK}/in/nvm-nvreg.conf"
DST_ROOT="${WORK}/root"
DST="${DST_ROOT}/usr/lib/modprobe.d/nvm-nvreg.conf"
ETC_CONF="${DST_ROOT}/etc/modprobe.d/nvidia.conf"
mkdir -p "${WORK}/in" "${DST_ROOT}/etc/modprobe.d"
printf 'softdep nvidia pre: vfio-pci\n' > "${ETC_CONF}"
printf '# Written by truenas-nvidia-driver-manager: NVreg module parameters\noptions nvidia NVreg_EnableResizableBar=1 NVreg_DynamicPowerManagement=2\n' > "${SRC}"

check 'installs regular conf file into nested modprobe.d directory' nvreg_install_conf "${SRC}" "${DST}"
check 'installed file matches source bytes exactly' cmp -s "${SRC}" "${DST}"
mode="$(stat -c %a "${DST}" 2>/dev/null || stat -f %Lp "${DST}")"
check 'installed file has mode 0644' test "${mode}" = "644"
check '/etc/modprobe.d/nvidia.conf remains untouched' \
    test "$(cat "${ETC_CONF}")" = 'softdep nvidia pre: vfio-pci'

# Negative checks: missing source, symlink source, directory source must fail closed.
rm -f "${DST}"
check 'refuses missing source file' rejects nvreg_install_conf "${WORK}/in/missing.conf" "${DST}"
check 'missing source leaves no destination file' test ! -e "${DST}"

ln -s "${SRC}" "${WORK}/in/link.conf"
check 'refuses symlink source file' rejects nvreg_install_conf "${WORK}/in/link.conf" "${DST}"
check 'symlink source leaves no destination file' test ! -e "${DST}"

mkdir -p "${WORK}/in/dir.conf"
check 'refuses directory source' rejects nvreg_install_conf "${WORK}/in/dir.conf" "${DST}"
check 'directory source leaves no destination file' test ! -e "${DST}"

printf 'nvreg-test.sh: %s local checks passed\n' "${passed}"
