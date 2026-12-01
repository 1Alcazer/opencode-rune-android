package ai.opencode.rune

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.Settings
import android.system.Os
import dev.rune.RuneActivity
import java.io.File

/**
 * Android entrypoint for OpenCode Rune.
 *
 * Populates writable sandbox paths, bundles CLI symlinks (`opencode`, `rg`), extracts TLS roots,
 * keeps the local `opencode serve --service` alive via [OpencodeServerService], and initializes
 * Android's platform TLS certificate verifier before [RuneActivity.onCreate] launches `start()`.
 */
class OpencodeActivity : RuneActivity() {
    companion object {
        init {
            System.loadLibrary("c++_shared")
            System.loadLibrary("opencode_android")
        }
    }

    private external fun nativeInitTls(context: Context)

    override fun onCreate(savedInstanceState: Bundle?) {
        val home = filesDir.absolutePath
        val data = File(filesDir, "data").apply { mkdirs() }.absolutePath
        val config = File(filesDir, "config").apply { mkdirs() }.absolutePath
        val state = File(filesDir, "state").apply { mkdirs() }.absolutePath
        val binDir = File(filesDir, "bin").apply { mkdirs() }
        val cache = cacheDir.absolutePath
        val tmp = File(cacheDir, "tmp").apply { mkdirs() }.absolutePath
        val tlsFile = ensureTlsCerts()

        val nativeLibDir = applicationInfo.nativeLibraryDir
        refreshBinarySymlink(File(nativeLibDir, "libopencode_cli.so"), File(binDir, "opencode"))
        refreshBinarySymlink(File(nativeLibDir, "libopencode_rg.so"), File(binDir, "rg"))
        val ptyBinPath = File(nativeLibDir, "libopencode_pty.so").absolutePath
        val rustPtyLibPath = File(nativeLibDir, "librust_pty_bun.so").absolutePath
        val dlfixLibPath = File(nativeLibDir, "libopencode_dlfix.so").absolutePath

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
        Os.setenv("OPENCODE_ANDROID_PROJECTS_DIR", defaultProjects.absolutePath, true)
        Os.setenv("OPENCODE_DISABLE_FFF", "1", true)
        Os.setenv("OPENCODE_DISABLE_FILEWATCHER", "1", true)
        Os.setenv("OPENCODE_FILEWATCHER_DISABLE", "1", true)
        Os.setenv("OPENCODE_PTY_BIN", ptyBinPath, true)
        Os.setenv("BUN_PTY_LIB", rustPtyLibPath, true)
        Os.setenv("LD_PRELOAD", dlfixLibPath, true)
        Os.setenv("OPENCODE_PTY_SOCKET_DIR", tmp, true)
        Os.setenv("NO_PROXY", "127.0.0.1,localhost,::1", true)
        Os.setenv("no_proxy", "127.0.0.1,localhost,::1", true)
        if (tlsFile != null) {
            Os.setenv("SSL_CERT_FILE", tlsFile.absolutePath, true)
            Os.setenv("CURL_CA_BUNDLE", tlsFile.absolutePath, true)
        }

        nativeInitTls(applicationContext)
        startServerService()

        super.onCreate(savedInstanceState)
        requestRuntimePermissionsOnce()
    }

    private fun refreshBinarySymlink(target: File, link: File) {
        if (!target.exists()) return
        try {
            if (link.exists() || isSymlink(link)) {
                link.delete()
            }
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
        if (certOut.isFile && certOut.length() > 10_000) {
            return certOut
        }
        return try {
            assets.open("cert.pem").use { input ->
                certOut.outputStream().use { output ->
                    input.copyTo(output)
                }
            }
            certOut
        } catch (_: Throwable) {
            null
        }
    }

    private fun startServerService() {
        val intent = Intent(this, OpencodeServerService::class.java)
        try {
            if (Build.VERSION.SDK_INT >= 26) {
                startForegroundService(intent)
            } else {
                startService(intent)
            }
        } catch (_: Throwable) {
        }
    }

    private fun hasExternalStorageAccess(): Boolean =
        if (Build.VERSION.SDK_INT >= 30) {
            Environment.isExternalStorageManager()
        } else {
            checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED
        }

    private fun requestRuntimePermissionsOnce() {
        val marker = File(filesDir, ".permissions_requested_v2")
        if (marker.exists()) return
        try {
            marker.writeText("1")
        } catch (_: Throwable) {
        }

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
        if (Build.VERSION.SDK_INT >= 30 && !Environment.isExternalStorageManager()) {
            try {
                val uri = Uri.parse("package:$packageName")
                startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, uri))
            } catch (_: Throwable) {
            }
        }
    }
}
