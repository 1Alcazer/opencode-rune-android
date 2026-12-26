#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <libgen.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <unistd.h>

typedef struct {
    char *buf;
    size_t len;
    size_t cap;
} StrBuf;

static void sb_init(StrBuf *sb, size_t cap) {
    sb->cap = cap ? cap : 1024;
    sb->buf = (char *)malloc(sb->cap);
    sb->len = 0;
    if (sb->buf) sb->buf[0] = '\0';
}

static void sb_append_n(StrBuf *sb, const char *s, size_t n) {
    if (!sb->buf || !s || n == 0) return;
    if (sb->len + n + 1 > sb->cap) {
        size_t ncap = sb->cap;
        while (ncap < sb->len + n + 1) ncap *= 2;
        char *nb = (char *)realloc(sb->buf, ncap);
        if (!nb) return;
        sb->buf = nb;
        sb->cap = ncap;
    }
    memcpy(sb->buf + sb->len, s, n);
    sb->len += n;
    sb->buf[sb->len] = '\0';
}

static void sb_append(StrBuf *sb, const char *s) {
    if (s) sb_append_n(sb, s, strlen(s));
}

static void sb_append_json_str(StrBuf *sb, const char *s) {
    sb_append_n(sb, "\"", 1);
    for (const unsigned char *p = (const unsigned char *)s; p && *p; p++) {
        unsigned char c = *p;
        switch (c) {
            case '"': sb_append(sb, "\\\""); break;
            case '\\': sb_append(sb, "\\\\"); break;
            case '\n': sb_append(sb, "\\n"); break;
            case '\r': sb_append(sb, "\\r"); break;
            case '\t': sb_append(sb, "\\t"); break;
            default:
                if (c < 0x20) {
                    char esc[8];
                    snprintf(esc, sizeof(esc), "\\u%04x", c);
                    sb_append(sb, esc);
                } else {
                    sb_append_n(sb, (const char *)p, 1);
                }
        }
    }
    sb_append_n(sb, "\"", 1);
}

static int parse_ctl_port(const char *url) {
    if (!url) return -1;
    const char *p = strstr(url, "127.0.0.1:");
    if (!p) {
        p = strstr(url, "localhost:");
        if (!p) return -1;
        p += 10;
    } else {
        p += 10;
    }
    int port = atoi(p);
    return (port > 0 && port <= 65535) ? port : -1;
}

static const char *get_ctl_url(void) {
    const char *u = getenv("OPENCODE_ANDROID_CTL_URL");
    if (u && u[0]) return u;
    return getenv("DSH_ANDROID_CTL_URL");
}

static const char *get_ctl_token(void) {
    const char *t = getenv("OPENCODE_ANDROID_CTL_TOKEN");
    if (t && t[0]) return t;
    return getenv("DSH_ANDROID_CTL_TOKEN");
}

static int http_call_full(const char *method, const char *path, const char *body,
                          int *out_status, StrBuf *out_hdrs, StrBuf *out_body) {
    const char *ctl_url = get_ctl_url();
    const char *ctl_tok = get_ctl_token();
    int port = parse_ctl_port(ctl_url);
    if (port <= 0) {
        fprintf(stderr, "opencode-ctl: OPENCODE_ANDROID_CTL_URL is not set or invalid (must run inside OpenCode Rune Android)\n");
        return 2;
    }

    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        perror("opencode-ctl: socket");
        return 2;
    }

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);

    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        perror("opencode-ctl: connect");
        close(fd);
        return 2;
    }

    size_t body_len = body ? strlen(body) : 0;
    StrBuf req;
    sb_init(&req, 512 + body_len);
    char hdr[512];
    snprintf(hdr, sizeof(hdr),
             "%s %s HTTP/1.1\r\n"
             "Host: 127.0.0.1:%d\r\n"
             "Connection: close\r\n"
             "Content-Type: application/json; charset=utf-8\r\n"
             "Content-Length: %zu\r\n",
             method, path, port, body_len);
    sb_append(&req, hdr);
    if (ctl_tok && ctl_tok[0]) {
        sb_append(&req, "Authorization: Bearer ");
        sb_append(&req, ctl_tok);
        sb_append(&req, "\r\n");
    }
    sb_append(&req, "\r\n");
    if (body_len > 0) sb_append_n(&req, body, body_len);

    size_t sent = 0;
    while (sent < req.len) {
        ssize_t w = send(fd, req.buf + sent, req.len - sent, 0);
        if (w <= 0) {
            if (w < 0 && errno == EINTR) continue;
            perror("opencode-ctl: send");
            free(req.buf);
            close(fd);
            return 2;
        }
        sent += (size_t)w;
    }
    free(req.buf);

    StrBuf raw;
    sb_init(&raw, 4096);
    char tmp[4096];
    for (;;) {
        ssize_t r = recv(fd, tmp, sizeof(tmp), 0);
        if (r > 0) {
            sb_append_n(&raw, tmp, (size_t)r);
        } else if (r == 0) {
            break;
        } else if (errno != EINTR) {
            perror("opencode-ctl: recv");
            break;
        }
    }
    close(fd);

    int status = 0;
    if (raw.buf) {
        sscanf(raw.buf, "HTTP/%*d.%*d %d", &status);
        const char *sep = strstr(raw.buf, "\r\n\r\n");
        if (sep) {
            if (out_hdrs) sb_append_n(out_hdrs, raw.buf, (size_t)(sep - raw.buf));
            sb_append_n(out_body, sep + 4, raw.len - (size_t)((sep + 4) - raw.buf));
        }
    }
    free(raw.buf);
    *out_status = status;
    return 0;
}

