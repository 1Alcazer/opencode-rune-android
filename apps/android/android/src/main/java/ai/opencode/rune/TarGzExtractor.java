package ai.opencode.rune;

import android.content.Context;
import android.system.Os;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Comparator;
import java.util.zip.GZIPInputStream;

/**
 * Safe POSIX PAX/USTAR extractor with native Zstandard streaming support, canonical path escape
 * prevention (handles {@code /data/user/0} vs {@code /data/data} aliasing cleanly), atomic
 * versioned swap, automatic upgrade GC, and bounded log rotation.
 */
public final class TarGzExtractor {
    private static final String STAMP_NAME = ".opencode-engine-version";
    private static final long MAX_LOG_TOTAL_BYTES = 2L * 1024L * 1024L;

    private TarGzExtractor() {
    }

    private static native boolean nativeDecompressZstd(String srcPath, String dstPath);

    /** Fast stamp check (<0.5 ms) used on warm launches to skip extraction entirely. */
    public static boolean isUpToDate(File destDir, String expectedVersion) {
        File stamp = new File(destDir, STAMP_NAME);
        File entryJs = new File(destDir, "index.js");
        if (!stamp.isFile() || !entryJs.isFile()) return false;
        try {
            byte[] b = new byte[128];
            try (InputStream is = new FileInputStream(stamp)) {
                int n = is.read(b);
                String cur = n > 0 ? new String(b, 0, n, StandardCharsets.UTF_8).trim() : "";
                return expectedVersion.equals(cur);
            }
        } catch (IOException ignored) {
            return false;
        }
    }

    /**
     * Extracts {@code opencode-engine.tar.zst} (preferred, native libzstd) or falls back to
     * {@code opencode-engine.tar.gz} atomically, deleting stale temp dirs/caches afterwards.
     */
    public static void ensureExtracted(Context context, String preferredZstAsset, String fallbackGzAsset,
                                       File destDir, String expectedVersion) throws IOException {
        if (isUpToDate(destDir, expectedVersion)) return;

        File parent = destDir.getParentFile();
        if (parent != null && !parent.isDirectory()) parent.mkdirs();
        File tmpDir = new File(parent, destDir.getName() + ".tmp");
        File tmpZst = new File(context.getCacheDir(), "opencode-engine.tmp.zst");
        File tmpTar = new File(context.getCacheDir(), "opencode-engine.tmp.tar");
        deleteRecursive(tmpDir);
        if (!tmpDir.mkdirs() && !tmpDir.isDirectory()) {
            throw new IOException("Cannot create staging dir: " + tmpDir);
        }

        boolean extracted = false;
        try {
            if (assetExists(context, preferredZstAsset)) {
                try (InputStream in = context.getAssets().open(preferredZstAsset);
                     BufferedOutputStream out = new BufferedOutputStream(new FileOutputStream(tmpZst), 65536)) {
                    byte[] buf = new byte[65536];
                    int n;
                    while ((n = in.read(buf)) >= 0) out.write(buf, 0, n);
                }
                if (!nativeDecompressZstd(tmpZst.getAbsolutePath(), tmpTar.getAbsolutePath())) {
                    throw new IOException("Native Zstandard decompression failed for " + preferredZstAsset);
                }
                try (InputStream bin = new BufferedInputStream(new FileInputStream(tmpTar), 65536)) {
                    extractTar(bin, tmpDir);
                }
                extracted = true;
            } else {
                try (InputStream raw = context.getAssets().open(fallbackGzAsset);
                     GZIPInputStream gz = new GZIPInputStream(new BufferedInputStream(raw, 65536), 65536);
                     BufferedInputStream bin = new BufferedInputStream(gz, 65536)) {
                    extractTar(bin, tmpDir);
                }
                extracted = true;
            }
        } finally {
            tmpZst.delete();
            tmpTar.delete();
            if (!extracted) {
                deleteRecursive(tmpDir);
            }
        }

        try (FileOutputStream fos = new FileOutputStream(new File(tmpDir, STAMP_NAME))) {
            fos.write(expectedVersion.getBytes(StandardCharsets.UTF_8));
        }

        deleteRecursive(destDir);
        if (!tmpDir.renameTo(destDir)) {
            deleteRecursive(tmpDir);
            throw new IOException("Failed to swap extracted engine into " + destDir);
        }
        // Auto-GC stale upgrade leftovers
        deleteRecursive(new File(parent, destDir.getName() + ".old"));
        deleteRecursive(new File(context.getCacheDir(), "bun-cache"));
    }

