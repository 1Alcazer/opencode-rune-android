#!/usr/bin/env python3
"""Build, 16 KB page-align, and sign the native ARM64 Android APK for OpenCode Rune."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import zipfile
import zlib


def run(cmd: list[str], cwd: Path | None = None) -> None:
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=cwd, check=True)


def make_padding_extra(pad: int, align: int) -> bytes:
    """Encode Android's 0xD935 alignment extra field (minimum 6 bytes)."""
    total = pad
    while total < 6:
        total += align
    return struct.pack("<HHH", 0xD935, total - 4, align) + (b"\x00" * (total - 6))


def verify_apk_alignment(apk_path: Path) -> None:
    """Verify stored asset alignment and extracted native libraries in a signed APK."""
    found_arsc = False
    found_cert = False
    so_names: list[str] = []
    with apk_path.open("rb") as f:
        while True:
            hdr = f.read(30)
            if len(hdr) < 30:
                break
            sig, _, _, method, _, _, _, csz, _, nlen, xlen = struct.unpack("<IHHHHHIIIHH", hdr)
            if sig != 0x04034B50:
                break
            name = f.read(nlen).decode("utf-8", "replace")
            f.seek(xlen, os.SEEK_CUR)
            doff = f.tell()
            if name.endswith(".so"):
                if method == 0:
                    assert doff % 16384 == 0, f"{name} offset {doff} is not 16384-aligned (rem={doff % 16384})"
                so_names.append(name)
            elif name == "resources.arsc" or name.endswith(".png"):
                assert method == 0, f"{name} must be stored uncompressed (method={method})"
                assert doff % 4 == 0, f"{name} offset {doff} is not 4-aligned (rem={doff % 4})"
                if name == "resources.arsc":
                    found_arsc = True
            elif name == "assets/cert.pem":
                found_cert = True
            f.seek(csz, os.SEEK_CUR)
    assert found_arsc, "resources.arsc missing from APK"
    assert found_cert, "assets/cert.pem missing from APK"
    for req in (
        "lib/arm64-v8a/libc++_shared.so",
        "lib/arm64-v8a/libopencode_android.so",
        "lib/arm64-v8a/libopencode_cli.so",
    ):
        assert req in so_names, f"missing required library {req} in APK (found: {so_names})"


