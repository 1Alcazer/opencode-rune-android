#!/usr/bin/env python3
"""
Stage OpenCode 2.5.1 + Bun 1.4.5 (--smol) + Android zero-root native toolchain
(libopencode_cli.so, libopencode_ctl.so / rish, libopencode_dlfix.so, libopencode_pty.so,
libopencode_rg.so, libadb.so, libbusybox_cli.so) with W^X compliance, 16KB ELF alignment,
zero /data/data/com.termux leaks, and packed assets/opencode-engine.tar.gz.
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tarfile
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
ANDROID_DIR = ROOT / "apps" / "android"
ASSETS_DIR = ANDROID_DIR / "assets"
JNI_DIR = ANDROID_DIR / "jniLibs" / "arm64-v8a"
NATIVE_DIR = ANDROID_DIR / "native"
PREFIX = Path("/data/user/0/com.agy/files/usr")
DEB_CACHE = PREFIX / "tmp" / "opencode-deb-cache"

BUN_DEB_URL = "https://packages-cf.termux.dev/apt/termux-main/pool/main/b/bun/bun_1.4.5_aarch64.deb"
OPENCODE_DEB_URL = "https://packages-cf.termux.dev/apt/termux-main/pool/main/o/opencode/opencode_2.5.1_aarch64.deb"

SONAME_RENAMES: list[tuple[bytes, bytes]] = [
    (b"libz.so.1", b"libz-1.so"),
    (b"libcrypto.so.3", b"libcrypto-3.so"),
    (b"libssl.so.3", b"libssl-3.so"),
    (b"libicudata.so.79", b"libicudata-79.so"),
    (b"libicui18n.so.79", b"libicui18n-79.so"),
    (b"libicuuc.so.79", b"libicuuc-79.so"),
    (b"libbusybox.so.1.38.0", b"libbusybox_1_38_0.so"),
    (b"libbz2.so.1.0", b"libbz2_1_0.so"),
    (b"libzstd.so.1", b"libzstd_1.so"),
    (b"liblzma.so.5", b"liblzma_5.so"),
    (b"libexpat.so.1", b"libexpat_1.so"),
    (b"libxxhash.so.0", b"libxxhash_0.so"),
    (b"libcom_err.so.3", b"libcom_err_3.so"),
    (b"libgssapi_krb5.so.2", b"libgssapi_krb5_2.so"),
    (b"libk5crypto.so.3", b"libk5crypto_3.so"),
    (b"libkrb5.so.3", b"libkrb5_3.so"),
    (b"libkrb5support.so.0", b"libkrb5support_0.so"),
    (b"libglib-2.0.so.0", b"libglib-2.0_0.so"),
    (b"libpcre2-8.so.0", b"libpcre2-8_0.so"),
    (b"libbrotlidec.so.1", b"libbrotlidec_1.so"),
    (b"libbrotlicommon.so.1", b"libbrotlicommon_1.so"),
    (b"libnghttp2.so.14", b"libnghttp2_14.so"),
    (b"libnghttp3.so.9", b"libnghttp3_9.so"),
    (b"libssh2.so.1", b"libssh2_1.so"),
    (b"libidn2.so.0", b"libidn2_0.so"),
    (b"libunistring.so.5", b"libunistring_5.so"),
]

for a, b in SONAME_RENAMES:
    assert len(a) == len(b), f"SONAME length mismatch: {a!r} vs {b!r}"

RUNPATH_PAT = re.compile(
    rb"(?:\$ORIGIN(?:/\.\./lib)?:?|/data/(?:data|user/0)/com\.(?:termux|agy)/+files/[^\x00:]+:?)+"
)
SYS_LIBS = {
    "libc.so", "libm.so", "libdl.so", "liblog.so", "libandroid.so", "libz.so",
    "libOpenSLES.so", "libaaudio.so", "libmediandk.so", "libjnigraphics.so", "libvulkan.so",
}


def download_cached(url: str, name: str) -> Path:
    DEB_CACHE.mkdir(parents=True, exist_ok=True)
    dst = DEB_CACHE / name
    if dst.is_file() and dst.stat().st_size > 1_000_000:
        return dst
    tmp = dst.with_suffix(".deb.tmp")
    print(f"Downloading {url} -> {dst.name}...", flush=True)
    req = urllib.request.Request(url, headers={"User-Agent": "opencode-rune-android/0.0.4"})
    with urllib.request.urlopen(req, timeout=120) as r, open(tmp, "wb") as out:
        shutil.copyfileobj(r, out, 1024 * 1024)
    os.replace(tmp, dst)
    return dst


def patch_elf(path: Path, strip_debug: bool = True) -> None:
    if strip_debug:
        subprocess.run(["llvm-strip", "--strip-unneeded", str(path)], check=False)
    data = bytearray(path.read_bytes())
    if data[:4] != b"\x7fELF" or data[4] != 2:
        raise RuntimeError(f"{path} is not ELF64")

    e_phoff = struct.unpack_from("<Q", data, 32)[0]
    e_phentsize, e_phnum = struct.unpack_from("<HH", data, 54)
    loads: list[tuple[int, int, int]] = []
    dyn_off = dyn_sz = 0
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        p_type, _flags, p_offset, p_vaddr, _paddr, p_filesz, _memsz, _align = struct.unpack_from(
            "<IIQQQQQQ", data, off
        )
        if p_type == 1:
            loads.append((p_vaddr, p_offset, p_filesz))
        elif p_type == 2:
            dyn_off, dyn_sz = p_offset, p_filesz

    def vaddr_to_off(vaddr: int) -> int | None:
        for va, fo, fs in loads:
            if va <= vaddr < va + fs:
                return fo + (vaddr - va)
        return None

    dynstr_off = dynstr_sz = None
    if dyn_off and dyn_sz:
        strtab_va = strsz = 0
        for pos in range(dyn_off, dyn_off + dyn_sz, 16):
            d_tag, d_val = struct.unpack_from("<qQ", data, pos)
            if d_tag == 0:
                break
            if d_tag == 5:
                strtab_va = d_val
            elif d_tag == 10:
                strsz = d_val
        if strtab_va and strsz:
            dynstr_off = vaddr_to_off(strtab_va)
            dynstr_sz = strsz

    if dynstr_off is None or dynstr_sz is None:
        return

    blob = bytes(data[dynstr_off : dynstr_off + dynstr_sz])
    out = bytearray()
    idx = 0
    while idx < len(blob):
        nul = blob.find(b"\x00", idx)
        if nul == -1:
            out.extend(blob[idx:])
            break
        entry = blob[idx:nul]
        replaced = entry
        for old_s, new_s in SONAME_RENAMES:
            if replaced == old_s:
                replaced = new_s
                break
        if b"/data/" in replaced and RUNPATH_PAT.fullmatch(replaced):
            replaced = b"$ORIGIN" + b"\x00" * (len(replaced) - len(b"$ORIGIN"))
        if len(replaced) != len(entry):
            raise RuntimeError(f"ELF .dynstr size changed in {path}: {entry!r} -> {replaced!r}")
        out.extend(replaced)
        out.append(0)
        idx = nul + 1

    assert len(out) == len(blob)
    data[dynstr_off : dynstr_off + dynstr_sz] = out
    path.write_bytes(data)


def compile_native_helpers() -> None:
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    common = ["-O3", "-march=armv8.1-a", "-ffunction-sections", "-fdata-sections", "-Wl,--gc-sections", "-Wl,-z,max-page-size=16384"]

    dlfix_dst = JNI_DIR / "libopencode_dlfix.so"
    subprocess.run(
        ["clang", "-shared", "-fPIC", *common, str(NATIVE_DIR / "opencode_dlfix.c"), "-ldl", "-o", str(dlfix_dst)],
        check=True,
    )
    patch_elf(dlfix_dst)
    dlfix_dst.chmod(0o755)

    cli_dst = JNI_DIR / "libopencode_cli.so"
    subprocess.run(
        ["clang", "-std=c11", "-fPIE", "-pie", *common, str(NATIVE_DIR / "opencode_cli.c"), "-o", str(cli_dst)],
        check=True,
    )
    patch_elf(cli_dst)
    cli_dst.chmod(0o755)

    ctl_dst = JNI_DIR / "libopencode_ctl.so"
    subprocess.run(
        ["clang", "-std=c11", "-fPIE", "-pie", *common, str(NATIVE_DIR / "opencode_ctl.c"), "-o", str(ctl_dst)],
        check=True,
    )
    patch_elf(ctl_dst)
    ctl_dst.chmod(0o755)
    print("Compiled native C helpers: libopencode_dlfix.so, libopencode_cli.so, libopencode_ctl.so")


def stage_tool_closure(execs: dict[Path, str], extra_roots: list[Path]) -> None:
    rename_map = {a.decode(): b.decode() for a, b in SONAME_RENAMES}
    rev_map = {v: k for k, v in rename_map.items()}
    queue: list[Path] = [Path(os.path.realpath(p)) for p in execs] + extra_roots
    seen: set[str] = set()
    lib_files: dict[str, Path] = {}

    while queue:
        cur = queue.pop(0)
        out = subprocess.check_output(["llvm-readelf", "-d", str(cur)], text=True, stderr=subprocess.DEVNULL)
        for m in re.finditer(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", out):
            need = m.group(1)
            orig_need = rev_map.get(need, need)
            target_name = rename_map.get(orig_need, orig_need)
            if orig_need in SYS_LIBS or target_name in seen:
                continue
            seen.add(target_name)
            src = PREFIX / "lib" / orig_need
            if not src.exists():
                raise RuntimeError(f"Missing shared library {src} required by {cur}")
            real = Path(os.path.realpath(src))
            lib_files[target_name] = real
            queue.append(real)

    for src, dst_name in execs.items():
        dst = JNI_DIR / dst_name
        shutil.copy2(Path(os.path.realpath(src)), dst)
        patch_elf(dst)
        dst.chmod(0o755)

    for dst_name, src in sorted(lib_files.items()):
        dst = JNI_DIR / dst_name
        shutil.copy2(src, dst)
        patch_elf(dst)
        dst.chmod(0o755)
    print(f"Staged {len(execs)} binaries and {len(lib_files)} shared dependencies into {JNI_DIR}")


def rewrite_opencode_js(oc_dir: Path) -> None:
    prefix = "/data/data/com.termux/files/usr/lib/opencode/"
    re_from = re.compile(r'\bfrom"/data/data/com\.termux/files/usr/lib/opencode/')
    re_static_imp = re.compile(r'\bimport"/data/data/com\.termux/files/usr/lib/opencode/')
    re_dyn_imp = re.compile(r'\bimport\("/data/data/com\.termux/files/usr/lib/opencode/')
    re_asset = re.compile(r'"/data/data/com\.termux/files/usr/lib/opencode/([^"]+)"')

    rewritten = 0
    for js in oc_dir.glob("*.js"):
        orig = js.read_text(encoding="utf-8")
        if "com.termux" not in orig:
            continue
        txt = re_from.sub('from"./', orig)
        txt = re_static_imp.sub('import"./', txt)
        txt = re_dyn_imp.sub('import("./', txt)
        txt = re_asset.sub(r'(import.meta.dir+"/\1")', txt)
        txt = txt.replace('"/data/data/com.termux/files/usr/tmp"', '(process.env.TMPDIR||"/data/local/tmp")')
        txt = txt.replace('"/data/data/com.termux/files/usr/bin/sh"', '(process.env.SHELL||"/system/bin/sh")')
        if prefix in txt:
            raise RuntimeError(f"Remaining hardcoded Termux path in {js.name}")
        if txt != orig:
            js.write_text(txt, encoding="utf-8")
            rewritten += 1
    print(f"Rewrote hardcoded Termux paths in {rewritten} OpenCode 2.5.1 JS modules")


def pack_opencode_engine(oc_src: Path) -> None:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    out_tgz = ASSETS_DIR / "opencode-engine.tar.gz"
    tmp_tgz = out_tgz.with_suffix(".tar.gz.tmp")
    entries = 0
    raw_bytes = 0

    def norm(ti: tarfile.TarInfo) -> tarfile.TarInfo:
        nonlocal entries, raw_bytes
        entries += 1
        if ti.isreg():
            raw_bytes += ti.size
        ti.uid = 0
        ti.gid = 0
        ti.uname = ""
        ti.gname = ""
        ti.mtime = 1765700000
        ti.mode = 0o755 if ti.isdir() or (ti.mode & 0o111) else 0o644
        return ti

    paths: list[Path] = []
    for dp, dns, fns in os.walk(oc_src, followlinks=False):
        dns.sort()
        fns.sort()
        base = Path(dp)
        paths.extend(base / d for d in dns)
        paths.extend(base / f for f in fns)

    with tarfile.open(tmp_tgz, mode="w:gz", compresslevel=9, format=tarfile.PAX_FORMAT) as tf:
        for p in paths:
            rel = p.relative_to(oc_src).as_posix()
            ti = norm(tf.gettarinfo(str(p), arcname=rel))
            if ti.isreg():
                with open(p, "rb") as fh:
                    tf.addfile(ti, fh)
            else:
                tf.addfile(ti)

    os.replace(tmp_tgz, out_tgz)
    digest = hashlib.sha256(out_tgz.read_bytes()).hexdigest()
    manifest = {
        "schema": 1,
        "upstream": "anomalyco/opencode",
        "version": "2.5.1-r1",
        "bunVersion": "1.4.5",
        "entry": "index.js",
        "sha256": digest,
        "archiveBytes": out_tgz.stat().st_size,
        "unpackedBytes": raw_bytes,
        "entries": entries,
    }
    (ASSETS_DIR / "opencode-engine.manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"Packed {out_tgz.name}: {out_tgz.stat().st_size / (1024*1024):.2f} MiB (unpacked {raw_bytes / (1024*1024):.2f} MiB)")


def stage_all() -> None:
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    # Remove bloated legacy libraries replaced by bun --smol + opencode 2.5.1
    for obsolete in ("libopentui_bun.so", "librust_pty_bun.so", "libopencode_cli.so"):
        p = JNI_DIR / obsolete
        if p.exists():
            p.unlink()
            print(f"Removed legacy {obsolete}")

    bun_deb = download_cached(BUN_DEB_URL, "bun_1.4.5_aarch64.deb")
    oc_deb = download_cached(OPENCODE_DEB_URL, "opencode_2.5.1_aarch64.deb")

    with tempfile.TemporaryDirectory(prefix="oc-stage-") as td_s:
        td = Path(td_s)
        subprocess.run(["dpkg-deb", "-x", str(bun_deb), str(td / "bun")], check=True)
        subprocess.run(["dpkg-deb", "-x", str(oc_deb), str(td / "oc")], check=True)

        bun_src = td / "bun/data/data/com.termux/files/usr/bin/bun"
        bun_dst = JNI_DIR / "libbun.so"
        shutil.copy2(bun_src, bun_dst)
        # Do not strip Bun internals if unneeded; patch .dynstr RUNPATH & ICU SONAMEs cleanly
        patch_elf(bun_dst, strip_debug=False)
        bun_dst.chmod(0o755)

        oc_dir = td / "oc/data/data/com.termux/files/usr/lib/opencode"
        # Prune non-Android binaries (.dll, .dylib, x86_64/glibc opentui .so, 4KB watcher.node)
        for junk in list(oc_dir.glob("*.dylib")) + list(oc_dir.glob("*.dll")) + list(oc_dir.glob("libopentui*")) + list(oc_dir.glob("watcher.node")):
            junk.unlink(missing_ok=True)

        ptys = list(oc_dir.glob("opencode-pty-*"))
        if not ptys:
            raise RuntimeError("opencode-pty binary missing from opencode 2.5.1 deb")
        pty_dst = JNI_DIR / "libopencode_pty.so"
        shutil.copy2(ptys[0], pty_dst)
        patch_elf(pty_dst)
        pty_dst.chmod(0o755)
        for p in ptys:
            p.unlink()

        rewrite_opencode_js(oc_dir)
        pack_opencode_engine(oc_dir)

    compile_native_helpers()

    # Keep Android 16KB-aligned workstation tools (ripgrep, adb, busybox)
    execs = {
        PREFIX / "bin" / "rg": "libopencode_rg.so",
        PREFIX / "bin" / "adb": "libadb.so",
        PREFIX / "bin" / "busybox": "libbusybox_cli.so",
    }
    stage_tool_closure(execs, extra_roots=[JNI_DIR / "libbun.so", JNI_DIR / "libopencode_pty.so"])
    verify_all()


def verify_all() -> None:
    avail = {p.name for p in JNI_DIR.glob("*.so")}
    bad: list[str] = []
    for p in sorted(JNI_DIR.glob("*.so")):
        d = subprocess.check_output(["llvm-readelf", "-d", str(p)], text=True, stderr=subprocess.DEVNULL)
        for line in d.splitlines():
            if ("RUNPATH" in line or "RPATH" in line) and ("com.agy" in line or "com.termux" in line):
                bad.append(f"{p.name}: leaked {line.strip()}")
            m = re.search(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", line)
            if m:
                need = m.group(1)
                if need not in SYS_LIBS and need not in avail and need != "libopencode_android.so":
                    bad.append(f"{p.name}: unresolved NEEDED {need}")
        ph = subprocess.check_output(["llvm-readelf", "-lW", str(p)], text=True, stderr=subprocess.DEVNULL)
        for line in ph.splitlines():
            if line.strip().startswith("LOAD"):
                align = int(line.split()[-1], 16)
                if align < 0x4000:
                    bad.append(f"{p.name}: LOAD p_align={hex(align)} < 0x4000")
    if bad:
        raise RuntimeError("ELF verification failed:\n" + "\n".join(bad))

    # Live Bionic smoke test (extracted engine + jniLibs)
    with tempfile.TemporaryDirectory(prefix="oc-verify-") as td_s:
        td = Path(td_s)
        eng = td / "opencode"
        bin_d = td / "bin"
        eng.mkdir()
        bin_d.mkdir()
        with tarfile.open(ASSETS_DIR / "opencode-engine.tar.gz", "r:gz") as tf:
            tf.extractall(eng, filter="tar")
        (bin_d / "opencode").symlink_to(JNI_DIR / "libopencode_cli.so")
        (bin_d / "opencode-ctl").symlink_to(JNI_DIR / "libopencode_ctl.so")
        (bin_d / "rish").symlink_to(JNI_DIR / "libopencode_ctl.so")
        (bin_d / "awk").symlink_to(JNI_DIR / "libbusybox_cli.so")

        env = os.environ.copy()
        env["LD_LIBRARY_PATH"] = str(JNI_DIR)
        env["OPENCODE_ANDROID_NATIVE_LIB_DIR"] = str(JNI_DIR)
        env["OPENCODE_ANDROID_ENGINE_DIR"] = str(eng)
        env["HOME"] = str(td)
        env["TMPDIR"] = str(td)
        env["PATH"] = f"{bin_d}:{JNI_DIR}:/system/bin"

        ver = subprocess.check_output([str(bin_d / "opencode"), "--version"], env=env, text=True).strip()
        assert "2.5.1" in ver, ver
        subprocess.run([str(bin_d / "rish"), "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
        subprocess.run([str(bin_d / "opencode-ctl"), "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
        rg_ver = subprocess.check_output([str(JNI_DIR / "libopencode_rg.so"), "--version"], env=env, text=True).splitlines()[0]
        adb_ver = subprocess.check_output([str(JNI_DIR / "libadb.so"), "--version"], env=env, text=True).splitlines()[0]
        awk_out = subprocess.check_output([str(bin_d / "awk"), 'BEGIN{print "AWK_OK"}'], env=env, text=True).strip()
        assert awk_out == "AWK_OK"
        print(f"VERIFIED LIVE: {ver} | {rg_ver} | {adb_ver} | rish + opencode-ctl + busybox")


if __name__ == "__main__":
    stage_all()