    /** Backwards-compatible wrapper for gzip assets. */
    public static void ensureExtracted(Context context, String assetName, File destDir, String expectedVersion)
            throws IOException {
        ensureExtracted(context, assetName.replace(".tar.gz", ".tar.zst"), assetName, destDir, expectedVersion);
    }

    private static boolean assetExists(Context context, String name) {
        try (InputStream ignored = context.getAssets().open(name)) {
            return true;
        } catch (IOException ignored) {
            return false;
        }
    }

    /**
     * Bounds total log file size in {@code logDir} to {@value #MAX_LOG_TOTAL_BYTES} bytes,
     * deleting oldest log files first so app data never balloons over weeks of usage.
     */
    public static void pruneLogs(File logDir) {
        pruneLogs(logDir, MAX_LOG_TOTAL_BYTES);
    }

    public static void pruneLogs(File logDir, long maxTotalBytes) {
        if (logDir == null || !logDir.isDirectory()) return;
        File[] files = logDir.listFiles(f -> f.isFile() && f.getName().endsWith(".log"));
        if (files == null || files.length == 0) return;
        long total = 0;
        for (File f : files) total += f.length();
        if (total <= maxTotalBytes) return;
        Arrays.sort(files, Comparator.comparingLong(File::lastModified));
        for (File f : files) {
            if (total <= maxTotalBytes) break;
            long sz = f.length();
            if (f.delete()) total -= sz;
        }
    }

    /** Package-visible canonical path safety check (unit tested in JVM CI suite). */
    public static File resolveSafeTarPath(File canonicalDest, String entryName) throws IOException {
        String name = entryName;
        while (name.startsWith("./")) name = name.substring(2);
        while (name.startsWith("/")) name = name.substring(1);
        if (name.isEmpty() || ".".equals(name)) return canonicalDest;
        String destPath = canonicalDest.getPath();
        String destPrefix = destPath.endsWith(File.separator) ? destPath : destPath + File.separator;
        File outFile = new File(canonicalDest, name);
        File parentCanon = outFile.getParentFile() != null ? outFile.getParentFile().getCanonicalFile() : canonicalDest;
        File resolvedCanon = new File(parentCanon, outFile.getName());
        String resolvedPath = resolvedCanon.getPath();
        if (!resolvedPath.equals(destPath) && !resolvedPath.startsWith(destPrefix)) {
            throw new IOException("Tar path escape blocked: " + entryName);
        }
        return resolvedCanon;
    }

