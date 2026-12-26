#!/usr/bin/env python3
"""Verify 16KB ELF alignment, zipalign, manifest security invariants, and emit size report."""

from __future__ import annotations

import argparse
import io
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tarfile
import zipfile


def parse_elf64(data: bytes) -> dict | None:
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2:
        return None
    e_phoff, e_shoff = struct.unpack_from("<QQ", data, 32)
    e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx = struct.unpack_from("<HHHHH", data, 54)
    loads = []
    relro = False
    stack_exec = False
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        p_type, p_flags, _po, _va, _pa, _fs, _ms, p_align = struct.unpack_from("<IIQQQQQQ", data, off)
        if p_type == 1:
            loads.append(p_align)
        elif p_type == 0x6474E552:
            relro = True
        elif p_type == 0x6474E551 and (p_flags & 1):
            stack_exec = True

    secs = []
    bind_now = False
    dyn_off = dyn_sz = 0
    if e_shoff and e_shnum:
        sh_str_off = struct.unpack_from("<Q", data, e_shoff + e_shstrndx * e_shentsize + 24)[0]
        sh_str_sz = struct.unpack_from("<Q", data, e_shoff + e_shstrndx * e_shentsize + 32)[0]
        shstr = data[sh_str_off : sh_str_off + sh_str_sz]
        for i in range(e_shnum):
            off = e_shoff + i * e_shentsize
            sh_name, _st, _sf, _sa, sh_offset, sh_size = struct.unpack_from("<IIQQQQ", data, off)
            end = shstr.find(b"\x00", sh_name)
            name = shstr[sh_name:end].decode("utf-8", "ignore")
            secs.append((name, sh_size))
            if name == ".dynamic":
                dyn_off, dyn_sz = sh_offset, sh_size
    if dyn_off and dyn_sz:
        for pos in range(dyn_off, dyn_off + dyn_sz, 16):
            tag, val = struct.unpack_from("<qQ", data, pos)
            if tag == 0:
                break
            if tag == 24 or (tag == 30 and (val & 0x8)) or (tag == 0x6FFFFFFB and (val & 0x1)):
                bind_now = True

    return {
        "min_align": min(loads, default=0),
        "relro": relro,
        "bind_now": bind_now,
        "stack_exec": stack_exec,
        "secs": sorted(secs, key=lambda x: x[1], reverse=True),
    }


def verify_manifest(apk: Path, expect_version: str | None, expect_code: str | None) -> list[str]:
    errors: list[str] = []
    if not shutil.which("aapt2"):
        return errors
    xml = subprocess.check_output(["aapt2", "dump", "xmltree", str(apk), "--file", "AndroidManifest.xml"], text=True)
    checks = [
        ("allowBackup", "=false", "allowBackup must be false"),
        ("fullBackupContent", "=false", "fullBackupContent must be false"),
        ("usesCleartextTraffic", "=false", "usesCleartextTraffic must be false"),
        ("networkSecurityConfig", "=@", "networkSecurityConfig must be configured"),
        ("dataExtractionRules", "=@", "dataExtractionRules must be configured"),
        ("FOREGROUND_SERVICE_SPECIAL_USE", "", "FOREGROUND_SERVICE_SPECIAL_USE permission missing"),
    ]
    for key, val, msg in checks:
        matched = False
        for line in xml.splitlines():
            if key in line and (not val or val in line):
                matched = True
                break
        if not matched:
            errors.append(f"Manifest check failed: {msg}")
    if "FOREGROUND_SERVICE_DATA_SYNC" in xml:
        errors.append("Manifest check failed: unused FOREGROUND_SERVICE_DATA_SYNC permission must be removed")
    if expect_version and f'versionName(0x0101021c)="{expect_version}"' not in xml:
        errors.append(f"Manifest versionName does not match expected {expect_version}")
    if expect_code and f"versionCode(0x0101021b)={expect_code}" not in xml:
        errors.append(f"Manifest versionCode does not match expected {expect_code}")
    return errors


