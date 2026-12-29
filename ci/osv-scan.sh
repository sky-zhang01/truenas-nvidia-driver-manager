#!/usr/bin/env bash
# osv-scan.sh — install the pinned osv-scanner and scan lockfiles plus build_kit.
#
# The calling workflow supplies OSV_SCANNER_VERSION; the binary is verified
# against the release SHA256SUMS.
# Temporarily accepted findings live in the repository's osv-scanner.toml, one entry
# per advisory with its reason and revisit date.
set -Eeuo pipefail

: "${OSV_SCANNER_VERSION:?set OSV_SCANNER_VERSION}"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

base="https://github.com/google/osv-scanner/releases/download/${OSV_SCANNER_VERSION}"
cd "${work}"
curl -fsSL --proto '=https' --retry 5 --retry-delay 3 --retry-connrefused \
    --connect-timeout 15 --max-time 300 \
    -o osv-scanner_linux_amd64 "${base}/osv-scanner_linux_amd64"
curl -fsSL --proto '=https' --retry 5 --retry-delay 3 --retry-connrefused \
    --connect-timeout 15 --max-time 300 \
    -o osv-scanner_SHA256SUMS "${base}/osv-scanner_SHA256SUMS"
sha256sum --ignore-missing -c osv-scanner_SHA256SUMS
mkdir "${work}/bin"
install -m 0755 osv-scanner_linux_amd64 "${work}/bin/osv-scanner"

cd "${repo_root}"
lock_rc=0
"${work}/bin/osv-scanner" scan source --config=osv-scanner.toml \
    --lockfile=Cargo.lock --lockfile=web/package-lock.json || lock_rc=$?
if [ "${lock_rc}" -ne 0 ] && [ "${lock_rc}" -ne 1 ]; then
    exit "${lock_rc}"
fi

# Synthesize a Debian 13 dpkg status rootfs from src/build_kit/packages.tsv so
# osv-scanner resolves every binary package against its Debian source package
# and honours osv-scanner.toml exceptions.
rootfs="${work}/build-kit-rootfs"
dpkg_status="${rootfs}/var/lib/dpkg/status"
mkdir -p "${rootfs}/etc" "${rootfs}/var/lib/dpkg"
cat > "${rootfs}/etc/os-release" <<'EOF'
ID=debian
VERSION_ID="13"
VERSION_CODENAME=trixie
EOF

expected_manifest="${work}/build-kit-expected.json"
node - "src/build_kit/packages.tsv" "${dpkg_status}" "${expected_manifest}" <<'NODE'
const fs = require('node:fs');
const [manifestPath, statusPath, expectedPath] = process.argv.slice(2);
const lines = fs.readFileSync(manifestPath, 'utf8').split(/\r?\n/);
const entries = [];
const expected = [];
for (let i = 0; i < lines.length; i += 1) {
  const line = lines[i];
  if (!line || line.startsWith('#')) continue;
  const fields = line.split('\t');
  if (fields.length !== 6 || fields.some((f) => !f)) {
    console.error(`osv-scan: malformed row at ${manifestPath}:${i + 1}`);
    process.exit(1);
  }
  const [, , filename, pkg, ver, url] = fields;
  const poolMatch = url.match(/\/pool\/(?:updates\/)?[^/]+\/[^/]+\/([^/]+)\/([^/]+)$/);
  if (!poolMatch || poolMatch[2] !== filename) {
    console.error(`osv-scan: cannot derive Debian source package at ${manifestPath}:${i + 1}`);
    process.exit(1);
  }
  const src = poolMatch[1];
  const srcVer = /\+b[0-9]+$/.test(ver) ? ver.replace(/\+b[0-9]+$/, '') : ver;
  const stanzas = [
    `Package: ${pkg}`,
    'Status: install ok installed',
    'Architecture: amd64',
  ];
  if (srcVer !== ver) {
    stanzas.push(`Source: ${src} (${srcVer})`);
  } else if (src !== pkg) {
    stanzas.push(`Source: ${src}`);
  }
  stanzas.push(`Version: ${ver}`, '');
  entries.push(stanzas.join('\n'));
  // osv-scanner v2.8.0+ (osv-scalibr#2711) reports source package name with the
  // Debian source version (stripping +bN when Source: <src> (<srcVer>) is set).
  expected.push({ ecosystem: 'Debian:13', name: src, version: srcVer });
}
if (entries.length === 0) {
  console.error(`osv-scan: ${manifestPath} contains no package rows`);
  process.exit(1);
}
fs.writeFileSync(statusPath, `${entries.join('\n')}\n`);
fs.writeFileSync(expectedPath, `${JSON.stringify(expected)}\n`);
NODE

