package ai.opencode.rune

import android.Manifest
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.system.Os
import android.util.Base64
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import dev.rune.RuneActivity
import org.json.JSONObject
import java.io.File
import java.security.SecureRandom

/**
 * Android entrypoint for OpenCode Rune (`v0.0.1`).
 *
 * Extracts lean OpenCode 2.6.6 (`bun --smol`, Zstd-19 archive), launches the hardened zero-root
 * [OpencodeControlServer] (`Shizuku v11-v13` + on-demand `NsdManager` Wireless ADB + `rish` +
 * `opencode-ctl`), enforces edge-to-edge + `onTrimMemory` (`mimalloc` + Bun `SIGUSR2` GC), and
 * keeps idle background CPU/radio/RAM near zero.
 */
class OpencodeActivity : RuneActivity() {
    companion object {
        private const val ENGINE_VERSION = "2.6.6-r1"
        private const val SIGUSR2 = 12
        private const val AGENTS_BEGIN = "<!-- OPENCODE-ANDROID-CONTROL-START -->"
        private const val AGENTS_END = "<!-- OPENCODE-ANDROID-CONTROL-END -->"

        init {
            System.loadLibrary("c++_shared")
            System.loadLibrary("opencode_android")
        }

        /** Sends SIGUSR2 to the verified local Bun/OpenCode engine PID to trigger `Bun.gc(true)`. */
        @JvmStatic
        fun sendSidecarGcSignal(filesDir: File) {
            try {
                val svcFile = File(File(filesDir, "state/opencode"), "service.json")
                if (!svcFile.isFile) return
                val pid = JSONObject(svcFile.readText()).optInt("pid", -1)
                if (pid <= 1 || pid == Process.myPid()) return
                val cmdline = try {
                    File("/proc/$pid/cmdline").readText()
                } catch (_: Throwable) { "" }
                if (cmdline.contains("libbun") || cmdline.contains("opencode")) {
                    Process.sendSignal(pid, SIGUSR2)
                }
            } catch (_: Throwable) {
            }
        }
    }

    private val mainHandler = Handler(Looper.getMainLooper())

    private external fun nativeInitTls(context: Context)
    private external fun nativeTrimMemory(level: Int)