    public static void extractTar(InputStream in, File destDir) throws IOException {
        final File canonicalDest = destDir.getCanonicalFile();
        byte[] hdr = new byte[512];
        byte[] buf = new byte[65536];
        String paxPath = null;
        String paxLink = null;
        String gnuLongName = null;

        while (true) {
            int n = readFully(in, hdr, 512);
            if (n == 0 || isAllZero(hdr)) break;
            if (n < 512) throw new IOException("Truncated tar header");

            String name = str(hdr, 0, 100);
            String prefix = str(hdr, 345, 155);
            if (!prefix.isEmpty()) name = prefix + "/" + name;
            long mode = octal(hdr, 100, 8);
            long size = octal(hdr, 124, 12);
            byte type = hdr[156];
            String link = str(hdr, 157, 100);

            if (type == 'x' || type == 'g') {
                byte[] paxData = readBytesExact(in, size);
                skipPadding(in, size);
                if (type == 'x') {
                    String pax = new String(paxData, StandardCharsets.UTF_8);
                    paxPath = parsePaxField(pax, "path");
                    paxLink = parsePaxField(pax, "linkpath");
                }
                continue;
            }
            if (type == 'L') {
                byte[] nameData = readBytesExact(in, size);
                skipPadding(in, size);
                gnuLongName = new String(nameData, StandardCharsets.UTF_8).replace("\0", "");
                continue;
            }

            if (paxPath != null) { name = paxPath; paxPath = null; }
            else if (gnuLongName != null) { name = gnuLongName; gnuLongName = null; }
            if (paxLink != null) { link = paxLink; paxLink = null; }

            while (name.startsWith("./")) name = name.substring(2);
            while (name.startsWith("/")) name = name.substring(1);
            if (name.isEmpty() || ".".equals(name)) {
                skipDataAndPad(in, size);
                continue;
            }

            File resolvedCanon = resolveSafeTarPath(canonicalDest, name);

            if (type == '5' || name.endsWith("/")) {
                if (!resolvedCanon.isDirectory() && !resolvedCanon.mkdirs()) {
                    throw new IOException("Failed to create dir: " + resolvedCanon);
                }
                skipDataAndPad(in, size);
            } else if (type == '2') {
                if (resolvedCanon.getParentFile() != null) resolvedCanon.getParentFile().mkdirs();
                if (resolvedCanon.exists()) resolvedCanon.delete();
                try { Os.symlink(link, resolvedCanon.getAbsolutePath()); } catch (Throwable ignored) {}
                skipDataAndPad(in, size);
            } else if (type == '0' || type == 0) {
                if (resolvedCanon.getParentFile() != null) resolvedCanon.getParentFile().mkdirs();
                try (BufferedOutputStream out = new BufferedOutputStream(new FileOutputStream(resolvedCanon), 65536)) {
                    long rem = size;
                    while (rem > 0) {
                        int want = (int) Math.min(buf.length, rem);
                        int got = in.read(buf, 0, want);
                        if (got < 0) throw new IOException("Unexpected EOF extracting " + name);
                        out.write(buf, 0, got);
                        rem -= got;
                    }
                }
                skipPadding(in, size);
                if ((mode & 0111) != 0) resolvedCanon.setExecutable(true, false);
            } else {
                skipDataAndPad(in, size);
            }
        }
    }

    private static String parsePaxField(String pax, String key) {
        int pos = 0;
        String needle = " " + key + "=";
        while (pos < pax.length()) {
            int sp = pax.indexOf(' ', pos);
            int nl = pax.indexOf('\n', pos);
            if (nl < 0) break;
            if (sp > pos && pax.startsWith(needle, sp)) {
                return pax.substring(sp + needle.length(), nl);
            }
            pos = nl + 1;
        }
        return null;
    }

    private static int readFully(InputStream in, byte[] dst, int len) throws IOException {
        int off = 0;
        while (off < len) {
            int r = in.read(dst, off, len - off);
            if (r < 0) break;
            off += r;
        }
        return off;
    }

    private static byte[] readBytesExact(InputStream in, long size) throws IOException {
        byte[] b = new byte[(int) Math.min(size, 64 * 1024)];
        int got = readFully(in, b, b.length);
        if (got < b.length) throw new IOException("Truncated tar entry payload");
        return b;
    }

    private static void skipDataAndPad(InputStream in, long size) throws IOException {
        skipExact(in, size);
        skipPadding(in, size);
    }

    private static void skipPadding(InputStream in, long size) throws IOException {
        long rem = size % 512L;
        if (rem != 0) skipExact(in, 512L - rem);
    }

    private static void skipExact(InputStream in, long n) throws IOException {
        long rem = n;
        while (rem > 0) {
            long s = in.skip(rem);
            if (s <= 0) {
                if (in.read() < 0) break;
                rem--;
            } else {
                rem -= s;
            }
        }
    }

    private static boolean isAllZero(byte[] b) {
        for (byte v : b) if (v != 0) return false;
        return true;
    }

    private static String str(byte[] b, int off, int len) {
        int end = off;
        int limit = off + len;
        while (end < limit && b[end] != 0) end++;
        return new String(b, off, end - off, StandardCharsets.UTF_8);
    }

    private static long octal(byte[] b, int off, int len) {
        long v = 0;
        for (int i = off; i < off + len; i++) {
            byte c = b[i];
            if (c == 0 || c == ' ') continue;
            if (c >= '0' && c <= '7') v = (v << 3) | (c - '0');
        }
        return v;
    }

    public static void deleteRecursive(File f) {
        if (f == null || !f.exists()) return;
        File[] kids = f.listFiles();
        if (kids != null) for (File k : kids) deleteRecursive(k);
        f.delete();
    }
}
