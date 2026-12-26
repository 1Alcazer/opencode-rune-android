package ai.opencode.rune;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.Locale;

/**
 * Pure-Java HTTP security policy shared by {@link OpencodeControlServer} and JVM unit tests.
 * Zero {@code android.*} dependencies so CI executes the exact production checks directly.
 */
public final class ControlSecurityPolicy {
    public static final int MAX_HEADERS = 64;
    public static final int MAX_LINE_BYTES = 8192;
    public static final int MAX_BODY_BYTES = 2 * 1024 * 1024;
    public static final int SOCKET_TIMEOUT_MS = 15000;

    private ControlSecurityPolicy() {
    }

    public static boolean isAllowedHost(String hostHeader, int expectedPort) {
        if (hostHeader == null) return true;
        String h = hostHeader.trim().toLowerCase(Locale.US);
        if (h.isEmpty()) return false;
        if ("127.0.0.1".equals(h) || "localhost".equals(h) || "[::1]".equals(h)) {
            return true;
        }
        if (expectedPort > 0) {
            return h.equals("127.0.0.1:" + expectedPort)
                    || h.equals("localhost:" + expectedPort)
                    || h.equals("[::1]:" + expectedPort);
        }
        return false;
    }

    public static boolean isCrossOriginHeader(String headerNameLower) {
        return "origin".equals(headerNameLower) || "referer".equals(headerNameLower);
    }

    public static boolean constantTimeBearerEquals(String authHeader, String expectedToken) {
        if (authHeader == null || expectedToken == null || !authHeader.startsWith("Bearer ")) {
            return false;
        }
        String provided = authHeader.substring(7).trim();
        if (provided.isEmpty()) return false;
        return MessageDigest.isEqual(
                provided.getBytes(StandardCharsets.UTF_8),
                expectedToken.getBytes(StandardCharsets.UTF_8)
        );
    }

    /** Returns parsed length, or -1 if malformed, or -2 if exceeds {@value #MAX_BODY_BYTES}. */
    public static int parseContentLength(String value) {
        if (value == null) return -1;
        try {
            int parsed = Integer.parseInt(value.trim());
            if (parsed < 0 || parsed > MAX_BODY_BYTES) return -2;
            return parsed;
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    public static String securityHeadersBlock(int statusCode, int payloadLength) {
        String reason = statusCode == 200 ? "OK"
                : statusCode == 400 ? "Bad Request"
                : statusCode == 401 ? "Unauthorized"
                : statusCode == 403 ? "Forbidden"
                : statusCode == 413 ? "Payload Too Large"
                : statusCode == 431 ? "Request Header Fields Too Large"
                : statusCode == 503 ? "Service Unavailable"
                : "Not Found";
        return "HTTP/1.1 " + statusCode + " " + reason + "\r\n"
                + "Content-Type: application/json; charset=utf-8\r\n"
                + "Content-Length: " + payloadLength + "\r\n"
                + "X-Content-Type-Options: nosniff\r\n"
                + "X-Frame-Options: DENY\r\n"
                + "Referrer-Policy: no-referrer\r\n"
                + "Cache-Control: no-store\r\n"
                + "Connection: close\r\n\r\n";
    }
}