    override fun onCreate(savedInstanceState: Bundle?) {
        CrashRecorder.install(applicationContext)
        val home = filesDir.absolutePath
        val data = File(filesDir, "data").apply { mkdirs() }.absolutePath
        val configDir = File(filesDir, "config").apply { mkdirs() }
        val config = configDir.absolutePath
        val state = File(filesDir, "state").apply { mkdirs() }.absolutePath
        val binDir = File(filesDir, "bin").apply { mkdirs() }
        val engineDir = File(filesDir, "opencode")
        val cache = cacheDir.absolutePath
        val tmp = File(cacheDir, "tmp").apply { mkdirs() }.absolutePath
        val tlsFile = ensureTlsCerts()

        // Cap logs early and skip extraction completely on warm launches (<0.5 ms stamp check).
        val engineVersion = resolveBundledEngineVersion()
        TarGzExtractor.pruneLogs(File(state, "opencode/log"))
        try {
            TarGzExtractor.ensureExtracted(
                this,
                "opencode-engine.tar.zst",
                "opencode-engine.tar.gz",
                engineDir,
                engineVersion,
            )
        } catch (t: Throwable) {
            android.util.Log.e("OpencodeActivity", "Engine extract failed: ${t.message}", t)
        }

        val nativeLibDir = applicationInfo.nativeLibraryDir
        refreshBinarySymlink(File(nativeLibDir, "libopencode_cli.so"), File(binDir, "opencode"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_rg.so"), File(binDir, "rg"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_ctl.so"), File(binDir, "opencode-ctl"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_ctl.so"), File(binDir, "rish"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_ctl.so"), File(binDir, "xdg-open"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_ctl.so"), File(binDir, "open"))
        refreshBinarySymlink(File(nativeLibDir, "libadb.so"), File(binDir, "adb"))
        val bbExe = File(nativeLibDir, "libbusybox_cli.so")
        for (applet in listOf("busybox", "awk", "sed", "grep", "tar", "find", "diff", "timeout", "realpath")) {
            refreshBinarySymlink(bbExe, File(binDir, applet))
        }

        val ptyBinPath = File(nativeLibDir, "libopencode_pty.so").absolutePath
        val dlfixLibPath = File(nativeLibDir, "libopencode_dlfix.so").absolutePath
        val rgPath = File(nativeLibDir, "libopencode_rg.so").absolutePath

        val defaultProjects = if (hasExternalStorageAccess()) {
            File(Environment.getExternalStorageDirectory(), "OpenCode").apply { mkdirs() }
        } else {
            File(filesDir, "Documents").apply { mkdirs() }
        }
        File(filesDir, "Documents").mkdirs()

        val existingPath = System.getenv("PATH") ?: "/system/bin:/system/xbin"
        val mergedPath = "${binDir.absolutePath}:$nativeLibDir:$existingPath"

        Os.setenv("HOME", home, true)
        Os.setenv("RUNE_DIRS_ROOT", home, true)
        Os.setenv("XDG_DATA_HOME", data, true)
        Os.setenv("XDG_CONFIG_HOME", config, true)
        Os.setenv("XDG_STATE_HOME", state, true)
        Os.setenv("XDG_CACHE_HOME", cache, true)
        Os.setenv("TMPDIR", tmp, true)
        Os.setenv("SHELL", "/system/bin/sh", true)
        Os.setenv("PATH", mergedPath, true)
        Os.setenv("LD_LIBRARY_PATH", nativeLibDir, true)
        Os.setenv("OPENCODE_ANDROID_NATIVE_LIB_DIR", nativeLibDir, true)
        Os.setenv("OPENCODE_ANDROID_ENGINE_DIR", engineDir.absolutePath, true)
        Os.setenv("OPENCODE_ANDROID_PROJECTS_DIR", defaultProjects.absolutePath, true)
        Os.setenv("OPENCODE_RIPGREP_PATH", rgPath, true)
        Os.setenv("OPENCODE_DISABLE_FFF", "1", true)
        Os.setenv("OPENCODE_DISABLE_FILEWATCHER", "1", true)
        Os.setenv("OPENCODE_FILEWATCHER_DISABLE", "1", true)
        Os.setenv("OPENCODE_EXPERIMENTAL_FILEWATCHER", "false", true)
        Os.setenv("OPENCODE_DISABLE_AUTOUPDATE", "1", true)
        Os.setenv("OPENCODE_DISABLE_SHARE", "1", true)
        Os.setenv("OPENCODE_DISABLE_CHANNEL_DB", "1", true)
        Os.setenv("OPENCODE_DISABLE_CLAUDE_CODE", "1", true)
        Os.setenv("OPENCODE_BROWSER_ALLOW_PRIVATE_LAN", "0", true)
        Os.setenv("DO_NOT_TRACK", "1", true)
        Os.setenv("DISABLE_TELEMETRY", "1", true)
        Os.setenv("TELEMETRY_DISABLED", "1", true)
        Os.setenv("BUN_BE_QUIET", "1", true)
        Os.setenv("BUN_JSC_useZombieMode", "false", true)
        Os.setenv("BUN_INSTALL_CACHE_DIR", File(tmp, "bun-cache").absolutePath, true)
        // Enforce strict owner-only permissions on private app directories & state files.
        for (dirPath in listOf(home, data, config, state, cache, engineDir.absolutePath,
            File(data, "opencode").absolutePath,
            File(config, "opencode").absolutePath,
            File(state, "opencode").absolutePath)) {
            try { File(dirPath).mkdirs(); Os.chmod(dirPath, 448) } catch (_: Throwable) {}
        }
        for (secretFile in listOf(
            File(File(config, "opencode"), "opencode.json"),
            File(File(state, "opencode"), "service.json"))) {
            try { if (secretFile.exists()) Os.chmod(secretFile.absolutePath, 384) } catch (_: Throwable) {}
        }
        // Clean up legacy channel registration file if present.
        try { File(File(state, "opencode"), "service-android-termux.json").delete() } catch (_: Throwable) {}
        Os.setenv("OPENCODE_PTY_BIN", ptyBinPath, true)
        Os.setenv("LD_PRELOAD", dlfixLibPath, true)
        Os.setenv("OPENCODE_PTY_SOCKET_DIR", tmp, true)
        Os.setenv("RISH_APPLICATION_ID", packageName, true)
        Os.setenv("ANDROID_ADB_SERVER_PORT", "5037", true)
        Os.setenv("NO_PROXY", "127.0.0.1,localhost,::1", true)
        Os.setenv("no_proxy", "127.0.0.1,localhost,::1", true)
        if (tlsFile != null) {
            Os.setenv("SSL_CERT_FILE", tlsFile.absolutePath, true)
            Os.setenv("CURL_CA_BUNDLE", tlsFile.absolutePath, true)
            Os.setenv("GIT_SSL_CAINFO", tlsFile.absolutePath, true)
        }

        try {
            val ctl = OpencodeControlServer.getOrStart(applicationContext)
            ctl.baseUrl()?.let { url ->
                Os.setenv("OPENCODE_ANDROID_CTL_URL", url, true)
                Os.setenv("OPENCODE_ANDROID_CTL_TOKEN", ctl.token(), true)
                Os.setenv("DSH_ANDROID_CTL_URL", url, true)
                Os.setenv("DSH_ANDROID_CTL_TOKEN", ctl.token(), true)
            }
        } catch (t: Throwable) {
            android.util.Log.w("OpencodeActivity", "Control server start warning: ${t.message}")
        }

        ensureAgentInstructionsAndPresets(configDir, engineDir)
        ensureLocalServerAuthAndCleanStaleService(configDir, File(state), engineVersion)

        nativeInitTls(applicationContext)
        startServerService()

        Thread {
            ShizukuBridge.requestPermissionIfNeeded()
            if (!ShizukuBridge.hasPermission() && !ControlPrefs.adbTarget(applicationContext).isEmpty()) {
                AdbBridge.autoConnectIfNeeded(applicationContext)
            }
        }.start()

        super.onCreate(savedInstanceState)
        requestRuntimePermissionsOnce()
        CrashRecorder.showIfPending(this)
        mainHandler.postDelayed({
            try { ControlPanelDialog.showQuickSetupIfNeeded(this) } catch (_: Throwable) {}
        }, 800)

        if (intent?.getBooleanExtra(OpencodeServerService.EXTRA_OPEN_CONTROLS, false) == true) {
            mainHandler.postDelayed({ ControlPanelDialog.showControlPanel(this) }, 300)
        }
    }

    override fun onResume() {
        super.onResume()
        ShizukuBridge.requestPermissionIfNeeded()
        if (!ShizukuBridge.hasPermission()) {
            AdbBridge.startDiscovery(applicationContext)
        }
    }

    override fun onPause() {
        AdbBridge.stopDiscovery(applicationContext)
        super.onPause()
    }

    override fun onDestroy() {
        AdbBridge.stopDiscovery(applicationContext)
        super.onDestroy()
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE) {
            try { nativeTrimMemory(level) } catch (_: Throwable) {}
        }
        if (level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND) {
            sendSidecarGcSignal(filesDir)
            TarGzExtractor.pruneLogs(File(filesDir, "state/opencode/log"))
            TarGzExtractor.deleteRecursive(File(cacheDir, "tmp/bun-cache"))
        }
    }

    override fun onLowMemory() {
        super.onLowMemory()
        try { nativeTrimMemory(ComponentCallbacks2.TRIM_MEMORY_COMPLETE) } catch (_: Throwable) {}
        sendSidecarGcSignal(filesDir)
        TarGzExtractor.deleteRecursive(File(cacheDir, "tmp/bun-cache"))
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_MENU) {
            try {
                window.decorView.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            } catch (_: Throwable) {}
            ControlPanelDialog.showControlPanel(this)
            return true
        }
        return super.onKeyUp(keyCode, event)
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        if (intent?.getBooleanExtra(OpencodeServerService.EXTRA_OPEN_CONTROLS, false) == true) {
            ControlPanelDialog.showControlPanel(this)
        }
    }

