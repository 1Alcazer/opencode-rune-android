#!/usr/bin/env python3
"""
Stage OpenCode 2.6.1 + Bun 1.4.5 (--smol) + Android zero-root native toolchain
(libopencode_cli.so, libopencode_ctl.so / rish, libopencode_dlfix.so, libopencode_pty.so,
libopencode_rg.so, libadb.so, libbusybox_cli.so) with W^X compliance, 16KB ELF alignment,
RELRO/BIND_NOW hardening, zero /data/data/com.termux leaks, and Zstd-19 packed engine archive.

Supports both local Termux/ARM64 Android builds and cross-compile GitHub Actions CI (`--ci`).
"""

from __future__ import annotations

import argparse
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
import zipfile

ROOT = Path(__file__).resolve().parents[3]
ANDROID_DIR = ROOT / "apps" / "android"
ASSETS_DIR = ANDROID_DIR / "assets"
JNI_DIR = ANDROID_DIR / "jniLibs" / "arm64-v8a"
NATIVE_DIR = ANDROID_DIR / "native"

DEFAULT_PREFIX = Path(os.environ.get("PREFIX", "/data/user/0/com.agy/files/usr"))
CACHE_DIR = Path(os.environ.get("OPENCODE_STAGE_CACHE", str(Path.home() / ".cache" / "opencode-android")))

BUN_DEB_URL = "https://packages-cf.termux.dev/apt/termux-main/pool/main/b/bun/bun_1.4.5_aarch64.deb"
OPENCODE_POOL_URL = "https://packages-cf.termux.dev/apt/termux-main/pool/main/o/opencode/"
OPENCODE_DEB_URL_FALLBACK = "https://packages-cf.termux.dev/apt/termux-main/pool/main/o/opencode/opencode_2.6.6_aarch64.deb"


def resolve_latest_opencode_deb() -> tuple[str, str]:
    """Discover latest opencode_*_aarch64.deb from Termux pool so CI never breaks on 404 bumps."""
    try:
        req = urllib.request.Request(OPENCODE_POOL_URL, headers={"User-Agent": "opencode-rune-android/0.0.1"})
        html = urllib.request.urlopen(req, timeout=30).read().decode("utf-8", "ignore")
        debs = sorted(set(re.findall(r"opencode_([0-9][^\"]*)_aarch64\.deb", html)))
        if debs:
            def ver_key(v: str) -> tuple:
                return tuple(int(x) if x.isdigit() else 0 for x in re.split(r"[.\-+~]", v))
            latest = sorted(debs, key=ver_key)[-1]
            return f"{OPENCODE_POOL_URL}opencode_{latest}_aarch64.deb", latest
    except Exception as e:
        print(f"Pool discovery warning ({e}); using fallback {OPENCODE_DEB_URL_FALLBACK}", flush=True)
    return OPENCODE_DEB_URL_FALLBACK, "2.6.6"

# Verified v0.0.1 release APK used in --ci mode strictly for the prebuilt ARM64 tool closure
# (ripgrep, adb, busybox, ICU 79, protobuf, abseil) — all C helpers, Bun, and OpenCode JS are fresh.
BASELINE_APK_URL = "https://github.com/1Alcazer/opencode-rune-android/releases/download/v0.0.1-android-arm64/opencode-rune-arm64.apk"
BASELINE_APK_SHA256 = "b6b29f226e3dc30b3fe66db64ec2138995652e68f417065b6280a56fbda407a1"

ENGINE_VERSION = "2.6.1-r3"
BUN_VERSION = "1.4.5"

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
    "libc++_shared.so",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def download_cached(url: str, name: str, expected_sha256: str | None = None) -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    dst = CACHE_DIR / name
    if dst.is_file() and dst.stat().st_size > 1_000_000:
        if not expected_sha256 or sha256_file(dst) == expected_sha256:
            return dst
        print(f"Cached {dst.name} failed SHA-256 check; re-downloading...", flush=True)
        dst.unlink(missing_ok=True)
    tmp = dst.with_suffix(dst.suffix + ".tmp")
    print(f"Downloading {url} -> {dst.name}...", flush=True)
    req = urllib.request.Request(url, headers={"User-Agent": "opencode-rune-android/0.0.1"})
    with urllib.request.urlopen(req, timeout=180) as r, open(tmp, "wb") as out:
        shutil.copyfileobj(r, out, 1024 * 1024)
    if expected_sha256:
        got = sha256_file(tmp)
        if got != expected_sha256:
            tmp.unlink(missing_ok=True)
            raise RuntimeError(f"SHA-256 mismatch for {name}: got {got}, expected {expected_sha256}")
    os.replace(tmp, dst)
    return dst


