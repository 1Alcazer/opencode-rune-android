#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

/**
 * Lean Bionic ARM64 native launcher for bundled OpenCode v2.6.1 running on Bun 1.4.5 --smol.
 * Placed in nativeLibraryDir as libopencode_cli.so for full W^X SELinux compliance on Android 15/16.
 */
int main(int argc, char **argv) {
    const char *lib_dir = getenv("OPENCODE_ANDROID_NATIVE_LIB_DIR");
    if (!lib_dir || !lib_dir[0]) {
        fprintf(stderr, "opencode-cli: OPENCODE_ANDROID_NATIVE_LIB_DIR is not set\n");
        return 127;
    }

    char bun_path[PATH_MAX];
    if (snprintf(bun_path, sizeof(bun_path), "%s/libbun.so", lib_dir) >= (int)sizeof(bun_path)) {
        fprintf(stderr, "opencode-cli: libbun path overflow\n");
        return 127;
    }

    char eng_buf[PATH_MAX];
    const char *engine_dir = getenv("OPENCODE_ANDROID_ENGINE_DIR");
    if (!engine_dir || !engine_dir[0]) {
        const char *home = getenv("HOME");
        if (!home || !home[0]) {
            fprintf(stderr, "opencode-cli: neither OPENCODE_ANDROID_ENGINE_DIR nor HOME is set\n");
            return 127;
        }
        if (snprintf(eng_buf, sizeof(eng_buf), "%s/opencode", home) >= (int)sizeof(eng_buf)) {
            fprintf(stderr, "opencode-cli: engine path overflow\n");
            return 127;
        }
        engine_dir = eng_buf;
    }

    char entry_js[PATH_MAX];
    char cfg_arg[PATH_MAX];
    char rg_path[PATH_MAX];
    char pty_path[PATH_MAX];
    if (snprintf(entry_js, sizeof(entry_js), "%s/index.js", engine_dir) >= (int)sizeof(entry_js) ||
        snprintf(cfg_arg, sizeof(cfg_arg), "--config=%s/bunfig.toml", engine_dir) >= (int)sizeof(cfg_arg) ||
        snprintf(rg_path, sizeof(rg_path), "%s/libopencode_rg.so", lib_dir) >= (int)sizeof(rg_path) ||
        snprintf(pty_path, sizeof(pty_path), "%s/libopencode_pty.so", lib_dir) >= (int)sizeof(pty_path)) {
        fprintf(stderr, "opencode-cli: path overflow\n");
        return 127;
    }

    /* Ensure all app-private state (opencode.db, WAL, service.json, logs) is owner-only (0600/0700). */
    umask(0077);

    setenv("OPENCODE_DISABLE_AUTOUPDATE", "1", 0);
    setenv("OPENCODE_DISABLE_FILEWATCHER", "1", 0);
    setenv("OPENCODE_FILEWATCHER_DISABLE", "1", 0);
    setenv("OPENCODE_EXPERIMENTAL_FILEWATCHER", "false", 0);
    setenv("OPENCODE_DISABLE_FFF", "1", 0);
    setenv("OPENCODE_DISABLE_SHARE", "1", 0);
    setenv("OPENCODE_DISABLE_CHANNEL_DB", "1", 0);
    setenv("OPENCODE_DISABLE_CLAUDE_CODE", "1", 0);
    setenv("OPENCODE_BROWSER_ALLOW_PRIVATE_LAN", "0", 0);
    setenv("DO_NOT_TRACK", "1", 0);
    setenv("DISABLE_TELEMETRY", "1", 0);
    setenv("TELEMETRY_DISABLED", "1", 0);
    setenv("BUN_BE_QUIET", "1", 0);
    setenv("BUN_JSC_useZombieMode", "false", 0);
    setenv("OPENCODE_PTY_BIN", pty_path, 0);
    setenv("OPENCODE_RIPGREP_PATH", rg_path, 0);

    if (!getenv("OPENCODE_PTY_SOCKET_DIR")) {
        const char *tmp = getenv("TMPDIR");
        if (tmp && tmp[0]) {
            setenv("OPENCODE_PTY_SOCKET_DIR", tmp, 1);
        }
    }

    const char *cur_ld = getenv("LD_LIBRARY_PATH");
    if (!cur_ld || !strstr(cur_ld, lib_dir)) {
        if (cur_ld && cur_ld[0]) {
            char merged[PATH_MAX * 2];
            if (snprintf(merged, sizeof(merged), "%s:%s", lib_dir, cur_ld) < (int)sizeof(merged)) {
                setenv("LD_LIBRARY_PATH", merged, 1);
            }
        } else {
            setenv("LD_LIBRARY_PATH", lib_dir, 1);
        }
    }

    /* Extra flags: --smol (low-RAM GC mode), --no-install, --no-env-file, --no-warnings,
       --config=..., --user-agent=..., <entry_js>, plus original argv[1..]. */
    size_t extra = 8;
    size_t total = extra + (size_t)(argc > 1 ? argc - 1 : 0) + 1;
    char **new_argv = (char **)calloc(total, sizeof(char *));
    if (!new_argv) {
        perror("opencode-cli: calloc");
        return 127;
    }

    char cfg_file[PATH_MAX];
    int has_bunfig = (snprintf(cfg_file, sizeof(cfg_file), "%s/bunfig.toml", engine_dir) < (int)sizeof(cfg_file))
                     && (access(cfg_file, R_OK) == 0);

    size_t idx = 0;
    new_argv[idx++] = bun_path;
    new_argv[idx++] = "--smol";
    new_argv[idx++] = "--no-install";
    new_argv[idx++] = "--no-env-file";
    new_argv[idx++] = "--no-warnings";
    if (has_bunfig) {
        new_argv[idx++] = cfg_arg;
    }
    new_argv[idx++] = "--user-agent=opencode/latest/2.6.6/cli";
    new_argv[idx++] = entry_js;
    for (int i = 1; i < argc; i++) {
        new_argv[idx++] = argv[i];
    }
    new_argv[idx] = NULL;

    execv(bun_path, new_argv);
    fprintf(stderr, "opencode-cli: execv(%s) failed: %s\n", bun_path, strerror(errno));
    free(new_argv);
    return 127;
}
