import ai.opencode.rune.ControlSecurityPolicy;

/**
 * Dependency-free JVM test runner verifying OpencodeControlServer's security policy invariants.
 */
public final class ControlSecurityPolicyTest {
    private static int passed = 0;

    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError("FAILED: " + msg);
        passed++;
    }

    public static void main(String[] args) {
        // Host header allowlist (loopback only, strict port match)
        check(ControlSecurityPolicy.isAllowedHost(null, 45678), "null Host allowed");
        check(ControlSecurityPolicy.isAllowedHost("127.0.0.1:45678", 45678), "127.0.0.1:port allowed");
        check(ControlSecurityPolicy.isAllowedHost("localhost:45678", 45678), "localhost:port allowed");
        check(ControlSecurityPolicy.isAllowedHost("[::1]:45678", 45678), "[::1]:port allowed");
        check(ControlSecurityPolicy.isAllowedHost("127.0.0.1", 45678), "bare 127.0.0.1 allowed");
        check(!ControlSecurityPolicy.isAllowedHost("evil.com", 45678), "external Host rejected");
        check(!ControlSecurityPolicy.isAllowedHost("127.0.0.1.evil.com:45678", 45678), "DNS-rebind Host rejected");
        check(!ControlSecurityPolicy.isAllowedHost("127.0.0.1:9999", 45678), "wrong port Host rejected");
        check(!ControlSecurityPolicy.isAllowedHost("0.0.0.0:45678", 45678), "wildcard Host rejected");
        check(!ControlSecurityPolicy.isAllowedHost("", 45678), "empty Host rejected");

        // Cross-origin CSRF blocking
        check(ControlSecurityPolicy.isCrossOriginHeader("origin"), "origin blocked");
        check(ControlSecurityPolicy.isCrossOriginHeader("referer"), "referer blocked");
        check(!ControlSecurityPolicy.isCrossOriginHeader("host"), "host not cross-origin");
        check(!ControlSecurityPolicy.isCrossOriginHeader("authorization"), "auth not cross-origin");

        // Constant-time Bearer token verification
        String token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        check(ControlSecurityPolicy.constantTimeBearerEquals("Bearer " + token, token), "valid bearer accepted");
        check(!ControlSecurityPolicy.constantTimeBearerEquals("Bearer " + token + "x", token), "extended bearer rejected");
        check(!ControlSecurityPolicy.constantTimeBearerEquals("Bearer wrong", token), "wrong bearer rejected");
        check(!ControlSecurityPolicy.constantTimeBearerEquals("Basic " + token, token), "non-bearer scheme rejected");
        check(!ControlSecurityPolicy.constantTimeBearerEquals("Bearer ", token), "empty bearer rejected");
        check(!ControlSecurityPolicy.constantTimeBearerEquals(null, token), "null auth rejected");

        // Body size limits
        check(ControlSecurityPolicy.parseContentLength("0") == 0, "0 length");
        check(ControlSecurityPolicy.parseContentLength("1024") == 1024, "valid length");
        check(ControlSecurityPolicy.parseContentLength("-1") == -2, "negative rejected");
        check(ControlSecurityPolicy.parseContentLength(String.valueOf(ControlSecurityPolicy.MAX_BODY_BYTES + 1)) == -2, "oversized rejected");
        check(ControlSecurityPolicy.parseContentLength("abc") == -1, "non-numeric rejected");

        // Security response headers
        String hdr = ControlSecurityPolicy.securityHeadersBlock(403, 19);
        check(hdr.startsWith("HTTP/1.1 403 Forbidden\r\n"), "403 status line");
        check(hdr.contains("X-Content-Type-Options: nosniff\r\n"), "nosniff header");
        check(hdr.contains("X-Frame-Options: DENY\r\n"), "DENY frame header");
        check(hdr.contains("Referrer-Policy: no-referrer\r\n"), "no-referrer header");
        check(hdr.contains("Cache-Control: no-store\r\n"), "no-store header");
        check(!hdr.toLowerCase().contains("access-control-allow-origin"), "no wildcard CORS");

        // Limits sanity
        check(ControlSecurityPolicy.MAX_HEADERS == 64, "MAX_HEADERS == 64");
        check(ControlSecurityPolicy.MAX_LINE_BYTES == 8192, "MAX_LINE_BYTES == 8192");
        check(ControlSecurityPolicy.SOCKET_TIMEOUT_MS == 15000, "SOCKET_TIMEOUT_MS == 15000");

        System.out.println("ControlSecurityPolicyTest PASSED (" + passed + " assertions)");
    }
}