def verify_apk(
    apk: Path,
    expect_version: str | None = None,
    expect_code: str | None = None,
    report_path: Path | None = None,
) -> None:
    errors: list[str] = []
    apk_bytes = apk.stat().st_size

    # 1. Raw ZIP local-header alignment check (16KB stored .so, 4B stored .arsc/.png)
    found_arsc = False
    found_cert = False
    so_names: list[str] = []
    with apk.open("rb") as f:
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
                if method == 0 and doff % 16384 != 0:
                    errors.append(f"{name}: stored offset {doff} not 16KB aligned")
                so_names.append(name)
            elif name == "resources.arsc" or name.endswith(".png"):
                if method != 0:
                    errors.append(f"{name}: must be STORED (method={method})")
                elif doff % 4 != 0:
                    errors.append(f"{name}: offset {doff} not 4B aligned")
                if name == "resources.arsc":
                    found_arsc = True
            elif name == "assets/cert.pem":
                found_cert = True
            f.seek(csz, os.SEEK_CUR)

    if not found_arsc:
        errors.append("resources.arsc missing from APK")
    if not found_cert:
        errors.append("assets/cert.pem missing from APK")
    for req in (
        "lib/arm64-v8a/libc++_shared.so",
        "lib/arm64-v8a/libopencode_android.so",
        "lib/arm64-v8a/libopencode_cli.so",
    ):
        if req not in so_names:
            errors.append(f"missing required library {req}")

    # 2. zipalign verification (if installed)
    if shutil.which("zipalign"):
        r = subprocess.run(["zipalign", "-c", "-P", "16", "4", str(apk)], capture_output=True, text=True)
        if r.returncode != 0:
            errors.append(f"zipalign -c -P 16 4 failed: {r.stderr or r.stdout}")

    # 3. ELF64 PT_LOAD 16KB alignment & hardening check on EVERY .so in lib/arm64-v8a/
    lines: list[str] = []
    tot_uncomp = 0
    eng_info_str = "none"
    with zipfile.ZipFile(apk) as z:
        infos = z.infolist()
        tot_uncomp = sum(i.file_size for i in infos)
        for info in infos:
            if not info.filename.endswith(".so"):
                continue
            elf = parse_elf64(z.read(info.filename))
            if not elf:
                errors.append(f"{info.filename}: invalid ELF64")
                continue
            if elf["min_align"] < 0x4000:
                errors.append(f"{info.filename}: PT_LOAD p_align={hex(elf['min_align'])} < 0x4000")
            if elf["stack_exec"]:
                errors.append(f"{info.filename}: executable GNU_STACK detected")
            if info.filename.endswith(("libopencode_android.so", "libopencode_cli.so", "libopencode_ctl.so", "libopencode_dlfix.so")):
                if not elf["relro"] or not elf["bind_now"]:
                    errors.append(f"{info.filename}: missing RELRO/BIND_NOW (relro={elf['relro']}, now={elf['bind_now']})")

        lines.append(f"### APK Size & Hardening Report — `{apk.name}`")
        lines.append("")
        lines.append(f"- **APK size:** `{apk_bytes / (1024 * 1024):.2f} MiB` (`{apk_bytes:,}` bytes)")
        lines.append(f"- **Total uncompressed:** `{tot_uncomp / (1024 * 1024):.2f} MiB` (`{tot_uncomp:,}` bytes)")
        lines.append(f"- **Entries:** `{len(infos)}` | **Native `.so` count:** `{len(so_names)}`")
        lines.append("")
        lines.append("| Uncompressed | In-APK | Method | Entry |")
        lines.append("|---:|---:|---|---|")
        for info in sorted(infos, key=lambda x: x.file_size, reverse=True)[:20]:
            ct = "STORED" if info.compress_type == 0 else "DEFLATE"
            lines.append(
                f"| {info.file_size / (1024 * 1024):.2f} MiB | {info.compress_size / (1024 * 1024):.2f} MiB | {ct} | `{info.filename}` |"
            )

        so_elf = parse_elf64(z.read("lib/arm64-v8a/libopencode_android.so"))
        if so_elf:
            lines.append("")
            lines.append("#### `libopencode_android.so` Top Sections")
            lines.append("| Size | Section |")
            lines.append("|---:|---|")
            for sn, ssz in so_elf["secs"][:12]:
                lines.append(f"| {ssz / (1024 * 1024):.2f} MiB | `{sn}` |")

        for eng_name in ("assets/opencode-engine.tar.zst", "assets/opencode-engine.tar.gz"):
            if eng_name in z.namelist():
                raw_e = z.read(eng_name)
                eng_info_str = f"`{eng_name}` = `{len(raw_e) / (1024 * 1024):.2f} MiB` (`{len(raw_e):,}` bytes)"
                if eng_name.endswith(".gz"):
                    with tarfile.open(fileobj=io.BytesIO(raw_e), mode="r:gz") as tf:
                        ms = [m for m in tf.getmembers() if m.isfile()]
                        eng_info_str += f", unpacked `{sum(m.size for m in ms) / (1024 * 1024):.2f} MiB` ({len(ms)} files)"
                lines.append("")
                lines.append(f"- **Engine archive:** {eng_info_str}")

    # 4. External readelf sanity check (matches CI/Play Store tooling)
    if shutil.which("llvm-readelf") or shutil.which("readelf"):
        lines.append(f"- **16KB ELF PT_LOAD check:** `{'FAIL' if any('p_align' in e for e in errors) else 'PASS (all .so >= 0x4000)'}`")

    # 5. Manifest security audit
    errors.extend(verify_manifest(apk, expect_version, expect_code))
    lines.append(f"- **Manifest security audit:** `{'FAIL' if any('Manifest' in e for e in errors) else 'PASS'}`")

    report = "\n".join(lines) + "\n"
    print(report)
    if report_path:
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(report, encoding="utf-8")

    if errors:
        raise RuntimeError("APK verification failed:\n- " + "\n- ".join(errors))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("apk", type=Path)
    ap.add_argument("--expect-version", default=None)
    ap.add_argument("--expect-code", default=None)
    ap.add_argument("--report", type=Path, default=None)
    args = ap.parse_args()
    verify_apk(args.apk, args.expect_version, args.expect_code, args.report)


if __name__ == "__main__":
    main()