def resolve_toolchain(ci: bool) -> tuple[str, str, str]:
    ndk = os.environ.get("ANDROID_NDK_HOME")
    if ci and ndk:
        tc = Path(ndk) / "toolchains/llvm/prebuilt/linux-x86_64/bin"
        return (
            str(tc / "aarch64-linux-android26-clang"),
            str(tc / "llvm-strip"),
            str(tc / "llvm-readelf"),
        )
    return (
        shutil.which("clang") or "clang",
        shutil.which("llvm-strip") or "llvm-strip",
        shutil.which("llvm-readelf") or "llvm-readelf",
    )


def patch_elf(path: Path, llvm_strip: str, strip_all: bool = True) -> None:
    if strip_all:
        subprocess.run(
            [llvm_strip, "--strip-all", "--remove-section=.comment", "--remove-section=.note.gnu.gold-version", str(path)],
            check=False,
        )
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


def compile_native_helpers(clang: str, llvm_strip: str) -> None:
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    common = [
        "-O2",
        "-march=armv8.1-a",
        "-fstack-protector-strong",
        "-D_FORTIFY_SOURCE=2",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wl,--gc-sections",
        "-Wl,--as-needed",
        "-Wl,-z,max-page-size=16384",
        "-Wl,-z,common-page-size=16384",
        "-Wl,-z,relro",
        "-Wl,-z,now",
        "-Wl,-z,noexecstack",
    ]

    for src_name, dst_name, extra in (
        ("opencode_dlfix.c", "libopencode_dlfix.so", ["-shared", "-fPIC", "-ldl"]),
        ("opencode_cli.c", "libopencode_cli.so", ["-std=c11", "-fPIE", "-pie"]),
        ("opencode_ctl.c", "libopencode_ctl.so", ["-std=c11", "-fPIE", "-pie"]),
    ):
        dst = JNI_DIR / dst_name
        subprocess.run([clang, *extra, *common, str(NATIVE_DIR / src_name), "-o", str(dst)], check=True)
        patch_elf(dst, llvm_strip, strip_all=True)
        dst.chmod(0o755)
    print("Compiled hardened C helpers: libopencode_dlfix.so, libopencode_cli.so, libopencode_ctl.so")


