#!/usr/bin/env python3
"""CI-compatible Android ARM64 engine staging for OpenCode Rune.

Unlike stage_opencode.py (which expects a local Termux prefix at
/data/user/0/com.agy/files/usr), this script only needs:
  - an Android NDK (ANDROID_NDK_HOME / ANDROID_NDK_ROOT) for clang + llvm tools
  - `dpkg-deb` (preinstalled on Ubuntu runners) to unpack the OpenCode deb
  - network access to download the OpenCode 2.5.1 Termux deb and the already
    verified prebuilt Bionic tool libraries (bun, pty, rg, adb, busybox + deps)
    from the previous release APK.

It rebuilds the three tiny C helpers (libopencode_cli.so, libopencode_ctl.so,
libopencode_dlfix.so), rewrites and packs the OpenCode 2.5.1 JS engine, and
verifies 16 KB ELF alignment / RUNPATH / NEEDED closure.
"""

from __future__ import annotations

import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stage_opencode as legacy  # noqa: E402

ROOT = legacy.ROOT
ANDROID_DIR = legacy.ANDROID_DIR
ASSETS_DIR = legacy.ASSETS_DIR
JNI_DIR = legacy.JNI_DIR
NATIVE_DIR = legacy.NATIVE_DIR

OPENCODE_DEB_URL = legacy.OPENCODE_DEB_URL
PREVIOUS_APK_URL = (
    "https://github.com/1Alcazer/opencode-rune-android/releases/download/"
    "v0.0.4-android-arm64/opencode-rune-arm64.apk"
)
CACHE_DIR = Path(
    os.environ.get("OPENCODE_STAGE_CACHE", str(Path.home() / ".cache" / "opencode-android"))
)

# Prebuilt Bionic ARM64 libraries reused from the previous verified release APK.
REUSED_FROM_APK = {
    "libbun.so",
    "libopencode_pty.so",
    "libopencode_rg.so",
    "libadb.so",
    "libbusybox_cli.so",
    "libpcre2-8_0.so",
    "libz-1.so",
    "libcrypto-3.so",
    "libssl-3.so",
    "libicudata-79.so",
    "libicui18n-79.so",
    "libicuuc-79.so",
    "libbusybox_1_38_0.so",
    "libbz2_1_0.so",
    "libzstd-1.so",
    "liblzma_5.so",
    "libexpat-1.so",
    "libxxhash_0.so",
    "libcom_err_3.so",
    "libgssapi_krb5_2.so",
    "libk5crypto_3.so",
    "libkrb5_3.so",
    "libkrb5support_0.so",
    "libglib-2.0_0.so",
    "libbrotlidec-1.so",
    "libbrotlicommon-1.so",
    "libnghttp2_14.so",
    "libnghttp3-9.so",
    "libssh2_1.so",
    "libidn2_0.so",
    "libunistring_5.so",
    "libandroid-support.so",
    "libiconv.so",
    "liblz4.so",
    "libresolv.so",
}
# Skip the libraries we rebuild ourselves.
REBUILT = {
    "libopencode_android.so",
    "libc++_shared.so",
    "libopencode_cli.so",
    "libopencode_ctl.so",
    "libopencode_dlfix.so",
}


def download_cached(url: str, name: str, min_bytes: int = 100_000) -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    dst = CACHE_DIR / name
    if dst.is_file() and dst.stat().st_size > min_bytes:
        return dst
    tmp = dst.with_suffix(dst.suffix + ".tmp")
    print(f"Downloading {url} -> {dst.name}...", flush=True)
    req = urllib.request.Request(url, headers={"User-Agent": "opencode-rune-android-ci/0.0.5"})
    with urllib.request.urlopen(req, timeout=300) as r, open(tmp, "wb") as out:
        shutil.copyfileobj(r, out, 1024 * 1024)
    os.replace(tmp, dst)
    return dst


def find_ndk() -> Path:
    for key in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "ANDROID_NDK"):
        val = os.environ.get(key)
        if val and Path(val).is_dir():
            return Path(val)
    raise RuntimeError("Android NDK not found (set ANDROID_NDK_HOME)")


