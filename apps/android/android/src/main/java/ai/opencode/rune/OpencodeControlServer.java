package ai.opencode.rune;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Build;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.os.StatFs;
import android.speech.tts.TextToSpeech;
import android.util.Log;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Localhost-only Bearer-authenticated Android bridge running inside OpenCode Rune.
 * Exposes device telemetry, notifications, clipboard, file/URL launching, TTS, and
 * non-root {@code uid=2000} Shizuku/ADB execution to the OpenCode agent and {@code rish}/{@code opencode-ctl}.
 */
public final class OpencodeControlServer {
    private static final String TAG = "OpencodeControl";
    private static final String CHANNEL_AGENT = "opencode_agent_notif";
    private static final int DEFAULT_SYS_TIMEOUT_MS = 30000;
    private static final AtomicInteger NOTIF_SEQ = new AtomicInteger(3000);

    private static volatile OpencodeControlServer instance;

    private static final int MAX_HEADERS = ControlSecurityPolicy.MAX_HEADERS;
    private static final int MAX_LINE_BYTES = ControlSecurityPolicy.MAX_LINE_BYTES;
    private static final int MAX_BODY_BYTES = ControlSecurityPolicy.MAX_BODY_BYTES;
    private static final int SOCKET_TIMEOUT_MS = ControlSecurityPolicy.SOCKET_TIMEOUT_MS;

    private final Context app;
    private final String token;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private volatile ExecutorService pool = createPool();

    private static ExecutorService createPool() {
        return new ThreadPoolExecutor(
                1, 8, 30L, TimeUnit.SECONDS,
                new ArrayBlockingQueue<>(16),
                r -> {
                    Thread t = new Thread(r, "opencode-ctl-srv");
                    t.setDaemon(true);
                    return t;
                },
                new ThreadPoolExecutor.DiscardPolicy()
        );
    }

    private volatile ServerSocket serverSocket;
    private volatile int port = -1;
    private volatile boolean running = false;
    private volatile TextToSpeech tts;
    private volatile boolean ttsReady = false;

    private OpencodeControlServer(Context context) {
        this.app = context.getApplicationContext();
        byte[] raw = new byte[32];
        new SecureRandom().nextBytes(raw);
        StringBuilder sb = new StringBuilder(64);
        for (byte b : raw) sb.append(String.format(Locale.US, "%02x", b));
        this.token = sb.toString();
    }

    public static OpencodeControlServer getOrStart(Context context) throws IOException {
        OpencodeControlServer cur = instance;
        if (cur != null && cur.running) return cur;
        synchronized (OpencodeControlServer.class) {
            if (instance == null) {
                instance = new OpencodeControlServer(context);
            }
            if (!instance.running) {
                instance.start();
            }
            return instance;
        }
    }

    public static OpencodeControlServer current() {
        return instance;
    }

    public synchronized void start() throws IOException {
        if (running) return;
        ensureAgentChannel();
        if (pool.isShutdown()) {
            pool = createPool();
        }
        ServerSocket ss = new ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"));
        this.serverSocket = ss;
        this.port = ss.getLocalPort();
        this.running = true;

        Thread acceptThread = new Thread(() -> {
            while (running && !ss.isClosed()) {
                try {
                    Socket sock = ss.accept();
                    ExecutorService exec = pool;
                    if (!exec.isShutdown()) {
                        exec.execute(() -> handleClient(sock));
                    } else {
                        try { sock.close(); } catch (IOException ignored) {}
                    }
                } catch (IOException ignored) {
                    if (!running) break;
                }
            }
        }, "opencode-ctl-accept");
        acceptThread.setDaemon(true);
        acceptThread.start();
        Log.i(TAG, "Android bridge listening at loopback port " + port);
    }

    public synchronized void stop() {
        running = false;
        ServerSocket ss = this.serverSocket;
        this.serverSocket = null;
        this.port = -1;
        if (ss != null) {
            try { ss.close(); } catch (IOException ignored) {}
        }
        try { pool.shutdownNow(); } catch (Throwable ignored) {}
        TextToSpeech t = this.tts;
        this.tts = null;
        this.ttsReady = false;
        if (t != null) {
            try { t.shutdown(); } catch (Throwable ignored) {}
        }
    }

    public String baseUrl() {
        return port > 0 ? ("http://127.0.0.1:" + port) : null;
    }

    public String token() {
        return token;
    }

