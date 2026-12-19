package ai.opencode.rune;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

/**
 * Bundled Bionic ARM64 {@code libadb.so} client with single-flight Android {@link NsdManager}
 * Wireless Debugging discovery ({@code _adb-tls-connect._tcp.}, {@code _adb-tls-pairing._tcp.}).
 */
public final class AdbBridge {
    private static final String TAG = "OpencodeAdb";
    private static final String TYPE_CONNECT = "_adb-tls-connect._tcp.";
    private static final String TYPE_PAIRING = "_adb-tls-pairing._tcp.";

    private static final ExecutorService NSD_RESOLVE_EXEC = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "opencode-adb-nsd");
        t.setDaemon(true);
        return t;
    });

    private static volatile boolean discoveryStarted = false;
    private static volatile NsdManager nsdManager;
    private static volatile NsdManager.DiscoveryListener connectListener;
    private static volatile NsdManager.DiscoveryListener pairingListener;
    private static volatile String discoveredConnectTarget = "";
    private static volatile String discoveredPairingTarget = "";

    private AdbBridge() {
    }

    public static void startDiscovery(Context context) {
        if (discoveryStarted || context == null) return;
        synchronized (AdbBridge.class) {
            if (discoveryStarted) return;
            try {
                NsdManager nsd = (NsdManager) context.getApplicationContext()
                        .getSystemService(Context.NSD_SERVICE);
                if (nsd == null) return;
                discoveryStarted = true;
                nsdManager = nsd;
                connectListener = makeDiscoveryListener(nsd, false);
                pairingListener = makeDiscoveryListener(nsd, true);
                nsd.discoverServices(TYPE_CONNECT, NsdManager.PROTOCOL_DNS_SD, connectListener);
                nsd.discoverServices(TYPE_PAIRING, NsdManager.PROTOCOL_DNS_SD, pairingListener);
                // Bounded discovery window: stop NSD multicast after 20 s instead of leaving
                // it running for the lifetime of the process (saves battery).
                Thread timeout = new Thread(() -> {
                    try {
                        Thread.sleep(20_000L);
                    } catch (InterruptedException ignored) {
                    }
                    stopDiscovery();
                }, "opencode-adb-nsd-timeout");
                timeout.setDaemon(true);
                timeout.start();
            } catch (Throwable e) {
                discoveryStarted = false;
                Log.w(TAG, "NSD discovery unavailable: " + e.getMessage());
            }
        }
    }

    public static void stopDiscovery() {
        synchronized (AdbBridge.class) {
            if (!discoveryStarted) return;
            discoveryStarted = false;
            try {
                NsdManager nsd = nsdManager;
                if (nsd != null) {
                    if (connectListener != null) nsd.stopServiceDiscovery(connectListener);
                    if (pairingListener != null) nsd.stopServiceDiscovery(pairingListener);
                }
            } catch (Throwable ignored) {
            }
            connectListener = null;
            pairingListener = null;
        }
    }

    private static NsdManager.DiscoveryListener makeDiscoveryListener(NsdManager nsd, boolean isPairing) {
        return new NsdManager.DiscoveryListener() {
            @Override public void onStartDiscoveryFailed(String serviceType, int errorCode) {}
            @Override public void onStopDiscoveryFailed(String serviceType, int errorCode) {}
            @Override public void onDiscoveryStarted(String serviceType) {}
            @Override public void onDiscoveryStopped(String serviceType) {}

            @Override
            public void onServiceFound(NsdServiceInfo info) {
                NSD_RESOLVE_EXEC.execute(() -> resolveSingleFlight(nsd, info, isPairing));
            }

            @Override
            public void onServiceLost(NsdServiceInfo info) {
                if (isPairing) discoveredPairingTarget = "";
            }
        };
    }

    @SuppressWarnings("deprecation")
    private static void resolveSingleFlight(NsdManager nsd, NsdServiceInfo info, boolean isPairing) {
        CountDownLatch latch = new CountDownLatch(1);
        try {
            nsd.resolveService(info, new NsdManager.ResolveListener() {
                @Override
                public void onResolveFailed(NsdServiceInfo si, int errorCode) {
                    latch.countDown();
                }

                @Override
                public void onServiceResolved(NsdServiceInfo resolved) {
                    try {
                        InetAddress host = resolved.getHost();
                        int port = resolved.getPort();
                        if (host != null && port > 0) {
                            String hp = host.getHostAddress() + ":" + port;
                            if (isPairing) discoveredPairingTarget = hp;
                            else discoveredConnectTarget = hp;
                            Log.i(TAG, (isPairing ? "NSD pairing=" : "NSD connect=") + hp);
                        }
                    } finally {
                        latch.countDown();
                    }
                }
            });
            latch.await(2500, TimeUnit.MILLISECONDS);
        } catch (Throwable ignored) {
        }
    }

    public static String latestConnectTarget() {
        return discoveredConnectTarget;
    }

    public static String latestPairingTarget() {
        return discoveredPairingTarget;
    }

    public static boolean autoConnectIfNeeded(Context context) {
        if (!listOnlineDevices(context).isEmpty()) return true;
        String live = discoveredConnectTarget;
        if (!live.isEmpty()) {
            try {
                connect(context, live);
                if (!listOnlineDevices(context).isEmpty()) return true;
            } catch (IOException ignored) {
            }
        }
        String saved = ControlPrefs.adbTarget(context);
        if (!saved.isEmpty() && !saved.equals(live)) {
            try {
                connect(context, saved);
                if (!listOnlineDevices(context).isEmpty()) return true;
            } catch (IOException ignored) {
            }
        }
        return false;
    }

    private static ShizukuBridge.ExecResult runAdb(Context context, List<String> args, long timeoutMs)
            throws IOException {
        String libDir = context.getApplicationInfo().nativeLibraryDir;
        File adbExe = new File(libDir, "libadb.so");
        if (!adbExe.isFile()) throw new IOException("libadb.so missing from nativeLibraryDir");

        File home = context.getFilesDir();
        File tmpDir = new File(context.getCacheDir(), "tmp");
        if (!tmpDir.isDirectory()) tmpDir.mkdirs();

        List<String> cmd = new ArrayList<>(args.size() + 1);
        cmd.add(adbExe.getAbsolutePath());
        cmd.addAll(args);

        ProcessBuilder pb = new ProcessBuilder(cmd);
        pb.directory(home);
        Map<String, String> env = pb.environment();
        env.put("HOME", home.getAbsolutePath());
        env.put("TMPDIR", tmpDir.getAbsolutePath());
        env.put("LD_LIBRARY_PATH", libDir);
        env.put("ANDROID_ADB_SERVER_PORT", "5037");

        Process p = pb.start();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        ByteArrayOutputStream err = new ByteArrayOutputStream();
        Thread t1 = new Thread(() -> drain(p.getInputStream(), out), "oc-adb-out");
        Thread t2 = new Thread(() -> drain(p.getErrorStream(), err), "oc-adb-err");
        t1.start();
        t2.start();

        boolean done = false;
        try {
            done = p.waitFor(Math.max(2000L, timeoutMs), TimeUnit.MILLISECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        if (!done) {
            p.destroyForcibly();
            try { p.waitFor(1000, TimeUnit.MILLISECONDS); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
        }
        try {
            t1.join(1000);
            t2.join(1000);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
        int code = done ? p.exitValue() : 124;
        return new ShizukuBridge.ExecResult(
                code,
                new String(out.toByteArray(), StandardCharsets.UTF_8),
                new String(err.toByteArray(), StandardCharsets.UTF_8)
        );
    }

    public static String pair(Context context, String hostPort, String pairingCode) throws IOException {
        ShizukuBridge.ExecResult res = runAdb(context, Arrays.asList("pair", hostPort.trim(), pairingCode.trim()), 20000);
        String msg = (res.stdout + "\n" + res.stderr).trim();
        if (res.exitCode != 0) throw new IOException(msg.isEmpty() ? "Pairing failed" : msg);
        return msg;
    }

    public static String connect(Context context, String hostPort) throws IOException {
        String target = hostPort.trim();
        ShizukuBridge.ExecResult res = runAdb(context, Arrays.asList("connect", target), 10000);
        String msg = (res.stdout + "\n" + res.stderr).trim();
        if (res.exitCode != 0 || msg.contains("failed to connect") || msg.contains("cannot connect")) {
            throw new IOException(msg.isEmpty() ? "Connect failed" : msg);
        }
        ControlPrefs.setAdbTarget(context, target);
        return msg;
    }

    public static List<String> listOnlineDevices(Context context) {
        List<String> online = new ArrayList<>();
        try {
            ShizukuBridge.ExecResult res = runAdb(context, Arrays.asList("devices"), 5000);
            if (res.exitCode != 0) return online;
            for (String line : res.stdout.split("\\r?\\n")) {
                line = line.trim();
                if (line.isEmpty() || line.startsWith("List of devices") || line.startsWith("*")) continue;
                String[] parts = line.split("\\s+");
                if (parts.length >= 2 && "device".equals(parts[1])) online.add(parts[0]);
            }
        } catch (IOException ignored) {
        }
        return online;
    }

    public static ShizukuBridge.ExecResult execShell(Context context, String command, long timeoutMs)
            throws IOException {
        List<String> online = listOnlineDevices(context);
        if (online.isEmpty() && autoConnectIfNeeded(context)) {
            online = listOnlineDevices(context);
        }
        if (online.isEmpty()) {
            throw new IOException("No local ADB device online. Pair Wireless Debugging in OpenCode Controls.");
        }
        return runAdb(context, Arrays.asList("-s", online.get(0), "shell", command), timeoutMs);
    }

    private static void drain(InputStream in, ByteArrayOutputStream out) {
        byte[] buf = new byte[8192];
        try {
            int n;
            while ((n = in.read(buf)) >= 0) out.write(buf, 0, n);
        } catch (IOException ignored) {
        }
    }
}
