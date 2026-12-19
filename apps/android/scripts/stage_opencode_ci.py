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

# Libraries we rebuild ourselves (everything else under lib/arm64-v8a in the
# previous verified release APK is reused verbatim: bun, pty, rg, adb, busybox + deps).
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


def stage_from_previous_apk() -> None:
    """Reuse the verified OpenCode 2.5.1 engine archive and Bionic tool libraries
    from the previous release APK (the upstream Termux deb URL has expired)."""
    apk = download_cached(PREVIOUS_APK_URL, "opencode-rune-v0.0.4-arm64.apk", 20_000_000)
    copied = 0
    assets_done = 0
    with zipfile.ZipFile(apk) as zf:
        for entry in zf.namelist():
            if entry.startswith("lib/arm64-v8a/") and entry.endswith(".so"):
                name = entry.rsplit("/", 1)[-1]
                if name in REBUILT:
                    continue
                dst = JNI_DIR / name
                with zf.open(entry) as src, open(dst, "wb") as out:
                    shutil.copyfileobj(src, out)
                dst.chmod(0o755)
                copied += 1
            elif entry in (
                "assets/opencode-engine.tar.gz",
                "assets/opencode-engine.manifest.json",
                "assets/cert.pem",
            ):
                ASSETS_DIR.mkdir(parents=True, exist_ok=True)
                dst = ASSETS_DIR / entry.rsplit("/", 1)[-1]
                with zf.open(entry) as src, open(dst, "wb") as out:
                    shutil.copyfileobj(src, out)
                assets_done += 1
    if not (ASSETS_DIR / "opencode-engine.tar.gz").is_file():
        raise RuntimeError("opencode-engine.tar.gz missing from previous APK")
    if not (ASSETS_DIR / "opencode-engine.manifest.json").is_file():
        raise RuntimeError("opencode-engine.manifest.json missing from previous APK")
    print(f"Staged {copied} prebuilt Bionic libraries and {assets_done} assets from v0.0.4 APK")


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
                if need not in legacy.SYS_LIBS and need not in avail and need not in ("libopencode_android.so", "libc++_shared.so"):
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
    stage_from_previous_apk()
    compile_native_helpers(ndk)
    verify_jni()


if __name__ == "__main__":
    main()