deb_rc=0
"${work}/bin/osv-scanner" scan source --config=osv-scanner.toml \
    --format=json --all-packages \
    --lockfile="dpkg-status:${dpkg_status}" \
    > "${work}/build-kit-osv.json" || deb_rc=$?
if [ "${deb_rc}" -ne 0 ] && [ "${deb_rc}" -ne 1 ]; then
    exit "${deb_rc}"
fi

# Debian's OSV feed exports open upstream CVEs (such as unfixed kernel CVEs on
# source package `linux` via `linux-libc-dev`) that have no Debian 13 fix. Fail
# closed on malformed/incomplete scanner output, on any ecosystem/package/count
# mismatch against packages.tsv, and on any non-unimportant advisory that has a
# fix available in Debian 13.
node - "${work}/build-kit-osv.json" "${expected_manifest}" <<'NODE'
const fs = require('node:fs');
const [reportPath, expectedPath] = process.argv.slice(2);
const expectedList = JSON.parse(fs.readFileSync(expectedPath, 'utf8'));
const keyOf = (ecosystem, name, version) => `${ecosystem}\0${name}\0${version}`;
const formatKey = (key) => {
  const [ecosystem, name, version] = key.split('\0');
  return `${ecosystem} ${name} ${version}`;
};
const expectedCounts = new Map();
for (const item of expectedList) {
  const key = keyOf(item.ecosystem, item.name, item.version);
  expectedCounts.set(key, (expectedCounts.get(key) || 0) + 1);
}
let report;
try {
  report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
} catch (err) {
  console.error(`osv-scan: unreadable Debian OSV JSON output: ${err.message}`);
  process.exit(1);
}
if (!report || !Array.isArray(report.results)) {
  console.error('osv-scan: Debian OSV report is missing results');
  process.exit(1);
}
const actualCounts = new Map();
const findings = new Set();
for (const result of report.results) {
  if (!result || typeof result !== 'object') {
    console.error('osv-scan: Debian OSV report contains a non-object result entry');
    process.exit(1);
  }
  if (result.packages !== undefined && !Array.isArray(result.packages)) {
    console.error('osv-scan: Debian OSV result packages field is not an array');
    process.exit(1);
  }
  for (const entry of result.packages || []) {
    if (!entry || typeof entry !== 'object' || !entry.package || typeof entry.package !== 'object') {
      console.error('osv-scan: Debian OSV report contains a malformed package entry');
      process.exit(1);
    }
    const pkg = entry.package;
    if (
      typeof pkg.ecosystem !== 'string' || pkg.ecosystem.length === 0 ||
      typeof pkg.name !== 'string' || pkg.name.length === 0 ||
      typeof pkg.version !== 'string' || pkg.version.length === 0
    ) {
      console.error('osv-scan: Debian OSV package entry is missing ecosystem, name, or version');
      process.exit(1);
    }
    if (pkg.ecosystem !== 'Debian:13') {
      console.error(`osv-scan: unexpected ecosystem ${pkg.ecosystem} for ${pkg.name} ${pkg.version}`);
      process.exit(1);
    }
    const key = keyOf(pkg.ecosystem, pkg.name, pkg.version);
    actualCounts.set(key, (actualCounts.get(key) || 0) + 1);
    if (entry.groups !== undefined && !Array.isArray(entry.groups)) {
      console.error(`osv-scan: Debian OSV groups field is not an array for ${pkg.name} ${pkg.version}`);
      process.exit(1);
    }
    if (entry.vulnerabilities !== undefined && !Array.isArray(entry.vulnerabilities)) {
      console.error(`osv-scan: Debian OSV vulnerabilities field is not an array for ${pkg.name} ${pkg.version}`);
      process.exit(1);
    }
    const unimportant = new Set();
    for (const group of entry.groups || []) {
      const analysis = group && group.experimental_analysis ? group.experimental_analysis : {};
      for (const [id, meta] of Object.entries(analysis)) {
        if (meta && meta.unimportant === true) unimportant.add(id);
      }
    }
    for (const vuln of entry.vulnerabilities || []) {
      if (!vuln || typeof vuln !== 'object' || typeof vuln.id !== 'string' || vuln.id.length === 0) {
        console.error(`osv-scan: malformed advisory entry on ${pkg.name} ${pkg.version}`);
        process.exit(1);
      }
      if (unimportant.has(vuln.id)) continue;
      if (!Array.isArray(vuln.affected)) {
        console.error(`osv-scan: advisory ${vuln.id} on ${pkg.name} ${pkg.version} is missing affected array`);
        process.exit(1);
      }
      let matchedAffected = false;
      for (const aff of vuln.affected) {
        if (
          !aff || typeof aff !== 'object' ||
          !aff.package || typeof aff.package !== 'object' ||
          typeof aff.package.ecosystem !== 'string' || aff.package.ecosystem.length === 0 ||
          typeof aff.package.name !== 'string' || aff.package.name.length === 0
        ) {
          console.error(`osv-scan: advisory ${vuln.id} on ${pkg.name} ${pkg.version} has malformed affected package`);
          process.exit(1);
        }
        if (aff.package.ecosystem !== pkg.ecosystem || aff.package.name !== pkg.name) continue;
        matchedAffected = true;
        if (aff.ecosystem_specific && aff.ecosystem_specific.urgency === 'unimportant') continue;
        const fixed = [];
        for (const range of aff.ranges || []) {
          for (const ev of range.events || []) {
            if (ev && typeof ev.fixed === 'string' && ev.fixed.length > 0) fixed.push(ev.fixed);
          }
        }
        if (fixed.length > 0) {
          findings.add(`${pkg.name} ${pkg.version}: ${vuln.id} (fixed in ${fixed.join(', ')})`);
        }
      }
      if (!matchedAffected) {
        console.error(`osv-scan: advisory ${vuln.id} on ${pkg.name} ${pkg.version} has no matching affected entry for ${pkg.ecosystem}`);
        process.exit(1);
      }
    }
  }
}
const mismatches = [];
const allKeys = new Set([...expectedCounts.keys(), ...actualCounts.keys()]);
for (const key of [...allKeys].sort()) {
  const exp = expectedCounts.get(key) || 0;
  const act = actualCounts.get(key) || 0;
  if (exp !== act) mismatches.push(`${formatKey(key)}: expected ${exp}, got ${act}`);
}
if (mismatches.length > 0) {
  console.error('osv-scan: Debian 13 package multiset mismatch:');
  for (const line of mismatches) {
    console.error(`  ${line}`);
  }
  process.exit(1);
}
if (findings.size > 0) {
  console.error(`osv-scan: ${findings.size} fixable Debian 13 advisory finding(s) in src/build_kit/packages.tsv:`);
  for (const line of [...findings].sort()) {
    console.error(`  ${line}`);
  }
  process.exit(1);
}
console.log(`osv-scan: ${expectedList.length} Debian 13 build-kit package(s) checked, 0 fixable advisories`);
NODE

exit "${lock_rc}"
