# OpenCode Rune — Native ARM64 Android Port

Native `aarch64-linux-android` standalone port of OpenCode Rune (`apps/desktop` + `rune` GPU + `libghostty-vt.a`) with an embedded Bionic ARM64 OpenCode v2 server (`libopencode_cli.so`) — runs completely locally on Android with zero emulation, containers, or external server setup.

## What Was Fixed in `v0.0.3`
- **Google Play Protect Compatibility (`targetSdkVersion=35`):** Restored `android:targetSdkVersion="35"` (`versionCode=3`, `versionName=0.0.3`) and updated `OpencodeServerService` to pass `ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC` on API 34+, eliminating Play Protect's `"built for an older version of Android"` block while staying compliant with Android 14–16 foreground service rules.
- **Android 15/16 W^X SELinux Runtime Compatibility (`libopencode_dlfix.so` + `OPENCODE_PTY_BIN`):** Pre-extracted `libopentui_bun.so`, `librust_pty_bun.so`, and `libopencode_pty.so` into `jniLibs/arm64-v8a/`, added `apps/android/native/opencode_dlfix.c` (`LD_PRELOAD` redirector in `OpencodeActivity`), and configured `OPENCODE_PTY_BIN`, `BUN_PTY_LIB`, `OPENCODE_DISABLE_FILEWATCHER=1`, and `OPENCODE_FILEWATCHER_DISABLE=1` so the bundled OpenCode v2 server never attempts forbidden `dlopen`/`execve` calls from writable app cache/tmp directories under `targetSdk=35`.

## What Was Fixed in `v0.0.2`
- **Standalone Built-in OpenCode v2 Server (`libopencode_cli.so`):** Bundled native ARM64 Bionic OpenCode v2 server (`v2.4.3-android-termux.1`), `ripgrep` (`libopencode_rg.so` + `libpcre2-8.so`), `libc++_shared.so`, and Mozilla TLS CA bundle (`assets/cert.pem`) directly inside the APK so `opencode-rune` launches its local server automatically instead of stopping at `"No OpenCode server found"`.
- **Android Sidecar Discovery & Execution:** Updated `crates/opencode-kit/src/local_service.rs`, `apps/desktop/src/workspace/servers/sidecar/{cli.rs,mod.rs,shell_env.rs}` to discover `libopencode_cli.so` from `OPENCODE_ANDROID_NATIVE_LIB_DIR`, track `service-android-termux.json`, default shell to `/system/bin/sh`, configure `OPENCODE_PTY_SOCKET_DIR=$TMPDIR` and `OPENCODE_DISABLE_FFF=1`, and avoid forbidden app-data CLI staging.
- **Sticky Android `ForegroundService` & Permissions:** Added `OpencodeServerService` (`foregroundServiceType="dataSync"`), storage permissions (`MANAGE_EXTERNAL_STORAGE` / `READ_EXTERNAL_STORAGE` / `WRITE_EXTERNAL_STORAGE`), notification permission, `targetSdkVersion="28"` + `extractNativeLibs="true"` for clean Bionic ELF execution & native addon loading, and routed "Open project" on Android (`apps/desktop/src/workspace/projects.rs`) to Rune's built-in `/api/fs/list` directory picker (`remote_picker`).
- **Patches:** Sibling `rune` headless/CLI dispatch patch retained at `patches/rune-android-cli.patch`.

## Prebuilt Standalone APK (`v0.0.3-android-arm64`)
- Package: `ai.opencode.rune` (`versionCode=3`, `versionName=0.0.3`)
- ABI: `arm64-v8a`
- `minSdk`: 26, `targetSdk`: 35 (`extractNativeLibs="true"`)
- Size: `168.76 MiB`
- SHA-256: `488fca568628a58f6411a6d018d956231cef39405954dadb501cbb7af077b5db`


## v0.0.4-android-arm64 (2026-12-16)
- Upgraded bundled engine to upstream **OpenCode 2.5.1** on **Bun 1.4.5 (`--smol`)** with native ARM64 `libopencode_pty.so`, `ripgrep 16.0.0`, `adb`, `busybox` POSIX applets, and `stage_opencode.py` automated W^X + 16KB ELF staging (`31.64 MiB` `opencode-engine.tar.gz`).
- Added `com.agy`-style zero-root device control suite: Shizuku v11–v13 binder IPC (`moe.shizuku.privileged.api`), Wireless ADB (`adb` + `NsdManager` auto-discovery), `OpencodeControlServer` loopback bridge, `libopencode_ctl.so` (`rish`, `opencode-ctl`, `xdg-open`, `open`), `OpencodeFileProvider`, and `ControlPanelDialog` Plug & Play onboarding (All-Files Access, battery exemption, Shizuku, Wireless ADB pairing).
- Added API presets for DeepSeek Anthropic-compatible endpoint and local ARM64 servers (`127.0.0.1:8080`), plus `[profile.release-android]` stripped ARM64 LSE LTO binary (`target/android/opencode-rune-arm64.apk`, 134.49 MiB).

## v0.0.5 (in progress)
- **Fixed stuck "Waiting for connection" / "No model results" / duplicate server spawning:** sidecar registration discovery now resolves the standard `<state>/opencode/service.json` written by bundled OpenCode 2.5.1 on Android (legacy `service-android-termux.json` only read as fallback when `service.json` is absent). The app now adopts the running server, syncs models/providers, reconnects when the server restarts, and stops orphan servers on quit.
- **UI simplified:** removed the floating `CTL` overlay badge and automatic first-launch setup dialog (controls remain in the foreground notification action); Android composer hides agent/effort/speed chips; narrow tab drawer no longer shows Cordis/Worlds/JIT buttons.
- **Battery reduced:** NSD/Shizuku discovery no longer runs on every launch/resume; discovery starts on demand from the control panel and NSD stops after 20 s. No open-ended multicast discovery.
- **Security hardened:** local OpenCode service explicitly binds `127.0.0.1` only; cleartext HTTP restricted to loopback via Network Security Config; app backups/device transfer disabled so the service password/state cannot leave the device; control bridge stays loopback-only with per-process random Bearer token.
- **Repeatable CI build:** `.github/workflows/android-build.yml` + `apps/android/scripts/stage_opencode_ci.py` build, 16KB-align, sign and upload the ARM64 APK on GitHub Actions.
- **Long-session stability:** the foreground service now uses Android's `specialUse` FGS type instead of time-limited `dataSync`, so Android 15 no longer kills the local server after 6 hours; the server also auto-reconnects via the repaired health probe.
