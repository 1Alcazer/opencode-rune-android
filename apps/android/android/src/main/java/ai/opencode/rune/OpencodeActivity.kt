package ai.opencode.rune

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.system.Os
import android.util.TypedValue
import android.view.Gravity
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.TextView
import dev.rune.RuneActivity
import java.io.File

/**
 * Android entrypoint for OpenCode Rune (`v0.0.4`).
 *
 * Extracts OpenCode 2.5.1 (`bun --smol`) cleanly, launches the zero-root [OpencodeControlServer]
 * (`Shizuku v11–v13` + `NsdManager` Wireless ADB + `rish` + `opencode-ctl`), exports Bionic
 * execution & control paths before [RuneActivity.onCreate] initializes `opencode_desktop`, and
 * presents a one-tap Plug & Play setup & quick-control button.
 */
class OpencodeActivity : RuneActivity() {
    companion object {
        private const val ENGINE_VERSION = "2.5.1-r1"
        private const val AGENTS_BEGIN = "<!-- OPENCODE-ANDROID-CONTROL-START -->"
        private const val AGENTS_END = "<!-- OPENCODE-ANDROID-CONTROL-END -->"

        init {
            System.loadLibrary("c++_shared")
            System.loadLibrary("opencode_android")
        }
    }

    private val mainHandler = Handler(Looper.getMainLooper())

    private external fun nativeInitTls(context: Context)

    override fun onCreate(savedInstanceState: Bundle?) {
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

        try {
            TarGzExtractor.ensureExtracted(this, "opencode-engine.tar.gz", engineDir, ENGINE_VERSION)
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
        Os.setenv("OPENCODE_DISABLE_AUTOUPDATE", "1", true)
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

        nativeInitTls(applicationContext)
        startServerService()

        AdbBridge.startDiscovery(applicationContext)
        Thread {
            ShizukuBridge.requestPermissionIfNeeded()
            AdbBridge.autoConnectIfNeeded(applicationContext)
        }.start()

        super.onCreate(savedInstanceState)
        attachControlBadge()
        requestRuntimePermissionsOnce()
        mainHandler.postDelayed({ ControlPanelDialog.showQuickSetupIfNeeded(this) }, 800)

        if (intent?.getBooleanExtra(OpencodeServerService.EXTRA_OPEN_CONTROLS, false) == true) {
            mainHandler.postDelayed({ ControlPanelDialog.showControlPanel(this) }, 300)
        }
    }

    override fun onResume() {
        super.onResume()
        AdbBridge.startDiscovery(applicationContext)
        ShizukuBridge.requestPermissionIfNeeded()
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        if (intent?.getBooleanExtra(OpencodeServerService.EXTRA_OPEN_CONTROLS, false) == true) {
            ControlPanelDialog.showControlPanel(this)
        }
    }

    private fun attachControlBadge() {
        try {
            val dm = resources.displayMetrics
            val dp = { v: Int -> TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), dm).toInt() }
            val btn = TextView(this).apply {
                text = "CTL"
                textSize = 11f
                setTextColor(Color.WHITE)
                gravity = Gravity.CENTER
                background = GradientDrawable().apply {
                    shape = GradientDrawable.RECTANGLE
                    cornerRadius = dp(14).toFloat()
                    setColor(Color.argb(150, 28, 32, 42))
                    setStroke(dp(1), Color.argb(90, 255, 255, 255))
                }
                setOnClickListener { ControlPanelDialog.showControlPanel(this@OpencodeActivity) }
            }
            val lp = FrameLayout.LayoutParams(dp(44), dp(28), Gravity.TOP or Gravity.END).apply {
                topMargin = dp(38)
                rightMargin = dp(10)
            }
            window.addContentView(btn, lp)
        } catch (_: Throwable) {
        }
    }

    private fun ensureAgentInstructionsAndPresets(configDir: File, engineDir: File) {
        val opencodeCfgDir = File(configDir, "opencode").apply { mkdirs() }
        val agentsFile = File(opencodeCfgDir, "AGENTS.md")
        val block = buildString {
            append(AGENTS_BEGIN).append('\n')
            append("# OpenCode Rune Android Native ARM64 Environment\n")
            append("- Running directly on Android Bionic ARM64 (`Opencode v2.5.1` on `bun --smol`, zero root/proot).\n")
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

        // Seed OpenCode config template only when no user opencode.json exists yet:
        // includes DeepSeek API (chat-demo Anthropic-compatible deepseek-flash + standard models, BYOK)
        // and free zero-key Local ARM64 / LAN server endpoint (e.g. aion_serve / llama.cpp on 127.0.0.1:8080).
        val cfgFile = File(opencodeCfgDir, "opencode.json")
        if (!cfgFile.exists()) {
            val defaultCfg = """
{
  "${"$"}schema": "https://opencode.ai/config.json",
  "provider": {
    "deepseek-anthropic": {
      "npm": "@ai-sdk/anthropic",
      "name": "DeepSeek Anthropic API (chat-demo protocol, BYOK)",
      "options": {
        "baseURL": "https://api.deepseek.com/anthropic/v1"
      },
      "models": {
        "deepseek-flash": { "name": "DeepSeek Flash" },
        "deepseek-chat": { "name": "DeepSeek Chat" },
        "deepseek-reasoner": { "name": "DeepSeek Reasoner" }
      }
    },
    "local-free": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "Local Free ARM64 Server (127.0.0.1:8080, No API Key)",
      "options": {
        "baseURL": "http://127.0.0.1:8080/v1",
        "apiKey": "local-free"
      },
      "models": {
        "local-model": { "name": "Local GGUF / aion_serve" }
      }
    }
  }
}
""".trimIndent() + "\n"
            try {
                cfgFile.writeText(defaultCfg)
            } catch (_: Throwable) {
            }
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