def compile_native_helpers(ndk: Path) -> None:
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    host_tag = "linux-x86_64"
    toolchain = ndk / "toolchains" / "llvm" / "prebuilt" / host_tag / "bin"
    clang = toolchain / "aarch64-linux-android26-clang"
    if not clang.is_file():
        raise RuntimeError(f"missing NDK clang: {clang}")
    os.environ["PATH"] = f"{toolchain}:{os.environ.get('PATH', '')}"

    common = [
        "-O3",
        "-march=armv8.1-a",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wl,--gc-sections",
        "-Wl,-z,max-page-size=16384",
    ]
    build = [
        (["-shared", "-fPIC", *common, str(NATIVE_DIR / "opencode_dlfix.c"), "-ldl"], "libopencode_dlfix.so"),
        (["-std=c11", "-fPIE", "-pie", *common, str(NATIVE_DIR / "opencode_cli.c")], "libopencode_cli.so"),
        (["-std=c11", "-fPIE", "-pie", *common, str(NATIVE_DIR / "opencode_ctl.c")], "libopencode_ctl.so"),
    ]
    for flags, name in build:
        dst = JNI_DIR / name
        subprocess.run([str(clang), *flags, "-o", str(dst)], check=True)
        legacy.patch_elf(dst)
        dst.chmod(0o755)
    print("Compiled native C helpers with NDK clang")


def stage_engine_from_deb() -> None:
    oc_deb = download_cached(OPENCODE_DEB_URL, "opencode_2.5.1_aarch64.deb", 1_000_000)
    with tempfile.TemporaryDirectory(prefix="oc-ci-stage-") as td_s:
        td = Path(td_s)
        subprocess.run(["dpkg-deb", "-x", str(oc_deb), str(td / "oc")], check=True)
        oc_dir = td / "oc/data/data/com.termux/files/usr/lib/opencode"
        if not (oc_dir / "index.js").is_file():
            raise RuntimeError(f"opencode deb extraction failed: {oc_dir}")
        for junk in (
            list(oc_dir.glob("*.dylib"))
            + list(oc_dir.glob("*.dll"))
            + list(oc_dir.glob("libopentui*"))
            + list(oc_dir.glob("watcher.node"))
            + list(oc_dir.glob("opencode-pty-*"))
        ):
            junk.unlink(missing_ok=True)
        legacy.rewrite_opencode_js(oc_dir)
        legacy.pack_opencode_engine(oc_dir)
    _ = hashlib  # keep import for parity with stage_opencode


def stage_prebuilt_tools() -> None:
    apk = download_cached(PREVIOUS_APK_URL, "opencode-rune-v0.0.4-arm64.apk", 20_000_000)
    copied = 0
    missing: list[str] = []
    with zipfile.ZipFile(apk) as zf:
        names = set(zf.namelist())
        for lib in sorted(REUSED_FROM_APK):
            entry = f"lib/arm64-v8a/{lib}"
            if entry not in names:
                missing.append(lib)
                continue
            dst = JNI_DIR / lib
            if dst.exists():
                continue
            with zf.open(entry) as src, open(dst, "wb") as out:
                shutil.copyfileobj(src, out)
            dst.chmod(0o755)
            copied += 1
    if missing:
        print("Note: libraries absent from previous APK: " + ", ".join(missing))
    print(f"Staged {copied} prebuilt Bionic libraries from v0.0.4 APK")


def verify_jni() -> None:
    toolchain_bin = str(Path(os.environ.get("ANDROID_NDK_HOME", "")) / "toolchains/llvm/prebuilt/linux-x86_64/bin")
    if toolchain_bin not in os.environ.get("PATH", ""):
        os.environ["PATH"] = f"{toolchain_bin}:{os.environ.get('PATH', '')}"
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
                if need not in legacy.SYS_LIBS and need not in avail and need != "libopencode_android.so":
                    bad.append(f"{p.name}: unresolved NEEDED {need}")
        ph = subprocess.check_output(["llvm-readelf", "-lW", str(p)], text=True, stderr=subprocess.DEVNULL)
        for line in ph.splitlines():
            if line.strip().startswith("LOAD"):
                align = int(line.split()[-1], 16)
                if align < 0x4000:
                    bad.append(f"{p.name}: LOAD p_align={hex(align)} < 0x4000")
    if bad:
        raise RuntimeError("ELF verification failed:\n" + "\n".join(bad))
    for req in ("libbun.so", "libopencode_cli.so", "libopencode_ctl.so", "libopencode_dlfix.so", "libopencode_pty.so", "libopencode_rg.so", "libadb.so", "libbusybox_cli.so"):
        if req not in avail:
            raise RuntimeError(f"missing staged library {req}")
    print(f"Verified {len(avail)} JNI libraries: 16KB aligned, clean RUNPATH, resolved NEEDED")


def main() -> None:
    JNI_DIR.mkdir(parents=True, exist_ok=True)
    for obsolete in ("libopentui_bun.so", "librust_pty_bun.so"):
        p = JNI_DIR / obsolete
        if p.exists():
            p.unlink()
    ndk = find_ndk()
    stage_prebuilt_tools()
    stage_engine_from_deb()
    compile_native_helpers(ndk)
    verify_jni()


if __name__ == "__main__":
    main()
