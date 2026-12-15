#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.txt for mecari_standalone.wasm.

usage: collect_notices.py <bazel output_base/external> <mecari checkout> <out file>

Copies the license text of google/mecari and of each Bazel module that is
linked into the module. Standard library only.
"""
import glob
import os
import sys

# (display name, Bazel repo prefix, SPDX id as published upstream)
COMPONENTS = [
    ("Subako NLP (google/subako-nlp)", "subako_nlp", "Apache-2.0"),
    ("Gloop (abseil/gloop)", "gloop", "Apache-2.0"),
    ("Abseil C++", "abseil-cpp", "Apache-2.0"),
    ("ICU", "icu", "Unicode-3.0"),
    ("marisa-trie", "marisa-trie", "BSD-2-Clause OR LGPL-2.1-or-later (used under BSD-2-Clause)"),
    ("XZ Utils / liblzma", "xz", "0BSD"),
    ("FlatBuffers", "flatbuffers", "Apache-2.0"),
    ("RE2", "re2", "BSD-3-Clause"),
    ("Protocol Buffers", "protobuf", "BSD-3-Clause"),
    ("xxHash", "xxhash", "BSD-2-Clause"),
    ("libunibreak", "libunibreak", "Zlib"),
    ("Emscripten SDK (libc/libc++/compiler-rt runtime)", "emsdk", "MIT / Apache-2.0 WITH LLVM-exception"),
]

NAMES = ("LICENSE", "LICENSE.txt", "LICENSE.md", "LICENCE", "COPYING", "license.txt")


def find_license(root):
    for n in NAMES:
        p = os.path.join(root, n)
        if os.path.isfile(p):
            return p
    hits = sorted(glob.glob(os.path.join(root, "*", "LICENSE*")))
    return hits[0] if hits else None


def main():
    external, mecari, out = sys.argv[1:4]
    parts = [
        "THIRD PARTY NOTICES for mecari_standalone.wasm (VoxDrop)\n",
        "This WebAssembly module is built from google/mecari "
        "(https://github.com/google/mecari, Apache-2.0) plus a small C-ABI wrapper "
        "from VoxDrop. The Mecari model files it loads are released by Google "
        "under Apache-2.0.\n",
    ]
    sections = [("Mecari (google/mecari)", mecari, "Apache-2.0")]
    for name, prefix, spdx in COMPONENTS:
        dirs = sorted(d for d in glob.glob(os.path.join(external, prefix + "*"))
                      if os.path.basename(d).split("+")[0] == prefix and os.path.isdir(d))
        sections.append((name, dirs[0] if dirs else None, spdx))
    for name, root, spdx in sections:
        parts.append("=" * 78 + f"\n{name}\nLicense: {spdx}\n" + "=" * 78 + "\n")
        lic = find_license(root) if root else None
        if lic:
            with open(lic, encoding="utf-8", errors="replace") as f:
                parts.append(f.read().rstrip() + "\n")
        else:
            print(f"warning: no license file found for {name}", file=sys.stderr)
            parts.append(f"(License text: see the upstream project; SPDX {spdx}.)\n")
    with open(out, "w", encoding="utf-8") as f:
        f.write("\n".join(parts))
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
