package ai.opencode.rune;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.os.Build;
import android.os.Environment;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * Lightweight, zero-dependency crash recorder for Android devices without Shizuku/ADB.
 * Captures uncaught Java exceptions and Rust panics/fatal signals ({@code data/last-fault.txt}),
 * mirrors the latest report to {@code Download/opencode-rune-crash.txt} when writable, and offers
 * a one-tap copyable dialog on the next launch so crashes are immediately diagnosable.
 */
public final class CrashRecorder {
    private static final String JAVA_CRASH_NAME = "last_crash.txt";
    private static final String[] RUST_FAULT_RELS = new String[]{
            "last-fault.txt",
            "data/last-fault.txt",
            "data/rune-opencode/last-fault.txt",
            "data/rune-opencode.stable/last-fault.txt",
            ".local/share/rune-opencode/last-fault.txt",
            "rune-opencode/last-fault.txt",
    };
    private static final String DOWNLOAD_MIRROR_NAME = "opencode-rune-crash.txt";
    private static final int MAX_REPORT_BYTES = 24 * 1024;
    private static volatile boolean installed = false;

    private CrashRecorder() {
    }

    public static void install(Context context) {
        if (installed || context == null) return;
        installed = true;
        final Context app = context.getApplicationContext();
        final Thread.UncaughtExceptionHandler prev = Thread.getDefaultUncaughtExceptionHandler();
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> {
            try {
                StringWriter sw = new StringWriter();
                PrintWriter pw = new PrintWriter(sw);
                pw.println("=== OpenCode Rune Java Uncaught Exception ===");
                pw.println("time=" + timestamp());
                pw.println("version=" + appVersion(app));
                pw.println("device=" + Build.MANUFACTURER + " " + Build.MODEL + " (SDK " + Build.VERSION.SDK_INT + ")");
                pw.println("thread=" + (thread != null ? thread.getName() : "unknown"));
                if (error != null) {
                    error.printStackTrace(pw);
                }
                pw.flush();
                String report = clamp(sw.toString());
                writeQuietly(new File(app.getFilesDir(), JAVA_CRASH_NAME), report);
                mirrorToDownload(report);
            } catch (Throwable ignored) {
            }
            if (prev != null) {
                prev.uncaughtException(thread, error);
            }
        });
    }

    private static File findRustFaultFile(File filesDir) {
        for (String rel : RUST_FAULT_RELS) {
            File f = new File(filesDir, rel);
            if (f.isFile() && f.length() > 0) return f;
        }
        return new File(filesDir, "data/rune-opencode/last-fault.txt");
    }

    public static void showIfPending(Activity act) {
        if (act == null || act.isFinishing() || act.isDestroyed()) return;
        final File javaFile = new File(act.getFilesDir(), JAVA_CRASH_NAME);
        final File rustFile = findRustFaultFile(act.getFilesDir());
        String javaText = readQuietly(javaFile);
        String rustText = readQuietly(rustFile);
        if (javaText.isEmpty() && rustText.isEmpty()) return;

        StringBuilder sb = new StringBuilder();
        sb.append("OpenCode Rune v").append(appVersion(act)).append('\n');
        sb.append("Device: ").append(Build.MANUFACTURER).append(' ').append(Build.MODEL)
                .append(" (SDK ").append(Build.VERSION.SDK_INT).append(")\n");
        if (!javaText.isEmpty()) {
            sb.append('\n').append(javaText.trim()).append('\n');
        }
        if (!rustText.isEmpty()) {
            sb.append("\n=== Native/Rust Last Fault ===\n").append(rustText.trim()).append('\n');
        }
        String logcatText = readOwnLogcatTail();
        if (!logcatText.isEmpty()) {
            sb.append("\n=== App Logcat (W/E/F) ===\n").append(logcatText.trim()).append('\n');
        }
        final String combined = clamp(sb.toString());
        mirrorToDownload(combined);

        act.runOnUiThread(() -> {
            if (act.isFinishing() || act.isDestroyed()) return;
            try {
                TextView tv = new TextView(act);
                tv.setText(combined);
                tv.setTextSize(11f);
                tv.setTextIsSelectable(true);
                tv.setPadding(36, 24, 36, 24);
                ScrollView scroll = new ScrollView(act);
                scroll.addView(tv);
                new AlertDialog.Builder(act, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                        .setTitle("Previous Crash Log")
                        .setView(scroll)
                        .setPositiveButton("Copy & Clear", (d, w) -> {
                            copyToClipboard(act, combined);
                            deleteQuietly(javaFile);
                            deleteQuietly(rustFile);
                            Toast.makeText(act, "Crash log copied", Toast.LENGTH_SHORT).show();
                        })
                        .setNeutralButton("Copy", (d, w) -> {
                            copyToClipboard(act, combined);
                            Toast.makeText(act, "Crash log copied", Toast.LENGTH_SHORT).show();
                        })
                        .setNegativeButton("Clear", (d, w) -> {
                            deleteQuietly(javaFile);
                            deleteQuietly(rustFile);
                        })
                        .show();
            } catch (Throwable ignored) {
            }
        });
    }

    private static void copyToClipboard(Context ctx, String text) {
        try {
            ClipboardManager cm = (ClipboardManager) ctx.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.setPrimaryClip(ClipData.newPlainText("OpenCode Rune crash log", text));
            }
        } catch (Throwable ignored) {
        }
    }

    private static void mirrorToDownload(String text) {
        try {
            File dl = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
            if (dl != null && (dl.isDirectory() || dl.mkdirs())) {
                writeQuietly(new File(dl, DOWNLOAD_MIRROR_NAME), text);
            }
        } catch (Throwable ignored) {
        }
    }

    private static String appVersion(Context ctx) {
        try {
            return ctx.getPackageManager().getPackageInfo(ctx.getPackageName(), 0).versionName;
        } catch (Throwable ignored) {
            return "unknown";
        }
    }

    private static String timestamp() {
        return new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ssZ", Locale.US).format(new Date());
    }

    private static String clamp(String s) {
        return s.length() > MAX_REPORT_BYTES ? s.substring(0, MAX_REPORT_BYTES) + "\n...[truncated]\n" : s;
    }

    private static void writeQuietly(File file, String text) {
        try {
            File parent = file.getParentFile();
            if (parent != null && !parent.isDirectory()) parent.mkdirs();
            try (FileOutputStream fos = new FileOutputStream(file)) {
                fos.write(text.getBytes(StandardCharsets.UTF_8));
            }
        } catch (Throwable ignored) {
        }
    }

    private static String readQuietly(File file) {
        if (!file.isFile() || file.length() <= 0) return "";
        try {
            byte[] buf = new byte[(int) Math.min(file.length(), MAX_REPORT_BYTES)];
            try (java.io.FileInputStream fis = new java.io.FileInputStream(file)) {
                int n = fis.read(buf);
                return n > 0 ? new String(buf, 0, n, StandardCharsets.UTF_8) : "";
            }
        } catch (Throwable ignored) {
            return "";
        }
    }

    private static String readOwnLogcatTail() {
        Process p = null;
        try {
            p = new ProcessBuilder("logcat", "-d", "-v", "time", "-t", "120", "*:W")
                    .redirectErrorStream(true)
                    .start();
            java.io.ByteArrayOutputStream baos = new java.io.ByteArrayOutputStream();
            byte[] buf = new byte[4096];
            try (java.io.InputStream is = p.getInputStream()) {
                int n;
                while ((n = is.read(buf)) >= 0 && baos.size() < 8192) {
                    baos.write(buf, 0, Math.min(n, 8192 - baos.size()));
                }
            }
            p.destroy();
            return new String(baos.toByteArray(), StandardCharsets.UTF_8);
        } catch (Throwable ignored) {
            if (p != null) p.destroy();
            return "";
        }
    }

    private static void deleteQuietly(File file) {
        try {
            if (file.exists()) file.delete();
        } catch (Throwable ignored) {
        }
    }
}