    private void ensureAgentChannel() {
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager nm = app.getSystemService(NotificationManager.class);
            if (nm != null && nm.getNotificationChannel(CHANNEL_AGENT) == null) {
                NotificationChannel ch = new NotificationChannel(
                        CHANNEL_AGENT,
                        "OpenCode Agent Alerts",
                        NotificationManager.IMPORTANCE_DEFAULT
                );
                nm.createNotificationChannel(ch);
            }
        }
    }

    private void handleClient(Socket sock) {
        try (Socket s = sock) {
            s.setSoTimeout(SOCKET_TIMEOUT_MS);
            if (!s.getInetAddress().isLoopbackAddress()) {
                return;
            }
            InputStream in = new BufferedInputStream(s.getInputStream(), 8192);
            OutputStream out = s.getOutputStream();

            String requestLine = readLine(in);
            if (requestLine == null || requestLine.isEmpty()) return;
            String[] parts = requestLine.split(" ");
            if (parts.length < 2) {
                writeJson(out, 400, errorJson("Malformed request"));
                return;
            }
            String method = parts[0].trim();
            String path = parts[1].trim();
            int qIdx = path.indexOf('?');
            if (qIdx >= 0) path = path.substring(0, qIdx);

            int contentLength = 0;
            String authHeader = null;
            String hostHeader = null;
            boolean hasBrowserOrigin = false;
            int headerCount = 0;
            String line;
            while ((line = readLine(in)) != null && !line.isEmpty()) {
                if (++headerCount > MAX_HEADERS) {
                    writeJson(out, 431, errorJson("Too many headers"));
                    return;
                }
                int colon = line.indexOf(':');
                if (colon <= 0) continue;
                String k = line.substring(0, colon).trim().toLowerCase(Locale.US);
                String v = line.substring(colon + 1).trim();
                if ("content-length".equals(k)) {
                    int parsed = ControlSecurityPolicy.parseContentLength(v);
                    if (parsed == -2) {
                        writeJson(out, 413, errorJson("Payload too large"));
                        return;
                    }
                    if (parsed < 0) {
                        writeJson(out, 400, errorJson("Invalid Content-Length"));
                        return;
                    }
                    contentLength = parsed;
                } else if ("authorization".equals(k)) {
                    authHeader = v;
                } else if ("host".equals(k)) {
                    hostHeader = v.toLowerCase(Locale.US);
                } else if (ControlSecurityPolicy.isCrossOriginHeader(k)) {
                    hasBrowserOrigin = true;
                }
            }

            // Block browser CSRF & DNS-rebinding attacks against localhost.
            if (hasBrowserOrigin) {
                writeJson(out, 403, errorJson("Cross-origin requests blocked"));
                return;
            }
            if (!ControlSecurityPolicy.isAllowedHost(hostHeader, this.port)) {
                writeJson(out, 403, errorJson("Invalid Host header"));
                return;
            }

            if (authHeader == null || !authHeader.startsWith("Bearer ")) {
                writeJson(out, 401, errorJson("Unauthorized"));
                return;
            }
            if (!ControlSecurityPolicy.constantTimeBearerEquals(authHeader, token)) {
                writeJson(out, 403, errorJson("Forbidden"));
                return;
            }

            String reqBody = "";
            if (contentLength > 0) {
                byte[] buf = new byte[contentLength];
                int off = 0;
                while (off < contentLength) {
                    int n = in.read(buf, off, contentLength - off);
                    if (n < 0) break;
                    off += n;
                }
                reqBody = new String(buf, 0, off, StandardCharsets.UTF_8);
            }

            dispatch(method, path, reqBody, out);
        } catch (Throwable e) {
            Log.w(TAG, "Client error: " + e.getMessage());
        }
    }

    private void dispatch(String method, String path, String reqBody, OutputStream out) throws Exception {
        if ("GET".equals(method) && "/v1/status".equals(path)) {
            writeJson(out, 200, buildStatusJson(app));
            return;
        }
        if ("POST".equals(method) && "/v1/notify".equals(path)) {
            JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
            postNotification(body.optString("title", "OpenCode Rune"), body.optString("message", ""));
            writeJson(out, 200, new JSONObject().put("ok", true));
            return;
        }
        if ("POST".equals(method) && "/v1/toast".equals(path)) {
            JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
            String msg = body.optString("message", "");
            mainHandler.post(() -> Toast.makeText(app, msg, Toast.LENGTH_SHORT).show());
            writeJson(out, 200, new JSONObject().put("ok", true));
            return;
        }
        if ("/v1/clipboard".equals(path)) {
            if ("GET".equals(method)) {
                writeJson(out, 200, new JSONObject().put("ok", true).put("text", getClipboard()));
                return;
            }
            if ("POST".equals(method)) {
                JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
                setClipboard(body.optString("text", ""));
                writeJson(out, 200, new JSONObject().put("ok", true));
                return;
            }
        }
        if ("POST".equals(method) && "/v1/open".equals(path)) {
            JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
            String target = body.optString("target", "").trim();
            if (target.isEmpty()) {
                writeJson(out, 400, errorJson("Missing target"));
                return;
            }
            openTarget(target);
            writeJson(out, 200, new JSONObject().put("ok", true).put("target", target));
            return;
        }
        if ("POST".equals(method) && "/v1/speak".equals(path)) {
            JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
            speak(body.optString("text", ""));
            writeJson(out, 200, new JSONObject().put("ok", true));
            return;
        }
        if ("POST".equals(method) && ("/v1/sys".equals(path) || "/v1/sys-raw".equals(path))) {
            boolean rawFrame = "/v1/sys-raw".equals(path);
            JSONObject body = new JSONObject(reqBody.isEmpty() ? "{}" : reqBody);
            String command = body.optString("command", "").trim();
            long timeoutMs = body.optLong("timeoutMs", DEFAULT_SYS_TIMEOUT_MS);
            if (command.isEmpty()) {
                if (rawFrame) writeRawSysError(out, 400, "rish: missing command\n");
                else writeJson(out, 400, errorJson("Missing command"));
                return;
            }
            executePrivileged(command, timeoutMs, rawFrame, out);
            return;
        }
        writeJson(out, 404, errorJson("Unknown endpoint: " + method + " " + path));
    }

    public static JSONObject buildStatusJson(Context ctx) throws Exception {
        Context app = ctx.getApplicationContext();
        JSONObject root = new JSONObject();

        Intent batIntent = app.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        JSONObject bat = new JSONObject();
        if (batIntent != null) {
            int level = batIntent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = batIntent.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
            int temp = batIntent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0);
            int status = batIntent.getIntExtra(BatteryManager.EXTRA_STATUS, -1);
            bat.put("percent", (level >= 0 && scale > 0) ? (level * 100) / scale : -1);
            bat.put("charging", status == BatteryManager.BATTERY_STATUS_CHARGING
                    || status == BatteryManager.BATTERY_STATUS_FULL);
            bat.put("tempC", temp / 10.0);
        }
        root.put("battery", bat);

        boolean allFiles = Build.VERSION.SDK_INT >= 30 && Environment.isExternalStorageManager();
        File storageDir = allFiles ? Environment.getExternalStorageDirectory() : app.getFilesDir();
        StatFs fs = new StatFs(storageDir.getAbsolutePath());
        JSONObject storage = new JSONObject()
                .put("allFilesAccess", allFiles)
                .put("freeMb", fs.getAvailableBytes() / (1024L * 1024L))
                .put("totalMb", fs.getTotalBytes() / (1024L * 1024L));
        root.put("storage", storage);

        boolean shizukuInstalled = ShizukuBridge.isInstalled(app);
        boolean shizukuAlive = ShizukuBridge.isAlive();
        boolean shizukuPerm = shizukuAlive && ShizukuBridge.hasPermission();
        root.put("shizuku", new JSONObject()
                .put("installed", shizukuInstalled)
                .put("running", shizukuAlive)
                .put("permissionGranted", shizukuPerm)
                .put("uid", shizukuPerm ? ShizukuBridge.serverUid() : -1)
                .put("version", shizukuPerm ? ShizukuBridge.serverVersion() : -1));

        List<String> adbOnline = shizukuPerm ? java.util.Collections.emptyList() : AdbBridge.listOnlineDevices(app);
        if (!shizukuPerm && adbOnline.isEmpty()
                && (!AdbBridge.latestConnectTarget().isEmpty() || !ControlPrefs.adbTarget(app).isEmpty())) {
            AdbBridge.autoConnectIfNeeded(app);
            adbOnline = AdbBridge.listOnlineDevices(app);
        }
        root.put("adb", new JSONObject()
                .put("savedTarget", ControlPrefs.adbTarget(app))
                .put("nsdConnectTarget", AdbBridge.latestConnectTarget())
                .put("nsdPairingTarget", AdbBridge.latestPairingTarget())
                .put("onlineDevices", new JSONArray(adbOnline))
                .put("shellReady", !adbOnline.isEmpty()));

        String tier;
        if (shizukuPerm) tier = "uid-2000-shizuku";
        else if (!adbOnline.isEmpty()) tier = "uid-2000-adb";
        else if (allFiles) tier = "app-uid-shared-storage";
        else tier = "app-uid";

        root.put("appUid", Process.myUid());
        root.put("rootlessTier", tier);
        root.put("androidSdk", Build.VERSION.SDK_INT);
        root.put("opencodeVersion", "2.6.6");
        return root;
    }

    private void executePrivileged(String command, long timeoutMs, boolean rawFrame, OutputStream out)
            throws Exception {
        String backend;
        ShizukuBridge.ExecResult res;
        if (ShizukuBridge.isAlive() && ShizukuBridge.hasPermission()) {
            backend = "shizuku";
            res = ShizukuBridge.exec(command, timeoutMs);
        } else if (!AdbBridge.listOnlineDevices(app).isEmpty() || AdbBridge.autoConnectIfNeeded(app)) {
            backend = "adb";
            res = AdbBridge.execShell(app, command, timeoutMs);
        } else {
            String msg = "No non-root uid=2000 privilege backend connected. Enable Shizuku or Wireless debugging in OpenCode Controls.";
            if (rawFrame) writeRawSysError(out, 403, msg + "\n");
            else writeJson(out, 403, new JSONObject().put("ok", false).put("backend", "none").put("error", msg));
            return;
        }
        if (rawFrame) {
            byte[] stdoutBytes = res.stdout.getBytes(StandardCharsets.UTF_8);
            byte[] stderrBytes = res.stderr.getBytes(StandardCharsets.UTF_8);
            String hdr = "HTTP/1.1 200 OK\r\n"
                    + "Content-Type: application/octet-stream\r\n"
                    + "X-OPENCODE-Backend: " + backend + "\r\n"
                    + "X-OPENCODE-Exit-Code: " + res.exitCode + "\r\n"
                    + "X-OPENCODE-Stdout-Len: " + stdoutBytes.length + "\r\n"
                    + "Content-Length: " + (stdoutBytes.length + stderrBytes.length) + "\r\n"
                    + "Connection: close\r\n\r\n";
            out.write(hdr.getBytes(StandardCharsets.US_ASCII));
            if (stdoutBytes.length > 0) out.write(stdoutBytes);
            if (stderrBytes.length > 0) out.write(stderrBytes);
            out.flush();
            return;
        }
        writeJson(out, 200, new JSONObject()
                .put("ok", res.exitCode == 0)
                .put("backend", backend)
                .put("exitCode", res.exitCode)
                .put("stdout", res.stdout)
                .put("stderr", res.stderr));
    }

    private static void writeRawSysError(OutputStream out, int code, String msg) throws IOException {
        byte[] payload = msg.getBytes(StandardCharsets.UTF_8);
        String reason = code == 400 ? "Bad Request" : "Forbidden";
        String hdr = "HTTP/1.1 " + code + " " + reason + "\r\n"
                + "Content-Type: text/plain; charset=utf-8\r\n"
                + "X-OPENCODE-Exit-Code: 1\r\n"
                + "X-OPENCODE-Stdout-Len: 0\r\n"
                + "Content-Length: " + payload.length + "\r\n"
                + "Connection: close\r\n\r\n";
        out.write(hdr.getBytes(StandardCharsets.US_ASCII));
        out.write(payload);
        out.flush();
    }

    private void postNotification(String title, String message) {
        NotificationManager nm = app.getSystemService(NotificationManager.class);
        if (nm == null) return;
        Intent open = app.getPackageManager().getLaunchIntentForPackage(app.getPackageName());
        if (open == null) open = new Intent();
        open.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_NEW_TASK);
        PendingIntent pi = PendingIntent.getActivity(app, 2, open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder nb = Build.VERSION.SDK_INT >= 26
                ? new Notification.Builder(app, CHANNEL_AGENT)
                : new Notification.Builder(app);
        nb.setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
                .setContentTitle(title)
                .setContentText(message)
                .setStyle(new Notification.BigTextStyle().bigText(message))
                .setAutoCancel(true)
                .setContentIntent(pi);
        nm.notify(NOTIF_SEQ.incrementAndGet(), nb.build());
    }

    private String getClipboard() {
        AtomicReference<String> ref = new AtomicReference<>("");
        CountDownLatch latch = new CountDownLatch(1);
        mainHandler.post(() -> {
            try {
                ClipboardManager cm = app.getSystemService(ClipboardManager.class);
                if (cm != null && cm.hasPrimaryClip()) {
                    ClipData clip = cm.getPrimaryClip();
                    if (clip != null && clip.getItemCount() > 0) {
                        CharSequence seq = clip.getItemAt(0).coerceToText(app);
                        if (seq != null) ref.set(seq.toString());
                    }
                }
            } finally {
                latch.countDown();
            }
        });
        try { latch.await(2, TimeUnit.SECONDS); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
        return ref.get();
    }

    private void setClipboard(String text) {
        CountDownLatch latch = new CountDownLatch(1);
        mainHandler.post(() -> {
            try {
                ClipboardManager cm = app.getSystemService(ClipboardManager.class);
                if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("OpenCode Rune", text));
            } finally {
                latch.countDown();
            }
        });
        try { latch.await(2, TimeUnit.SECONDS); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
    }

    private void openTarget(String target) {
        Intent intent;
        if (target.startsWith("http://") || target.startsWith("https://")
                || target.startsWith("mailto:") || target.startsWith("market:")
                || target.startsWith("package:") || target.startsWith("tel:")) {
            intent = new Intent(Intent.ACTION_VIEW, Uri.parse(target));
        } else {
            File f = new File(target);
            if (f.isDirectory()) {
                Uri docUri = Uri.parse("content://com.android.externalstorage.documents/document/primary%3A");
                String extPath = Environment.getExternalStorageDirectory().getAbsolutePath();
                if (target.startsWith(extPath)) {
                    String rel = target.substring(extPath.length());
                    while (rel.startsWith("/")) rel = rel.substring(1);
                    docUri = Uri.parse("content://com.android.externalstorage.documents/document/"
                            + Uri.encode("primary:" + rel));
                }
                intent = new Intent(Intent.ACTION_VIEW);
                intent.setDataAndType(docUri, "vnd.android.document/directory");
            } else {
                Uri contentUri = OpencodeFileProvider.uriForFile(f);
                String mime = new OpencodeFileProvider().getType(contentUri);
                intent = new Intent(Intent.ACTION_VIEW);
                intent.setDataAndType(contentUri, mime);
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            }
        }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        app.startActivity(intent);
    }

    private void speak(String text) {
        mainHandler.post(() -> {
            if (tts == null) {
                tts = new TextToSpeech(app, status -> {
                    if (status == TextToSpeech.SUCCESS) {
                        ttsReady = true;
                        tts.speak(text, TextToSpeech.QUEUE_FLUSH, null, "opencode-tts");
                    }
                });
            } else if (ttsReady) {
                tts.speak(text, TextToSpeech.QUEUE_FLUSH, null, "opencode-tts");
            }
        });
    }

    private static String readLine(InputStream in) throws IOException {
        ByteArrayOutputStream baos = new ByteArrayOutputStream(128);
        int prev = -1;
        while (true) {
            int b = in.read();
            if (b < 0) return baos.size() == 0 ? null : new String(baos.toByteArray(), StandardCharsets.UTF_8);
            if (b == '\n') {
                byte[] arr = baos.toByteArray();
                int len = (prev == '\r' && arr.length > 0) ? arr.length - 1 : arr.length;
                return new String(arr, 0, len, StandardCharsets.UTF_8);
            }
            if (baos.size() >= MAX_LINE_BYTES) {
                throw new IOException("Header line exceeds limit");
            }
            baos.write(b);
            prev = b;
        }
    }

    private static JSONObject errorJson(String msg) {
        try { return new JSONObject().put("ok", false).put("error", msg); }
        catch (Exception e) { return new JSONObject(); }
    }

    private static void writeJson(OutputStream out, int code, JSONObject obj) throws IOException {
        byte[] payload = obj.toString().getBytes(StandardCharsets.UTF_8);
        String hdr = ControlSecurityPolicy.securityHeadersBlock(code, payload.length);
        out.write(hdr.getBytes(StandardCharsets.US_ASCII));
        out.write(payload);
        out.flush();
    }
}
