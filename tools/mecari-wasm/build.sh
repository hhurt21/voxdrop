#!/bin/bash
# Builds mecari_standalone.wasm from a google/mecari checkout.
# usage: build.sh <mecari-checkout-dir> <output-dir> [extra bazel args...]
# Runs inside the google/mecari CI container (clang + bazel preinstalled).
set -euo pipefail

mecari_dir="$(cd "${1:?mecari checkout dir}" && pwd)"
out_dir="${2:?output dir}"
shift 2
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

pkg="${mecari_dir}/mecari/voxdrop_standalone"
mkdir -p "${pkg}" "${out_dir}"
cp -f "${here}/mecari_c_api.cc" "${pkg}/mecari_c_api.cc"
cp -f "${here}/BUILD.bazel" "${pkg}/BUILD"

# Bazel 9 is what google/mecari's own CI uses.
grep -qx '9.x' "${mecari_dir}/.bazelversion" 2>/dev/null || echo "9.x" > "${mecari_dir}/.bazelversion"

# google/mecari builds everything with -fno-exceptions except marisa-trie
# (.bazelrc adds -fexceptions for it). Nothing in Mecari catches its exceptions,
# so ignore them there too: otherwise emscripten emits invoke_* JS imports.
# A throw then traps, which the VoxDrop host treats as "fall back to VOICEVOX".
(cd "${mecari_dir}" && bazel build --config=opt \
  '--per_file_copt=external/.*marisa.*@-fignore-exceptions' \
  --jobs="${BAZEL_JOBS:-2}" --local_resources=memory=HOST_RAM*.75 \
  "$@" //mecari/voxdrop_standalone:mecari_standalone_wasm)

bin="${mecari_dir}/bazel-bin/mecari/voxdrop_standalone/mecari_standalone_wasm"
ls -la "${bin}" >&2
wasm="${bin}/mecari_standalone.wasm"
if [[ ! -s "${wasm}" ]]; then
  echo "mecari_standalone.wasm is missing or empty under ${bin}" >&2
  exit 1
fi
cp -f "${wasm}" "${out_dir}/mecari_standalone.wasm"
chmod 644 "${out_dir}/mecari_standalone.wasm"
ls -l "${out_dir}/mecari_standalone.wasm"
# For THIRD_PARTY_NOTICES.txt, which is written outside this container.
(cd "${mecari_dir}" && bazel info output_base) > "${out_dir}/.bazel_output_base"
