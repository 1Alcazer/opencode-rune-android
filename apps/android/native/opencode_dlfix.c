#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef void *(*dlopen_fn)(const char *, int);

static const char *map_bun_native_lib(const char *filename, char *buf, size_t bufsz, int *is_bun_tmp) {
    *is_bun_tmp = 0;
    if (!filename || !filename[0]) {
        return NULL;
    }

    const char *libdir = getenv("OPENCODE_ANDROID_NATIVE_LIB_DIR");
    if (!libdir || !libdir[0]) {
        return NULL;
    }

    const char *base = strrchr(filename, '/');
    const char *name = base ? base + 1 : filename;
    const char *mapped = NULL;

    if (strncmp(name, ".bun-", 5) == 0) {
        *is_bun_tmp = 1;
        struct stat st;
        if (stat(filename, &st) == 0) {
            if (st.st_size == 27128904) {
                mapped = "libopentui_bun.so";
            } else if (st.st_size == 529432) {
                mapped = "librust_pty_bun.so";
            }
        }
    } else if (strcmp(name, "librust_pty_arm64.so") == 0 || strcmp(name, "librust_pty.so") == 0) {
        mapped = "librust_pty_bun.so";
    } else if (strcmp(name, "libopentui.so") == 0) {
        mapped = "libopentui_bun.so";
    }

    if (!mapped) {
        return NULL;
    }

    int n = snprintf(buf, bufsz, "%s/%s", libdir, mapped);
    if (n <= 0 || (size_t)n >= bufsz) {
        return NULL;
    }
    return buf;
}

void *dlopen(const char *filename, int flag) {
    static dlopen_fn real_dlopen = NULL;
    if (!real_dlopen) {
        real_dlopen = (dlopen_fn)dlsym(RTLD_NEXT, "dlopen");
    }
    if (!real_dlopen) {
        return NULL;
    }

    char redirect[1024];
    int is_bun_tmp = 0;
    const char *alt = map_bun_native_lib(filename, redirect, sizeof(redirect), &is_bun_tmp);
    if (alt) {
        void *handle = real_dlopen(alt, flag);
        if (handle && is_bun_tmp) {
            unlink(filename);
        }
        return handle;
    }
    return real_dlopen(filename, flag);
}
