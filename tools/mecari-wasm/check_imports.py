#!/usr/bin/env python3
"""Lists a .wasm file's imports/exports and fails if anything other than
WASI (wasi_snapshot_preview1) is imported. Standard library only.

usage: check_imports.py <file.wasm> [--require-export NAME ...]
"""
import sys


def leb_u32(buf, pos):
    result = shift = 0
    while True:
        b = buf[pos]
        pos += 1
        result |= (b & 0x7F) << shift
        if b < 0x80:
            return result, pos
        shift += 7


def name(buf, pos):
    n, pos = leb_u32(buf, pos)
    return buf[pos:pos + n].decode("utf-8"), pos + n


def parse(buf):
    if buf[:4] != b"\0asm":
        raise SystemExit("not a wasm file")
    pos = 8
    imports, exports = [], []
    while pos < len(buf):
        sid = buf[pos]
        size, pos = leb_u32(buf, pos + 1)
        end = pos + size
        if sid == 2:  # import section
            count, p = leb_u32(buf, pos)
            for _ in range(count):
                mod, p = name(buf, p)
                field, p = name(buf, p)
                kind = buf[p]
                p += 1
                if kind == 0:      # func: typeidx
                    _, p = leb_u32(buf, p)
                elif kind == 1:    # table: reftype + limits
                    p += 1
                    flags = buf[p]; p += 1
                    _, p = leb_u32(buf, p)
                    if flags & 1:
                        _, p = leb_u32(buf, p)
                elif kind == 2:    # memory: limits
                    flags = buf[p]; p += 1
                    _, p = leb_u32(buf, p)
                    if flags & 1:
                        _, p = leb_u32(buf, p)
                elif kind == 3:    # global: valtype + mut
                    p += 2
                else:
                    raise SystemExit(f"unknown import kind {kind}")
                imports.append((mod, field, "func table memory global".split()[kind]))
        elif sid == 7:  # export section
            count, p = leb_u32(buf, pos)
            for _ in range(count):
                field, p = name(buf, p)
                kind = buf[p]
                _, p = leb_u32(buf, p + 1)
                exports.append((field, kind))
        pos = end
    return imports, exports


def main():
    args = sys.argv[1:]
    if not args:
        raise SystemExit(__doc__)
    path = args[0]
    required = [args[i + 1] for i, a in enumerate(args) if a == "--require-export"]
    with open(path, "rb") as f:
        imports, exports = parse(f.read())
    print(f"imports ({len(imports)}):")
    for mod, field, kind in imports:
        print(f"  {mod}.{field} ({kind})")
    print(f"exports ({len(exports)}):")
    for field, _ in exports:
        print(f"  {field}")
    # emscripten_notify_memory_growth is a no-op notification the host stubs.
    allowed_env = {"emscripten_notify_memory_growth"}
    bad = [i for i in imports
           if i[0] != "wasi_snapshot_preview1"
           and not (i[0] == "env" and i[1] in allowed_env)]
    missing = [r for r in required if r not in {e[0] for e in exports}]
    if bad:
        print(f"FAIL: {len(bad)} non-WASI import(s) (JS glue)")
    if missing:
        print(f"FAIL: missing export(s): {', '.join(missing)}")
    if bad or missing:
        sys.exit(1)
    print("OK: only WASI imports, all required exports present")


if __name__ == "__main__":
    main()