def stage_tool_closure_from_prefix(execs: dict[Path, str], extra_roots: list[Path], llvm_strip: str, llvm_readelf: str) -> None:
    rename_map = {a.decode(): b.decode() for a, b in SONAME_RENAMES}
    rev_map = {v: k for k, v in rename_map.items()}
    queue: list[Path] = [Path(os.path.realpath(p)) for p in execs] + extra_roots
    seen: set[str] = set()
    lib_files: dict[str, Path] = {}

    while queue:
        cur = queue.pop(0)
        out = subprocess.check_output([llvm_readelf, "-d", str(cur)], text=True, stderr=subprocess.DEVNULL)
        for m in re.finditer(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", out):
            need = m.group(1)
            orig_need = rev_map.get(need, need)
            target_name = rename_map.get(orig_need, orig_need)
            if orig_need in SYS_LIBS or target_name in seen:
                continue
            seen.add(target_name)
            src = DEFAULT_PREFIX / "lib" / orig_need
            if not src.exists():
                raise RuntimeError(f"Missing shared library {src} required by {cur}")
            real = Path(os.path.realpath(src))
            lib_files[target_name] = real
            queue.append(real)

    for src, dst_name in execs.items():
        dst = JNI_DIR / dst_name
        shutil.copy2(Path(os.path.realpath(src)), dst)
        patch_elf(dst, llvm_strip, strip_all=True)
        dst.chmod(0o755)

    for dst_name, src in sorted(lib_files.items()):
        dst = JNI_DIR / dst_name
        shutil.copy2(src, dst)
        patch_elf(dst, llvm_strip, strip_all=True)
        dst.chmod(0o755)
    print(f"Staged {len(execs)} binaries and {len(lib_files)} shared dependencies into {JNI_DIR}")


def stage_tool_closure_from_baseline(llvm_strip: str) -> None:
    apk = download_cached(BASELINE_APK_URL, "opencode-rune-v0.0.1-baseline.apk", BASELINE_APK_SHA256)
    skip = {"libopencode_android.so", "libc++_shared.so", "libbun.so", "libopencode_pty.so",
            "libopencode_cli.so", "libopencode_ctl.so", "libopencode_dlfix.so"}
    count = 0
    with zipfile.ZipFile(apk) as z:
        for info in z.infolist():
            if not info.filename.startswith("lib/arm64-v8a/") or not info.filename.endswith(".so"):
                continue
            name = Path(info.filename).name
            if name in skip:
                continue
            dst = JNI_DIR / name
            dst.write_bytes(z.read(info.filename))
            patch_elf(dst, llvm_strip, strip_all=True)
            dst.chmod(0o755)
            count += 1
    print(f"Staged and stripped {count} verified ARM64 tool/runtime libraries from SHA-256-pinned v0.0.1 baseline")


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
    print(f"Rewrote hardcoded Termux paths in {rewritten} OpenCode 2.6.1 JS modules")


def prune_opencode_dir(oc_dir: Path) -> None:
    # Prune non-Android binaries, unused Web/TUI bundles, source maps, declarations, docs, and tests.
    prune_globs = (
        "*.dylib", "*.dll", "libopentui*", "watcher.node",
        "bun-app-archive-*.bin", "tree-sitter-*.wasm", "photon_rs_bg-*.wasm",
        "*.mp3", "*.scm", "parser.worker*.js", "photon-worker.js", "claude-folder-worker.js",
        "*.map", "*.d.ts", "*.d.mts", "*.d.cts", "*.md", "LICENSE*", "CHANGELOG*", "README*",
    )
    removed = 0
    for pat in prune_globs:
        for junk in oc_dir.rglob(pat):
            if junk.is_file():
                junk.unlink(missing_ok=True)
                removed += 1
    for dir_name in ("test", "tests", "__tests__", "docs"):
        for d in list(oc_dir.rglob(dir_name)):
            if d.is_dir():
                shutil.rmtree(d, ignore_errors=True)
                removed += 1
    print(f"Pruned {removed} non-runtime files/dirs from OpenCode {ENGINE_VERSION.split('-')[0]} engine")


def inject_gc_and_trim_shim(oc_dir: Path) -> None:
    # Trim transient models.dev JSON parse heap after boot settlement AND respond to SIGUSR2
    # sent from Android onTrimMemory() with immediate Bun.gc(true) — zero HTTP/socket overhead.
    idx_js = oc_dir / "index.js"
    idx_txt = idx_js.read_text(encoding="utf-8")
    gc_shim = (
        'if(typeof Bun!=="undefined"&&typeof Bun.gc==="function"){'
        'setTimeout(()=>{try{Bun.gc(true)}catch{}},6000).unref?.();'
        'if(typeof process!=="undefined"&&typeof process.on==="function"){'
        'try{process.on("SIGUSR2",()=>{try{Bun.gc(true)}catch{}})}catch{}}'
        '}\n'
    )
    if "SIGUSR2" not in idx_txt:
        lines = idx_txt.splitlines(keepends=True)
        lines.insert(1 if lines and lines[0].startswith("#!") else 0, gc_shim)
        idx_js.write_text("".join(lines), encoding="utf-8")


def pack_opencode_engine(oc_src: Path) -> None:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    # Remove any previous engine archive so .tar.gz and .tar.zst never coexist
    for old in (ASSETS_DIR / "opencode-engine.tar.gz", ASSETS_DIR / "opencode-engine.tar.zst"):
        old.unlink(missing_ok=True)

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

    zstd_bin = shutil.which("zstd")
    if zstd_bin:
        out_arc = ASSETS_DIR / "opencode-engine.tar.zst"
        with tempfile.TemporaryDirectory(prefix="oc-pack-") as td_s:
            tmp_tar = Path(td_s) / "engine.tar"
            with tarfile.open(tmp_tar, mode="w", format=tarfile.PAX_FORMAT) as tf:
                for p in paths:
                    rel = p.relative_to(oc_src).as_posix()
                    ti = norm(tf.gettarinfo(str(p), arcname=rel))
                    if ti.isreg():
                        with open(p, "rb") as fh:
                            tf.addfile(ti, fh)
                    else:
                        tf.addfile(ti)
            tmp_zst = out_arc.with_suffix(".tar.zst.tmp")
            subprocess.run([zstd_bin, "-19", "--ultra", "-T0", "-f", "-q", str(tmp_tar), "-o", str(tmp_zst)], check=True)
            os.replace(tmp_zst, out_arc)
        fmt = "tar.zst"
    else:
        out_arc = ASSETS_DIR / "opencode-engine.tar.gz"
        tmp_tgz = out_arc.with_suffix(".tar.gz.tmp")
        with tarfile.open(tmp_tgz, mode="w:gz", compresslevel=9, format=tarfile.PAX_FORMAT) as tf:
            for p in paths:
                rel = p.relative_to(oc_src).as_posix()
                ti = norm(tf.gettarinfo(str(p), arcname=rel))
                if ti.isreg():
                    with open(p, "rb") as fh:
                        tf.addfile(ti, fh)
                else:
                    tf.addfile(ti)
        os.replace(tmp_tgz, out_arc)
        fmt = "tar.gz"

    digest = sha256_file(out_arc)
    manifest = {
        "schema": 2,
        "upstream": "anomalyco/opencode",
        "version": ENGINE_VERSION,
        "bunVersion": BUN_VERSION,
        "format": fmt,
        "asset": out_arc.name,
        "entry": "index.js",
        "sha256": digest,
        "archiveBytes": out_arc.stat().st_size,
        "unpackedBytes": raw_bytes,
        "entries": entries,
    }
    (ASSETS_DIR / "opencode-engine.manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"Packed {out_arc.name} ({fmt}): {out_arc.stat().st_size / (1024*1024):.2f} MiB (unpacked {raw_bytes / (1024*1024):.2f} MiB, {entries} entries)")


def verify_all(llvm_readelf: str, ci: bool) -> None:
    avail = {p.name for p in JNI_DIR.glob("*.so")}
    bad: list[str] = []
    for p in sorted(JNI_DIR.glob("*.so")):
        d = subprocess.check_output([llvm_readelf, "-d", str(p)], text=True, stderr=subprocess.DEVNULL)
        for line in d.splitlines():
            if ("RUNPATH" in line or "RPATH" in line) and ("com.agy" in line or "com.termux" in line):
                bad.append(f"{p.name}: leaked {line.strip()}")
            m = re.search(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", line)
            if m:
                need = m.group(1)
                if need not in SYS_LIBS and need not in avail and need != "libopencode_android.so":
                    bad.append(f"{p.name}: unresolved NEEDED {need}")
        ph = subprocess.check_output([llvm_readelf, "-lW", str(p)], text=True, stderr=subprocess.DEVNULL)
        for line in ph.splitlines():
            if line.strip().startswith("LOAD"):
                align = int(line.split()[-1], 16)
                if align < 0x4000:
                    bad.append(f"{p.name}: LOAD p_align={hex(align)} < 0x4000")
    if bad:
        raise RuntimeError("ELF verification failed:\n" + "\n".join(bad))
    print(f"ELF verification PASSED for {len(avail)} staged libraries (all PT_LOAD >= 0x4000, zero leaks)")

    if ci:
        return

    # Live Bionic smoke test on ARM64 Android host
    arc = ASSETS_DIR / "opencode-engine.tar.zst"
    is_zst = arc.is_file()
    if not is_zst:
        arc = ASSETS_DIR / "opencode-engine.tar.gz"
    with tempfile.TemporaryDirectory(prefix="oc-verify-") as td_s:
        td = Path(td_s)
        eng = td / "opencode"
        bin_d = td / "bin"
        eng.mkdir()
        bin_d.mkdir()
        if is_zst:
            raw_tar = td / "engine.tar"
            subprocess.run(["zstd", "-d", "-q", str(arc), "-o", str(raw_tar)], check=True)
            with tarfile.open(raw_tar, "r:") as tf:
                tf.extractall(eng, filter="tar")
        else:
            with tarfile.open(arc, "r:gz") as tf:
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
        assert "2.6" in ver, ver
        subprocess.run([str(bin_d / "rish"), "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
        subprocess.run([str(bin_d / "opencode-ctl"), "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
        rg_ver = subprocess.check_output([str(JNI_DIR / "libopencode_rg.so"), "--version"], env=env, text=True).splitlines()[0]
        adb_ver = subprocess.check_output([str(JNI_DIR / "libadb.so"), "--version"], env=env, text=True).splitlines()[0]
        awk_out = subprocess.check_output([str(bin_d / "awk"), 'BEGIN{print "AWK_OK"}'], env=env, text=True).strip()
        assert awk_out == "AWK_OK"
        print(f"VERIFIED LIVE: {ver} | {rg_ver} | {adb_ver} | rish + opencode-ctl + busybox")


def stage_all(ci: bool) -> None:
    global ENGINE_VERSION
    clang, llvm_strip, llvm_readelf = resolve_toolchain(ci)
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    for obsolete in ("libopentui_bun.so", "librust_pty_bun.so", "libopencode_cli.so"):
        p = JNI_DIR / obsolete
        if p.exists():
            p.unlink()

    bun_deb = download_cached(BUN_DEB_URL, "bun_1.4.5_aarch64.deb")
    oc_url, oc_ver = resolve_latest_opencode_deb()
    ENGINE_VERSION = f"{oc_ver}-r3"
    print(f"Resolved OpenCode upstream deb: {oc_url} (engine stamp={ENGINE_VERSION})", flush=True)
    oc_deb = download_cached(oc_url, f"opencode_{oc_ver}_aarch64.deb")

    with tempfile.TemporaryDirectory(prefix="oc-stage-") as td_s:
        td = Path(td_s)
        subprocess.run(["dpkg-deb", "-x", str(bun_deb), str(td / "bun")], check=True)
        subprocess.run(["dpkg-deb", "-x", str(oc_deb), str(td / "oc")], check=True)

        bun_src = td / "bun/data/data/com.termux/files/usr/bin/bun"
        bun_dst = JNI_DIR / "libbun.so"
        shutil.copy2(bun_src, bun_dst)
        # Never strip Bun internals; only patch .dynstr RUNPATH & ICU SONAMEs cleanly.
        patch_elf(bun_dst, llvm_strip, strip_all=False)
        bun_dst.chmod(0o755)

        oc_dir = td / "oc/data/data/com.termux/files/usr/lib/opencode"
        ptys = list(oc_dir.glob("opencode-pty-*"))
        if not ptys:
            raise RuntimeError("opencode-pty binary missing from opencode deb")
        pty_dst = JNI_DIR / "libopencode_pty.so"
        shutil.copy2(ptys[0], pty_dst)
        patch_elf(pty_dst, llvm_strip, strip_all=True)
        pty_dst.chmod(0o755)
        for p in ptys:
            p.unlink()

        prune_opencode_dir(oc_dir)
        rewrite_opencode_js(oc_dir)
        inject_gc_and_trim_shim(oc_dir)
        pack_opencode_engine(oc_dir)

    compile_native_helpers(clang, llvm_strip)
    if ci:
        stage_tool_closure_from_baseline(llvm_strip)
    else:
        execs = {
            DEFAULT_PREFIX / "bin" / "rg": "libopencode_rg.so",
            DEFAULT_PREFIX / "bin" / "adb": "libadb.so",
            DEFAULT_PREFIX / "bin" / "busybox": "libbusybox_cli.so",
        }
        stage_tool_closure_from_prefix(execs, [JNI_DIR / "libbun.so", JNI_DIR / "libopencode_pty.so"], llvm_strip, llvm_readelf)

    verify_all(llvm_readelf, ci=ci)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--ci", action="store_true", help="Cross-stage on x86_64 Linux CI using ANDROID_NDK_HOME")
    args = ap.parse_args()
    stage_all(ci=args.ci)


if __name__ == "__main__":
    main()