def write_aligned_apk(entries: list[tuple[str, bytes, bool]], out_apk: Path) -> None:
    """Write APK with 16384-byte aligned stored `.so` entries and 4-byte aligned stored assets."""
    central_records: list[bytes] = []
    offset = 0

    with out_apk.open("wb") as f:
        for name, data, compress in entries:
            name_b = name.encode("utf-8")
            crc = zlib.crc32(data) & 0xFFFFFFFF
            uncompressed_size = len(data)

            if compress:
                comp = zlib.compressobj(level=9, wbits=-zlib.MAX_WBITS)
                payload = comp.compress(data) + comp.flush()
                method = 8
                extra = b""
            else:
                payload = data
                method = 0
                align = 16384 if name.endswith(".so") else 4
                base_data_offset = offset + 30 + len(name_b)
                pad = (align - (base_data_offset % align)) % align
                extra = make_padding_extra(pad, align)

            compressed_size = len(payload)
            lfh = struct.pack(
                "<IHHHHHIIIHH",
                0x04034B50,
                20,
                0,
                method,
                0,
                0,
                crc,
                compressed_size,
                uncompressed_size,
                len(name_b),
                len(extra),
            )
            f.write(lfh)
            f.write(name_b)
            f.write(extra)
            data_offset = f.tell()
            if not compress:
                req_align = 16384 if name.endswith(".so") else 4
                assert data_offset % req_align == 0, f"{name} misaligned at {data_offset} (align {req_align})"
            f.write(payload)

            cdh = struct.pack(
                "<IHHHHHHIIIHHHHHII",
                0x02014B50,
                20,
                20,
                0,
                method,
                0,
                0,
                crc,
                compressed_size,
                uncompressed_size,
                len(name_b),
                0,
                0,
                0,
                0,
                0,
                offset,
            )
            central_records.append(cdh + name_b)
            offset = f.tell()

        cd_offset = offset
        for rec in central_records:
            f.write(rec)
        cd_size = f.tell() - cd_offset
        eocd = struct.pack(
            "<IHHHHIIH",
            0x06054B50,
            0,
            0,
            len(central_records),
            len(central_records),
            cd_size,
            cd_offset,
            0,
        )
        f.write(eocd)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, type=Path)
    parser.add_argument("--rune", required=True, type=Path)
    parser.add_argument("--so", required=True, type=Path)
    parser.add_argument("--libcxx", required=True, type=Path)
    parser.add_argument("--android-jar", required=True, type=Path)
    parser.add_argument("--kotlin-stdlib", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--keystore", required=True, type=Path)
    args = parser.parse_args()

    app_dir = args.repo / "apps" / "android"
    manifest = app_dir / "AndroidManifest.xml"
    res_dir = app_dir / "res"

    with tempfile.TemporaryDirectory(prefix="opencode-apk-") as tmp_s:
        tmp = Path(tmp_s)
        compiled_res = tmp / "compiled_res.zip"
        base_apk = tmp / "base.apk"
        jar_out = tmp / "classes.jar"
        dex_dir = tmp / "dex"
        dex_dir.mkdir()
        unsigned_apk = tmp / "unsigned.apk"

        run(["aapt2", "compile", "--dir", str(res_dir), "-o", str(compiled_res)])
        run(
            [
                "aapt2",
                "link",
                "-o",
                str(base_apk),
                "-I",
                str(args.android_jar),
                "--manifest",
                str(manifest),
                str(compiled_res),
            ]
        )

        kt_files = sorted(
            [str(p) for p in (args.rune / "crates/rune/android/src/main/java").rglob("*.kt")]
            + [str(p) for p in (app_dir / "android/src/main/java").rglob("*.kt")]
        )
        java_files = sorted(str(p) for p in (app_dir / "android/src/main/java").rglob("*.java"))
        classes_dir = tmp / "classes"
        classes_dir.mkdir()
        run(
            [
                "kotlinc",
                "-classpath",
                str(args.android_jar),
                "-d",
                str(classes_dir),
                *kt_files,
                *java_files,
            ]
        )
        if java_files:
            run(
                [
                    "javac",
                    "-source",
                    "11",
                    "-target",
                    "11",
                    "-encoding",
                    "UTF-8",
                    "-cp",
                    f"{args.android_jar}{os.pathsep}{classes_dir}",
                    "-d",
                    str(classes_dir),
                    *java_files,
                ]
            )
        class_files = sorted(str(p) for p in classes_dir.rglob("*.class"))
        run(
            [
                "d8",
                "--release",
                "--min-api",
                "26",
                "--lib",
                str(args.android_jar),
                "--output",
                str(dex_dir),
                *class_files,
                str(args.kotlin_stdlib),
            ]
        )

        # Strip debug sections from standard ELF libs while retaining dynamic symbols.
        # NEVER strip libopencode_cli.so: Bun `--compile` appends JS payload after ELF!
        stripped_so = tmp / "libopencode_android.so"
        shutil.copy2(args.so, stripped_so)
        run(["llvm-strip", "--strip-debug", str(stripped_so)])

        stripped_cxx = tmp / "libc++_shared.so"
        shutil.copy2(args.libcxx, stripped_cxx)
        run(["llvm-strip", "--strip-debug", str(stripped_cxx)])

        entries: list[tuple[str, bytes, bool]] = []
        with zipfile.ZipFile(base_apk, "r") as zf:
            for info in zf.infolist():
                if info.is_dir():
                    continue
                data = zf.read(info.filename)
                # Keep resources.arsc & PNGs uncompressed and 4-byte aligned (required on API 30+).
                compress = info.filename != "resources.arsc" and not info.filename.endswith(".png")
                entries.append((info.filename, data, compress))

        assets_dir = app_dir / "assets"
        if assets_dir.is_dir():
            for asset_path in sorted(p for p in assets_dir.rglob("*") if p.is_file()):
                rel = asset_path.relative_to(assets_dir).as_posix()
                entries.append((f"assets/{rel}", asset_path.read_bytes(), asset_path.suffix != ".gz"))

        for dex_path in sorted(dex_dir.glob("classes*.dex")):
            entries.append((dex_path.name, dex_path.read_bytes(), True))

        # Compress extracted native libraries (extractNativeLibs="true") to keep the standalone APK compact.
        entries.append(("lib/arm64-v8a/libc++_shared.so", stripped_cxx.read_bytes(), True))
        entries.append(("lib/arm64-v8a/libopencode_android.so", stripped_so.read_bytes(), True))
        jni_arm64 = app_dir / "jniLibs" / "arm64-v8a"
        for extra_so in sorted(jni_arm64.glob("*.so")):
            if extra_so.name in ("libc++_shared.so", "libopencode_android.so"):
                continue
            entries.append((f"lib/arm64-v8a/{extra_so.name}", extra_so.read_bytes(), True))

        write_aligned_apk(entries, unsigned_apk)

        if not args.keystore.exists():
            args.keystore.parent.mkdir(parents=True, exist_ok=True)
            run(
                [
                    "keytool",
                    "-genkeypair",
                    "-v",
                    "-keystore",
                    str(args.keystore),
                    "-storepass",
                    "android",
                    "-alias",
                    "androiddebugkey",
                    "-keypass",
                    "android",
                    "-keyalg",
                    "RSA",
                    "-keysize",
                    "2048",
                    "-validity",
                    "10000",
                    "-dname",
                    "CN=OpenCode Rune Debug,O=OpenCode,C=US",
                ]
            )

        args.out.parent.mkdir(parents=True, exist_ok=True)
        run(
            [
                "apksigner",
                "sign",
                "--ks",
                str(args.keystore),
                "--ks-key-alias",
                "androiddebugkey",
                "--ks-pass",
                "pass:android",
                "--key-pass",
                "pass:android",
                "--min-sdk-version",
                "26",
                "--out",
                str(args.out),
                str(unsigned_apk),
            ]
        )
        verify_apk_alignment(args.out)
        print(f"Built signed aligned APK: {args.out} ({args.out.stat().st_size / (1024 * 1024):.2f} MiB)")


if __name__ == "__main__":
    main()