static int http_call(const char *method, const char *path, const char *body,
                     int *out_status, StrBuf *out_body) {
    return http_call_full(method, path, body, out_status, NULL, out_body);
}

static long parse_hdr_long(const char *hdrs, const char *k1, const char *k2, long fallback) {
    if (!hdrs) return fallback;
    const char *p = k1 ? strcasestr(hdrs, k1) : NULL;
    size_t klen = k1 ? strlen(k1) : 0;
    if (!p && k2) {
        p = strcasestr(hdrs, k2);
        klen = strlen(k2);
    }
    if (!p) return fallback;
    p += klen;
    while (*p == ' ' || *p == '\t') p++;
    char *end = NULL;
    long v = strtol(p, &end, 10);
    return (end != p) ? v : fallback;
}

static void print_usage(void) {
    printf(
        "opencode-ctl — OpenCode Rune zero-root Android device control CLI\n\n"
        "Usage:\n"
        "  opencode-ctl status                  Hardware, battery, storage, Shizuku & ADB JSON\n"
        "  opencode-ctl sys <command...>        Run command with uid=2000 (Shizuku or Wireless ADB)\n"
        "  opencode-ctl notify <title> <body..> Post an Android status-bar notification\n"
        "  opencode-ctl toast <message...>      Show an Android toast message\n"
        "  opencode-ctl open <url_or_path>      Open URL/file/intent via Android Activity launcher\n"
        "  opencode-ctl clipboard get           Print current Android clipboard text\n"
        "  opencode-ctl clipboard set <text..>  Copy text to Android clipboard\n"
        "  opencode-ctl speak <text...>         Speak text via Android TTS\n"
    );
}