    private fun ensureAgentInstructionsAndPresets(configDir: File, engineDir: File) {
        val opencodeCfgDir = File(configDir, "opencode").apply { mkdirs() }
        val agentsFile = File(opencodeCfgDir, "AGENTS.md")
        val block = buildString {
            append(AGENTS_BEGIN).append('\n')
            append("# OpenCode Rune Android Native ARM64 Environment\n")
            append("- Running directly on Android Bionic ARM64 (`Opencode v2.6.6` on `bun --smol`, zero root/proot).\n")
            append("- Device control CLIs ready on `PATH`:\n")
            append("  - `rish -c \"<cmd>\"` / `opencode-ctl sys \"<cmd>\"`: run shell commands as `uid=2000(shell)` over Shizuku v11-v13 or paired Wireless Debugging (auto-discovered via NSD).\n")
            append("  - `opencode-ctl status`: live telemetry (battery, All-Files storage, Shizuku, Wireless ADB status).\n")
            append("  - `opencode-ctl notify <title> <msg>`, `opencode-ctl toast <msg>`, `opencode-ctl open <url_or_path>`, `xdg-open`, `adb`, `rg`, `busybox` (`awk`, `sed`, `grep`, `tar`, `find`, `timeout`).\n")
            append("- Shared storage (`/storage/emulated/0`) is directly writable once All-Files Access is granted.\n")
            append("- Engine extracted at `").append(engineDir.absolutePath).append("`.\n")
            append(AGENTS_END).append('\n')
        }
        try {
            val prev = if (agentsFile.isFile) agentsFile.readText() else ""
            val s = prev.indexOf(AGENTS_BEGIN)
            val e = prev.indexOf(AGENTS_END)
            val next = if (s >= 0 && e > s) {
                prev.substring(0, s) + block + prev.substring(e + AGENTS_END.length).trimStart('\n')
            } else if (prev.isEmpty()) {
                block
            } else {
                prev.trimEnd() + "\n\n" + block
            }
            if (next != prev) agentsFile.writeText(next)
        } catch (_: Throwable) {
        }

        // Keep opencode.json clean so OpenCode's native built-in providers (OpenCode Free,
        // DeepSeek, OpenAI, Anthropic, etc.) load reliably without --no-install npm failures.
        // Also migrate legacy seeded config if present.
        val cfgFile = File(opencodeCfgDir, "opencode.json")
        val cleanCfg = "{\n  \"${"$"}schema\": \"https://opencode.ai/config.json\"\n}\n"
        if (!cfgFile.exists()) {
            try { cfgFile.writeText(cleanCfg) } catch (_: Throwable) {}
        } else {
            try {
                val cur = cfgFile.readText()
                if (cur.contains("\"DeepSeek Anthropic API (chat-demo protocol, BYOK)\"")
                    && cur.contains("\"Local Free ARM64 Server (127.0.0.1:8080, No API Key)\"")
                ) {
                    cfgFile.writeText(cleanCfg)
                }
            } catch (_: Throwable) {}
        }
    }

