#!/usr/bin/env python3
"""Unit tests for verify_apk.py ELF64 alignment and hardening parser."""

import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import verify_apk  # noqa: E402


def make_synthetic_elf64(align: int, relro: bool, bind_now: bool, stack_exec: bool) -> bytes:
    buf = bytearray(4096)
    buf[0:4] = b"\x7fELF"
    buf[4] = 2  # ELFCLASS64
    buf[5] = 1  # little-endian
    phoff = 64
    phentsize = 56
    phnum = 3
    shoff = 512
    shentsize = 64
    shnum = 3
    shstrndx = 2
    struct.pack_into("<QQ", buf, 32, phoff, shoff)
    struct.pack_into("<HHHHH", buf, 54, phentsize, phnum, shentsize, shnum, shstrndx)

    # PT_LOAD
    struct.pack_into("<IIQQQQQQ", buf, phoff, 1, 5, 0, 0, 0, 256, 256, align)
    # PT_GNU_RELRO
    struct.pack_into("<IIQQQQQQ", buf, phoff + phentsize, 0x6474E552 if relro else 0, 4, 0, 0, 0, 64, 64, 1)
    # PT_GNU_STACK
    struct.pack_into("<IIQQQQQQ", buf, phoff + 2 * phentsize, 0x6474E551, 7 if stack_exec else 6, 0, 0, 0, 0, 0, 16)

    shstr = b"\x00.dynamic\x00.shstrtab\x00"
    str_off = 1024
    buf[str_off : str_off + len(shstr)] = shstr
    dyn_off = 1280
    if bind_now:
        struct.pack_into("<qQ", buf, dyn_off, 24, 0)  # DT_BIND_NOW
        struct.pack_into("<qQ", buf, dyn_off + 16, 0, 0)
    else:
        struct.pack_into("<qQ", buf, dyn_off, 0, 0)

    # Section 1: .dynamic
    struct.pack_into("<IIQQQQ", buf, shoff + shentsize, 1, 6, 3, 0, dyn_off, 32)
    # Section 2: .shstrtab
    struct.pack_into("<IIQQQQ", buf, shoff + 2 * shentsize, 10, 3, 0, 0, str_off, len(shstr))
    return bytes(buf)


def main() -> None:
    good = verify_apk.parse_elf64(make_synthetic_elf64(0x4000, True, True, False))
    assert good is not None
    assert good["min_align"] == 0x4000
    assert good["relro"] is True
    assert good["bind_now"] is True
    assert good["stack_exec"] is False

    bad = verify_apk.parse_elf64(make_synthetic_elf64(0x1000, False, False, True))
    assert bad is not None
    assert bad["min_align"] == 0x1000
    assert bad["relro"] is False
    assert bad["bind_now"] is False
    assert bad["stack_exec"] is True

    assert verify_apk.parse_elf64(b"not an elf") is None
    print("test_verify_apk PASSED (3 synthetic ELF64 cases)")


if __name__ == "__main__":
    main()
