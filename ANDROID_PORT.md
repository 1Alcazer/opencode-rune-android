# OpenCode Rune — Native Android ARM64 (`v0.0.1-android-arm64`)

Initial clean public release of **OpenCode Rune** for native Android ARM64 (`ai.opencode.rune`, `versionCode=1`, `versionName="0.0.1"`).

## Release Details

- **Package:** `ai.opencode.rune` (`versionCode=1`, `versionName=0.0.1`)
- **ABI / SDK:** `arm64-v8a`, `minSdkVersion=26`, `targetSdkVersion=35` (`specialUse` foreground service)
- **Bundled Engine:** Upstream **OpenCode `2.6.6`** on **Bun `1.4.5 --smol`** (`assets/opencode-engine.tar.zst`, `4.46 MiB` Zstd-19 compressed, extracted natively via linked `libzstd`)
- **Native Toolchain:** `libopencode_cli.so`, `libopencode_pty.so`, `libopencode_dlfix.so`, `libopencode_ctl.so` (`rish`, `opencode-ctl`, `xdg-open`, `open`), `libopencode_rg.so` (`ripgrep`), `libadb.so`, `libbusybox_cli.so`
- **Alignment & Signing:** 16 KB ELF `PT_LOAD` page alignment across all 73 `.so` libraries, `zipalign -c -P 16 4`, APK v2+v3 signed (`android.jar` / `apksigner`)
- **Direct Download:** [`opencode-rune-arm64.apk`](https://github.com/1Alcazer/opencode-rune-android/releases/download/v0.0.1-android-arm64/opencode-rune-arm64.apk)

## Key Capabilities & Engineering

### 1. Android 16 (SDK 36) Stability — Virtualized POSIX TLS Keys
- Android Bionic enforces a process-wide cap of `PTHREAD_KEYS_MAX = 128` shared across ART, GPU/Vulkan drivers, `libc++`, `mimalloc`, and Rust `thread_local!`s with destructors.
- `apps/android/src/tls_keys.rs` (linked via `-Wl,--wrap=pthread_key_*` exclusively on `libopencode_android.so`) multiplexes **1,024 virtual Rust TLS keys onto 1 single real Bionic `pthread_key_t`**, using Bionic `calloc`/`free` (zero `mimalloc` recursion), lock-free `getspecific`/`setspecific`, `REAL_KEY_READY` `AtomicBool` tracking (safe with Bionic's `0x8000_0000` `KEY_VALID_FLAG`), and full 4-round POSIX destructor teardown.
- `crates/opencode-plugin-runtime/src/console.rs` uses `static Mutex<VecDeque<Line>>` + `AtomicU64` (zero TLS keys).

### 2. Local Engine & Authentication
- Generates and persists a 32-byte `SecureRandom` loopback password in `0600` `config/opencode/service.json`, exports matching `OPENCODE_SERVER_PASSWORD`, and stops/cleans stale mismatched `libbun`/`opencode` daemons on launch.
- Atomic versioned extraction with warm-launch stamp check, automatic upgrade GC, `SIGUSR2` → `Bun.gc(true)` memory trim handler, and bounded `2 MiB` log rotation.
- Retries empty warm-up responses on `/api/provider` & `/api/model` and keeps `opencode.json` clean so built-in providers load reliably.

### 3. Zero-Root Device Control Suite
- **Shizuku v11–v13** pure-Binder IPC client (`ShizukuBridge.java`, `ShizukuProvider.java`) for `uid=2000(shell)` execution.
- **Wireless Debugging ADB** (`AdbBridge.java` + bundled `libadb.so`) with on-demand `NsdManager` discovery paused on `onPause`/`onDestroy`.
- **Control Bridge (`OpencodeControlServer.java`):** Loopback-only (`127.0.0.1`), 256-bit `SecureRandom` Bearer auth, constant-time `MessageDigest.isEqual`, `Host`/`Origin`/`Referer` enforcement (`403`), bounded `ThreadPoolExecutor` (`max=8`, queue `16`), `MAX_HEADERS=64`, `MAX_LINE_BYTES=8192`, `15s` socket timeout, and strict security response headers (`nosniff`, `DENY`, `no-referrer`, `no-store`).
- **Plug & Play UI:** First-run setup dialog, notification `Controls` / `Stop` actions, `KEYCODE_MENU` shortcut with haptic feedback, and `OpencodeFileProvider`.

### 4. Security & Privacy Hardening
- `android:allowBackup="false"`, `android:fullBackupContent="false"`, `android:usesCleartextTraffic="false"`, loopback-only `network_security_config.xml`, and `data_extraction_rules.xml`.
- `umask(0077)` and `0700`/`0600` permissions on private app directories, SQLite DBs, `opencode.json`, and `service.json`.
- Telemetry disabled by default (`DO_NOT_TRACK=1`, `DISABLE_TELEMETRY=1`, `TELEMETRY_DISABLED=1`, `OPENCODE_DISABLE_AUTOUPDATE=1`, `OPENCODE_DISABLE_SHARE=1`, `OPENCODE_BROWSER_ALLOW_PRIVATE_LAN=0`).
- Binary hardening: `RELRO`, `BIND_NOW`, `PIE`, non-executable `GNU_STACK`, `-fstack-protector-strong`, `_FORTIFY_SOURCE=2`, `--strip-all`, and `p_align >= 0x4000` verified automatically on every build.
- Built-in `CrashRecorder` (`CrashRecorder.java` + `last_exit` Android fault writer) captures uncaught Java exceptions, Rust panics, and fatal signals with AArch64 call stacks and app `logcat` tails without requiring Shizuku or root.

## Build & Verification (CI)

`.github/workflows/android-build.yml` runs automatically on release dispatch and pull requests:
1. Derives version metadata directly from `apps/android/Cargo.toml` and `apps/android/AndroidManifest.xml` (fails on drift).
2. Runs JVM security tests (`ControlSecurityPolicyTest.java`) and ELF verification tests (`test_verify_apk.py`).
3. Losslessly optimizes launcher icons (`optipng -o4`) and stages OpenCode + hardened native helpers (`stage_opencode.py --ci`).
4. Runs `cargo clippy` on `opencode-android` and builds `libopencode_android.so` (`aarch64-linux-android`, `thin` LTO, `unwind`, 16 KB aligned).
5. Packages, 16 KB aligns, signs (supports `ANDROID_KEYSTORE_B64`/`PASS`/`ALIAS` release secrets), and audits the final APK with `verify_apk.py`.

## Build Locally (Termux / Linux ARM64)

```bash
python3 apps/android/scripts/stage_opencode.py
cargo build --profile release-android -p opencode-android --target aarch64-linux-android
python3 apps/android/scripts/build_apk.py --help
```