    private fun refreshBinarySymlink(target: File, link: File) {
        if (!target.exists()) return
        try {
            if (link.exists() || isSymlink(link)) link.delete()
            Os.symlink(target.absolutePath, link.absolutePath)
        } catch (_: Throwable) {
        }
    }

    private fun isSymlink(file: File): Boolean =
        try {
            Os.lstat(file.absolutePath)
            true
        } catch (_: Throwable) {
            false
        }

    /**
     * Guarantees OpenCode 2.6.x and Rune always share the exact same loopback Basic auth password
     * (preventing "Signed out of this server" 401 errors across app upgrades/restarts), and kills
     * any stale `libbun`/`opencode` daemon whose version or password does not match.
     */
    private fun ensureLocalServerAuthAndCleanStaleService(configDir: File, stateDir: File, engineStamp: String) {
        val expectedVer = engineStamp.substringBefore('-')
        val cfgOcDir = File(configDir, "opencode").apply { mkdirs() }
        val cfgSvcFile = File(cfgOcDir, "service.json")
        var password = ""
        try {
            if (cfgSvcFile.isFile) {
                password = JSONObject(cfgSvcFile.readText()).optString("password", "").trim()
            }
        } catch (_: Throwable) {
        }
        if (password.length < 16) {
            val raw = ByteArray(32)
            SecureRandom().nextBytes(raw)
            password = Base64.encodeToString(raw, Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING)
            try {
                val obj = JSONObject().put("password", password)
                cfgSvcFile.writeText(obj.toString(2) + "\n")
                Os.chmod(cfgSvcFile.absolutePath, 384)
            } catch (_: Throwable) {
            }
        } else {
            try { Os.chmod(cfgSvcFile.absolutePath, 384) } catch (_: Throwable) {}
        }
        try { Os.setenv("OPENCODE_SERVER_PASSWORD", password, true) } catch (_: Throwable) {}

        // If a stale state/opencode/service.json remains from an older version or different password,
        // stop that old daemon cleanly and remove the registration so Rune spawns a matching one.
        val stateSvcFile = File(File(stateDir, "opencode"), "service.json")
        if (stateSvcFile.isFile) {
            try {
                val obj = JSONObject(stateSvcFile.readText())
                val pid = obj.optInt("pid", -1)
                val ver = obj.optString("version", "")
                val curPw = obj.optString("password", "")
                val alive = pid > 1 && pid != Process.myPid() && File("/proc/$pid/cmdline").isFile
                val cmdline = if (alive) {
                    try { File("/proc/$pid/cmdline").readText() } catch (_: Throwable) { "" }
                } else ""
                val isOurDaemon = cmdline.contains("libbun") || cmdline.contains("opencode")
                val matches = alive && isOurDaemon && ver == expectedVer && curPw == password
                if (!matches) {
                    if (alive && isOurDaemon) {
                        try { Process.sendSignal(pid, 15) } catch (_: Throwable) {}
                    }
                    stateSvcFile.delete()
                }
            } catch (_: Throwable) {
                try { stateSvcFile.delete() } catch (_: Throwable) {}
            }
        }
    }

