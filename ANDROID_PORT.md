# OpenCode Rune — Native ARM64 Android Port

Native `aarch64-linux-android` (API 26+) port of `opencode-rune` and `apps/android` with zero emulation or simulation layers.

## Included Changes
- `apps/android/`: Android `cdylib` (`libopencode_android.so`), `OpencodeActivity.kt`, Rustls platform certificate verifier (`org.rustls.platformverifier`), `AndroidManifest.xml`, launcher icons, and `scripts/build_apk.py` (16 KB page-aligned uncompressed `.so` + 4-byte aligned `resources.arsc` + v2/v3 APK signing).
- `crates/terminal/build.rs`: `aarch64-linux-android.26` Zig target mapping for `libghostty-vt.a`.
- `apps/desktop/` & `crates/browser-pane/`: Android Bionic/mimalloc teardown (`mi_option_destroy_on_exit = 2`), IME keyboard safe-area inset expansion, window close handling, and embedded Luau plugins.
- `patches/rune-android-cli.patch`: `try_run_android` patch for sibling `rune` crate (`crates/rune/src/app.rs`) supporting headless CLI scene rendering alongside Android Activity execution.

## Prebuilt APK
Download `opencode-rune-arm64.apk` from the **Releases** page (`v0.0.1-android-arm64`):
- Package: `ai.opencode.rune`
- ABI: `arm64-v8a` (16 KB ELF & APK page-aligned)
- `minSdk`: 26, `targetSdk`: 35
- Size: `217.88 MiB` (`228,459,463` bytes)
- SHA-256: `3433d40abf066757c8f79fe1c6a549f24ce9156d9042f15cfcf26ac42544034b`
