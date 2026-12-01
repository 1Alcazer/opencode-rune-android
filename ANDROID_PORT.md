# OpenCode Rune — Native ARM64 Android Port

Native `aarch64-linux-android` standalone port of OpenCode Rune (`apps/desktop` + `rune` GPU + `libghostty-vt.a`) with an embedded Bionic ARM64 OpenCode v2 server (`libopencode_cli.so`) — runs completely locally on Android with zero emulation, containers, or external server setup.

## What Was Fixed in `v0.0.2`
- **Standalone Built-in OpenCode v2 Server (`libopencode_cli.so`):** Bundled native ARM64 Bionic OpenCode v2 server (`v2.4.3-android-termux.1`), `ripgrep` (`libopencode_rg.so` + `libpcre2-8.so`), `libc++_shared.so`, and Mozilla TLS CA bundle (`assets/cert.pem`) directly inside the APK so `opencode-rune` launches its local server automatically instead of stopping at `"No OpenCode server found"`.
- **Android Sidecar Discovery & Execution:** Updated `crates/opencode-kit/src/local_service.rs`, `apps/desktop/src/workspace/servers/sidecar/{cli.rs,mod.rs,shell_env.rs}` to discover `libopencode_cli.so` from `OPENCODE_ANDROID_NATIVE_LIB_DIR`, track `service-android-termux.json`, default shell to `/system/bin/sh`, configure `OPENCODE_PTY_SOCKET_DIR=$TMPDIR` and `OPENCODE_DISABLE_FFF=1`, and avoid forbidden app-data CLI staging.
- **Sticky Android `ForegroundService` & Permissions:** Added `OpencodeServerService` (`foregroundServiceType="dataSync"`), storage permissions (`MANAGE_EXTERNAL_STORAGE` / `READ_EXTERNAL_STORAGE` / `WRITE_EXTERNAL_STORAGE`), notification permission, `targetSdkVersion="28"` + `extractNativeLibs="true"` for clean Bionic ELF execution & native addon loading, and routed "Open project" on Android (`apps/desktop/src/workspace/projects.rs`) to Rune's built-in `/api/fs/list` directory picker (`remote_picker`).
- **Patches:** Sibling `rune` headless/CLI dispatch patch retained at `patches/rune-android-cli.patch`.

## Prebuilt Standalone APK (`v0.0.2-android-arm64`)
- Package: `ai.opencode.rune` (`versionCode=2`, `versionName=0.0.2`)
- ABI: `arm64-v8a`
- `minSdk`: 26, `targetSdk`: 28 (`extractNativeLibs="true"`)
- Size: `159.81 MiB`
- SHA-256: `57ffceb40a933c0aea205fcb8880d90c6f2b6db213c229528fe9d0c838e011a3`
