#!/usr/bin/env python3
"""Survey prebuilt Windows .node addons: which DLL do they import the Node-API (napi_*) from?

Decides whether Thaw ever needs load-time IAT patching (designs-windows-dll.md 3.6): addons that import napi_*
from node.exe cannot use thaw_napi.lib unless rebuilt; addons importing from another name (or delay-loading) are noted too.

usage: survey.py [--dir <empty work dir>] [package ...]
Downloads npm tarballs into the work dir (never into the repo), extracts only win32 x64/arm64 .node files, and
scans them with `llvm-readobj --coff-imports`. Nothing downloaded is committed.
"""
import argparse, io, json, os, re, subprocess, sys, tarfile, tempfile, urllib.request

DEFAULT = [
    "bcrypt", "argon2", "better-sqlite3", "sqlite3", "sharp", "@img/sharp-win32-x64", "@napi-rs/canvas-win32-x64-msvc",
    "@node-rs/bcrypt-win32-x64-msvc", "@node-rs/argon2-win32-x64-msvc", "@swc/core-win32-x64-msvc",
    "lightningcss-win32-x64-msvc", "@parcel/watcher-win32-x64", "@napi-rs/image-win32-x64-msvc", "bufferutil",
    "utf-8-validate", "node-pty", "keytar", "canvas", "re2", "cpu-features", "fsevents", "@rollup/rollup-win32-x64-msvc",
    "@oxc-parser/binding-win32-x64-msvc", "@parcel/css-win32-x64-msvc", "@resvg/resvg-js-win32-x64-msvc",
]

def fetch(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        return r.read()

def tarball(pkg):
    meta = json.loads(fetch("https://registry.npmjs.org/" + pkg.replace("/", "%2f") + "/latest"))
    return meta["version"], meta["dist"]["tarball"]

def imports(path):
    text = subprocess.run(["llvm-readobj", "--coff-imports", path], capture_output=True, text=True).stdout
    dll, out = "", []
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("Name: "):
            dll = line[6:].strip()
        elif line.startswith("Symbol: "):
            out.append((dll, re.sub(r" \(\d+\)$", "", line[8:])))
    return out

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir")
    ap.add_argument("packages", nargs="*")
    args = ap.parse_args()
    work = args.dir or tempfile.mkdtemp(prefix="thaw-addon-survey-")
    if os.path.isdir(work) and os.listdir(work):
        sys.exit(f"{work} is not empty")
    os.makedirs(work, exist_ok=True)
    rows = []
    for pkg in args.packages or DEFAULT:
        try:
            version, url = tarball(pkg)
            data = fetch(url)
        except Exception as e:
            rows.append((pkg, "-", "download failed: %s" % e, None)); continue
        found = 0
        with tarfile.open(fileobj=io.BytesIO(data)) as tar:
            for m in tar.getmembers():
                low = m.name.lower()
                if not (m.isfile() and low.endswith(".node") and "win32" in low and ("x64" in low or "arm64" in low or "ia32" not in low)):
                    continue
                dest = os.path.join(work, pkg.replace("/", "_") + "-" + os.path.basename(m.name))
                with open(dest, "wb") as f:
                    f.write(tar.extractfile(m).read())
                imps = imports(dest)
                napi = sorted({(d.lower(), s) for d, s in imps if s.startswith(("napi_", "node_api_"))})
                dlls = sorted({d for d, s in napi})
                rows.append((pkg, version, os.path.basename(m.name), dlls or ["(no napi_ imports; V8/NAN or none)"]))
                found += 1
        if not found:
            rows.append((pkg, version, "no win32 .node in the npm tarball (fetched at install time or in another package)", None))
    from_node = sum(1 for r in rows if r[3] and any(d == "node.exe" for d in r[3]))
    scanned = sum(1 for r in rows if r[3])
    for pkg, version, what, dlls in rows:
        print(f"{pkg}@{version}: {what}" + (f" -> napi imported from {', '.join(dlls)}" if dlls else ""))
    print(f"\nscanned {scanned} addon binaries; {from_node} import napi_* from node.exe (work dir: {work})")

main()