int main(int argc, char **argv) {
    char *prog_copy = strdup(argv[0]);
    const char *prog = basename(prog_copy);

    if (strcmp(prog, "rish") == 0) {
        int start = 1;
        if (argc >= 2 && (strcmp(argv[1], "-h") == 0 || strcmp(argv[1], "--help") == 0)) {
            printf("rish (OpenCode Rune Android uid=2000 bridge)\nUsage: rish -c \"<command>\"\n");
            free(prog_copy);
            return 0;
        }
        if (argc >= 3 && strcmp(argv[1], "-c") == 0) start = 2;
        if (argc <= start) {
            fprintf(stderr, "Usage: rish -c \"<command>\"\n");
            free(prog_copy);
            return 2;
        }
        StrBuf joined;
        sb_init(&joined, 512);
        for (int i = start; i < argc; i++) {
            if (i > start) sb_append_n(&joined, " ", 1);
            sb_append(&joined, argv[i]);
        }
        StrBuf body;
        sb_init(&body, joined.len + 32);
        sb_append(&body, "{\"command\":");
        sb_append_json_str(&body, joined.buf);
        sb_append(&body, "}");
        free(joined.buf);

        int status = 0;
        StrBuf hdrs, resp;
        sb_init(&hdrs, 1024);
        sb_init(&resp, 4096);
        int rc = http_call_full("POST", "/v1/sys-raw", body.buf, &status, &hdrs, &resp);
        free(body.buf);
        free(prog_copy);
        if (rc != 0) {
            free(hdrs.buf);
            free(resp.buf);
            return rc;
        }
        long exit_code = parse_hdr_long(hdrs.buf, "X-OPENCODE-Exit-Code:", "X-DSH-Exit-Code:", status >= 400 ? 1 : 0);
        long out_len = parse_hdr_long(hdrs.buf, "X-OPENCODE-Stdout-Len:", "X-DSH-Stdout-Len:", status >= 400 ? 0 : (long)resp.len);
        if (out_len < 0) out_len = 0;
        if ((size_t)out_len > resp.len) out_len = (long)resp.len;
        if (out_len > 0) fwrite(resp.buf, 1, (size_t)out_len, stdout);
        if (resp.len > (size_t)out_len) fwrite(resp.buf + out_len, 1, resp.len - (size_t)out_len, stderr);
        free(hdrs.buf);
        free(resp.buf);
        return (int)exit_code;
    }

    if (strcmp(prog, "xdg-open") == 0 || strcmp(prog, "open") == 0) {
        if (argc < 2) {
            fprintf(stderr, "Usage: %s <url_or_path>\n", prog);
            free(prog_copy);
            return 1;
        }
        int argi = (argc > 2 && strcmp(argv[1], "--") == 0) ? 2 : 1;
        StrBuf body;
        sb_init(&body, 256);
        sb_append(&body, "{\"target\":");
        sb_append_json_str(&body, argv[argi]);
        sb_append(&body, "}");
        int status = 0;
        StrBuf resp;
        sb_init(&resp, 512);
        int rc = http_call("POST", "/v1/open", body.buf, &status, &resp);
        free(body.buf);
        if (rc != 0 || status >= 400) {
            fprintf(stderr, "%.*s\n", (int)resp.len, resp.buf ? resp.buf : "");
            free(resp.buf);
            free(prog_copy);
            return 1;
        }
        free(resp.buf);
        free(prog_copy);
        return 0;
    }
    free(prog_copy);

    if (argc < 2 || strcmp(argv[1], "--help") == 0 || strcmp(argv[1], "-h") == 0 || strcmp(argv[1], "help") == 0) {
        print_usage();
        return 0;
    }

    const char *cmd = argv[1];
    int status = 0;
    StrBuf resp;
    sb_init(&resp, 4096);

    if (strcmp(cmd, "status") == 0 || strcmp(cmd, "sys-check") == 0) {
        int rc = http_call("GET", "/v1/status", NULL, &status, &resp);
        if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
        free(resp.buf);
        return (rc == 0 && status < 400) ? 0 : 1;
    }

    if (strcmp(cmd, "open") == 0 && argc >= 3) {
        StrBuf body;
        sb_init(&body, 256);
        sb_append(&body, "{\"target\":");
        sb_append_json_str(&body, argv[2]);
        sb_append(&body, "}");
        int rc = http_call("POST", "/v1/open", body.buf, &status, &resp);
        free(body.buf);
        if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
        free(resp.buf);
        return (rc == 0 && status < 400) ? 0 : 1;
    }

    if ((strcmp(cmd, "toast") == 0 || strcmp(cmd, "speak") == 0 || strcmp(cmd, "sys") == 0) && argc >= 3) {
        StrBuf joined;
        sb_init(&joined, 512);
        for (int i = 2; i < argc; i++) {
            if (i > 2) sb_append_n(&joined, " ", 1);
            sb_append(&joined, argv[i]);
        }
        StrBuf body;
        sb_init(&body, joined.len + 64);
        if (strcmp(cmd, "sys") == 0) sb_append(&body, "{\"command\":");
        else if (strcmp(cmd, "speak") == 0) sb_append(&body, "{\"text\":");
        else sb_append(&body, "{\"message\":");
        sb_append_json_str(&body, joined.buf);
        sb_append(&body, "}");
        free(joined.buf);

        char endpoint[32];
        snprintf(endpoint, sizeof(endpoint), "/v1/%s", cmd);
        int rc = http_call("POST", endpoint, body.buf, &status, &resp);
        free(body.buf);
        if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
        free(resp.buf);
        return (rc == 0 && status < 400) ? 0 : 1;
    }

    if (strcmp(cmd, "notify") == 0 && argc >= 4) {
        StrBuf msg;
        sb_init(&msg, 512);
        for (int i = 3; i < argc; i++) {
            if (i > 3) sb_append_n(&msg, " ", 1);
            sb_append(&msg, argv[i]);
        }
        StrBuf body;
        sb_init(&body, msg.len + 256);
        sb_append(&body, "{\"title\":");
        sb_append_json_str(&body, argv[2]);
        sb_append(&body, ",\"message\":");
        sb_append_json_str(&body, msg.buf);
        sb_append(&body, "}");
        free(msg.buf);
        int rc = http_call("POST", "/v1/notify", body.buf, &status, &resp);
        free(body.buf);
        if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
        free(resp.buf);
        return (rc == 0 && status < 400) ? 0 : 1;
    }

    if (strcmp(cmd, "clipboard") == 0 && argc >= 3) {
        if (strcmp(argv[2], "get") == 0) {
            int rc = http_call("GET", "/v1/clipboard", NULL, &status, &resp);
            if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
            free(resp.buf);
            return (rc == 0 && status < 400) ? 0 : 1;
        }
        if (strcmp(argv[2], "set") == 0 && argc >= 4) {
            StrBuf txt;
            sb_init(&txt, 512);
            for (int i = 3; i < argc; i++) {
                if (i > 3) sb_append_n(&txt, " ", 1);
                sb_append(&txt, argv[i]);
            }
            StrBuf body;
            sb_init(&body, txt.len + 32);
            sb_append(&body, "{\"text\":");
            sb_append_json_str(&body, txt.buf);
            sb_append(&body, "}");
            free(txt.buf);
            int rc = http_call("POST", "/v1/clipboard", body.buf, &status, &resp);
            free(body.buf);
            if (resp.len > 0) fwrite(resp.buf, 1, resp.len, stdout), putchar('\n');
            free(resp.buf);
            return (rc == 0 && status < 400) ? 0 : 1;
        }
    }

    fprintf(stderr, "Unknown or incomplete command: %s\n", cmd);
    print_usage();
    free(resp.buf);
    return 1;
}
