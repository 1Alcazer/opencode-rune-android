package ai.opencode.rune

import android.content.Context
import android.os.Bundle
import android.system.Os
import dev.rune.RuneActivity
import java.io.File

/**
 * Android entrypoint for OpenCode Rune.
 *
 * Populates writable sandbox paths and initializes Android's platform TLS certificate verifier
 * before [RuneActivity.onCreate] constructs `RuneView` and invokes `nativeInit()` -> `start()`.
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
        val cache = cacheDir.absolutePath
        val tmp = File(cacheDir, "tmp").apply { mkdirs() }.absolutePath

        Os.setenv("HOME", home, true)
        Os.setenv("RUNE_DIRS_ROOT", home, true)
        Os.setenv("XDG_DATA_HOME", data, true)
        Os.setenv("XDG_CONFIG_HOME", config, true)
        Os.setenv("XDG_STATE_HOME", state, true)
        Os.setenv("XDG_CACHE_HOME", cache, true)
        Os.setenv("TMPDIR", tmp, true)

        nativeInitTls(applicationContext)

        super.onCreate(savedInstanceState)
    }
}
