#!/usr/bin/env bash
# prepare-env.sh — the pinned build environment of the build script tests.
#
# Pulls the official Debian image pinned by its index digest, verifies the
# local image ID (a classic image store reports the per-platform ID, a
# containerd-backed store the index digest; both name the same pinned amd64
# content), and fetches every manifest package into NVM_BUILD_KIT via
# tools/build-kit.sh.
set -Eeuo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"
NVM_BUILD_KIT="${NVM_BUILD_KIT:?set NVM_BUILD_KIT}"

image_ref="debian@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979"
expected="sha256:f1952adcbdce8c2687d152ce5685ae0e541bdbd73963e8a255f8f629ebf71b23"
index_digest="sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979"
actual=""
if ! actual="$(docker image inspect -f '{{.Id}}' "${image_ref}" 2>/dev/null)"; then
    docker pull --platform linux/amd64 "${image_ref}"
    actual="$(docker image inspect -f '{{.Id}}' "${image_ref}")"
fi
case "${actual}" in
    "${expected}" | "${index_digest}") ;;
    *) { echo "unexpected local image ID ${actual}; expected ${expected}" >&2; exit 1; } ;;
esac
mkdir -p "${NVM_BUILD_KIT}"
bash tools/build-kit.sh fetch "${NVM_BUILD_KIT}"