    private fun resolveBundledEngineVersion(): String =
        try {
            assets.open("opencode-engine.manifest.json").use { input ->
                val txt = input.bufferedReader().use { it.readText() }
                JSONObject(txt).optString("version", ENGINE_VERSION).ifEmpty { ENGINE_VERSION }
            }
        } catch (_: Throwable) {
            ENGINE_VERSION
        }

    private fun ensureTlsCerts(): File? {
        val tlsDir = File(filesDir, "etc/tls").apply { mkdirs() }
        val certOut = File(tlsDir, "cert.pem")
        if (certOut.isFile && certOut.length() > 10_000) return certOut
        return try {
            assets.open("cert.pem").use { input ->
                certOut.outputStream().use { output -> input.copyTo(output) }
            }
            certOut
        } catch (_: Throwable) {
            null
        }
    }

    private fun startServerService() {
        val intent = Intent(this, OpencodeServerService::class.java)
        try {
            if (Build.VERSION.SDK_INT >= 26) startForegroundService(intent)
            else startService(intent)
        } catch (_: Throwable) {
        }
    }

    private fun hasExternalStorageAccess(): Boolean =
        if (Build.VERSION.SDK_INT >= 30) Environment.isExternalStorageManager()
        else checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

    private fun requestRuntimePermissionsOnce() {
        val marker = File(filesDir, ".permissions_requested_v3")
        if (marker.exists()) return
        try { marker.writeText("1") } catch (_: Throwable) {}

        val perms = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            perms.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (Build.VERSION.SDK_INT < 30) {
            if (checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED) {
                perms.add(Manifest.permission.READ_EXTERNAL_STORAGE)
            }
            if (checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED) {
                perms.add(Manifest.permission.WRITE_EXTERNAL_STORAGE)
            }
        }
        if (perms.isNotEmpty()) {
            requestPermissions(perms.toTypedArray(), 101)
        }
    }
}
