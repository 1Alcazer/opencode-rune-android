package ai.opencode.rune;

import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.RemoteException;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/**
 * Pure Android Binder client for Shizuku v11–v13 ({@code moe.shizuku.server.IShizukuService}),
 * providing zero-root {@code uid=2000(shell)} process execution.
 */
public final class ShizukuBridge {
    private static final String TAG = "OpencodeShizuku";
    private static final String[] MANAGER_PACKAGES = {
            "moe.shizuku.privileged.api",
            "moe.shizuku.manager",
            "roro.stellar.manager"
    };
    private static final String SERVICE_DESC = "moe.shizuku.server.IShizukuService";
    private static final String APP_DESC = "moe.shizuku.server.IShizukuApplication";
    private static final String PROC_DESC = "moe.shizuku.server.IRemoteProcess";

    private static final int TX_VERSION = IBinder.FIRST_CALL_TRANSACTION + 2;          // 3
    private static final int TX_UID = IBinder.FIRST_CALL_TRANSACTION + 3;              // 4
    private static final int TX_NEW_PROCESS = IBinder.FIRST_CALL_TRANSACTION + 7;      // 8
    private static final int TX_ATTACH_APP_V11 = IBinder.FIRST_CALL_TRANSACTION + 13;  // 14
    private static final int TX_REQ_PERM = IBinder.FIRST_CALL_TRANSACTION + 14;        // 15
    private static final int TX_CHECK_SELF_PERM = IBinder.FIRST_CALL_TRANSACTION + 15; // 16
    private static final int TX_ATTACH_APP_V13 = IBinder.FIRST_CALL_TRANSACTION + 17;  // 18

    private static final int PROC_TX_OUTPUT = IBinder.FIRST_CALL_TRANSACTION;      // 1
    private static final int PROC_TX_INPUT = IBinder.FIRST_CALL_TRANSACTION + 1;   // 2
    private static final int PROC_TX_ERROR = IBinder.FIRST_CALL_TRANSACTION + 2;   // 3
    private static final int PROC_TX_EXIT = IBinder.FIRST_CALL_TRANSACTION + 4;    // 5
    private static final int PROC_TX_DESTROY = IBinder.FIRST_CALL_TRANSACTION + 5; // 6
    private static final int PROC_TX_WAIT_TIMEOUT = IBinder.FIRST_CALL_TRANSACTION + 7; // 8

    private static final int APP_TX_BIND = IBinder.FIRST_CALL_TRANSACTION + 1;     // 2
    private static final int APP_TX_PERM_RES = IBinder.FIRST_CALL_TRANSACTION + 2; // 3

    private static volatile IBinder serviceBinder;
    private static volatile boolean permissionGranted;
    private static volatile boolean autoPermRequested;
    private static volatile int serverUid = -1;
    private static volatile int serverVersion = -1;

    private static final Binder APP_STUB = new Binder() {
        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code == INTERFACE_TRANSACTION) {
                if (reply != null) reply.writeString(APP_DESC);
                return true;
            }
            if (code == APP_TX_BIND) {
                data.enforceInterface(APP_DESC);
                if (data.readInt() != 0) {
                    Bundle b = Bundle.CREATOR.createFromParcel(data);
                    serverUid = b.getInt("shizuku:attach-reply-uid", -1);
                    serverVersion = b.getInt("shizuku:attach-reply-version", -1);
                    permissionGranted = b.getBoolean("shizuku:attach-reply-permission-granted", false);
                    Log.i(TAG, "Attached uid=" + serverUid + " v=" + serverVersion + " granted=" + permissionGranted);
                    if (!permissionGranted) {
                        requestPermissionIfNeeded();
                    }
                }
                return true;
            }
            if (code == APP_TX_PERM_RES) {
                data.enforceInterface(APP_DESC);
                data.readInt();
                if (data.readInt() != 0) {
                    Bundle b = Bundle.CREATOR.createFromParcel(data);
                    permissionGranted = b.getBoolean("shizuku:request-permission-reply-allowed", false);
                    Log.i(TAG, "Permission reply granted=" + permissionGranted);
                }
                return true;
            }
            return super.onTransact(code, data, reply, flags);
        }
    };

    private static final IBinder.DeathRecipient DEATH_RECIPIENT = () -> {
        serviceBinder = null;
        permissionGranted = false;
        serverUid = -1;
        serverVersion = -1;
        Log.i(TAG, "Binder disconnected");
    };

    private ShizukuBridge() {
    }

    public static final class ExecResult {
        public final int exitCode;
        public final String stdout;
        public final String stderr;

        public ExecResult(int exitCode, String stdout, String stderr) {
            this.exitCode = exitCode;
            this.stdout = stdout;
            this.stderr = stderr;
        }
    }

    public static void onBinderReceived(IBinder binder, String packageName) {
        if (binder == null || binder == serviceBinder) return;
        if (serviceBinder != null) {
            try {
                serviceBinder.unlinkToDeath(DEATH_RECIPIENT, 0);
            } catch (Throwable ignored) {
            }
        }
        serviceBinder = binder;
        try {
            binder.linkToDeath(DEATH_RECIPIENT, 0);
        } catch (Throwable ignored) {
        }
        attachApplication(binder, packageName);
        checkPermissionLive();
    }

    public static IBinder getBinder() {
        return serviceBinder;
    }

    public static String resolveInstalledManager(Context context) {
        PackageManager pm = context.getPackageManager();
        for (String pkg : MANAGER_PACKAGES) {
            try {
                pm.getPackageInfo(pkg, 0);
                return pkg;
            } catch (PackageManager.NameNotFoundException ignored) {
            }
        }
        return null;
    }

    public static boolean isInstalled(Context context) {
        return resolveInstalledManager(context) != null;
    }

    public static void requestPermissionIfNeeded() {
        if (!isAlive() || hasPermission() || autoPermRequested) return;
        autoPermRequested = true;
        requestPermission(101);
    }

    public static boolean isAlive() {
        IBinder b = serviceBinder;
        return b != null && b.pingBinder();
    }

    public static boolean hasPermission() {
        if (!isAlive()) return false;
        return checkPermissionLive();
    }

    public static int serverUid() {
        if (serverUid < 0 && isAlive()) serverUid = queryInt(TX_UID, -1);
        return serverUid;
    }

    public static int serverVersion() {
        if (serverVersion < 0 && isAlive()) serverVersion = queryInt(TX_VERSION, -1);
        return serverVersion;
    }

    public static boolean requestPermission(int requestCode) {
        IBinder b = serviceBinder;
        if (b == null || !b.pingBinder()) return false;
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(SERVICE_DESC);
            data.writeInt(requestCode);
            b.transact(TX_REQ_PERM, data, reply, 0);
            reply.readException();
            return true;
        } catch (Throwable e) {
            Log.w(TAG, "requestPermission failed: " + e.getMessage());
            return false;
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    public static ExecResult exec(String command, long timeoutMs) throws IOException {
        IBinder b = serviceBinder;
        if (b == null || !b.pingBinder()) throw new IOException("Shizuku service is not running");
        if (!hasPermission()) throw new IOException("Shizuku permission not granted");

        IBinder proc;
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(SERVICE_DESC);
            data.writeStringArray(new String[]{"/system/bin/sh", "-c", command});
            data.writeStringArray(null);
            data.writeString(null);
            b.transact(TX_NEW_PROCESS, data, reply, 0);
            reply.readException();
            proc = reply.readStrongBinder();
        } catch (RemoteException e) {
            throw new IOException("Shizuku newProcess failed: " + e.getMessage(), e);
        } finally {
            reply.recycle();
            data.recycle();
        }
        if (proc == null) throw new IOException("Shizuku returned null process binder");

        ParcelFileDescriptor stdinFd = null;
        ParcelFileDescriptor stdoutFd = null;
        ParcelFileDescriptor stderrFd = null;
        try {
            stdinFd = getFd(proc, PROC_TX_OUTPUT);
            if (stdinFd != null) {
                try { stdinFd.close(); } catch (IOException ignored) {}
                stdinFd = null;
            }
            stdoutFd = getFd(proc, PROC_TX_INPUT);
            stderrFd = getFd(proc, PROC_TX_ERROR);

            ByteArrayOutputStream outBuf = new ByteArrayOutputStream();
            ByteArrayOutputStream errBuf = new ByteArrayOutputStream();
            final ParcelFileDescriptor finalOut = stdoutFd;
            final ParcelFileDescriptor finalErr = stderrFd;
            Thread tOut = new Thread(() -> drainFd(finalOut, outBuf), "shizuku-out");
            Thread tErr = new Thread(() -> drainFd(finalErr, errBuf), "shizuku-err");
            tOut.start();
            tErr.start();

            boolean finished = waitForTimeout(proc, Math.max(1000L, timeoutMs));
            int code;
            if (!finished) {
                destroyProc(proc);
                code = 124;
            } else {
                code = exitValue(proc);
            }
            try {
                tOut.join(2000);
                tErr.join(2000);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
            return new ExecResult(
                    code,
                    new String(outBuf.toByteArray(), StandardCharsets.UTF_8),
                    new String(errBuf.toByteArray(), StandardCharsets.UTF_8)
            );
        } finally {
            closeQuietly(stdinFd);
            closeQuietly(stdoutFd);
            closeQuietly(stderrFd);
        }
    }

    private static void attachApplication(IBinder binder, String packageName) {
        Bundle args = new Bundle();
        args.putInt("shizuku:attach-api-version", 13);
        args.putString("shizuku:attach-package-name", packageName);

        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(SERVICE_DESC);
            data.writeStrongBinder(APP_STUB);
            data.writeInt(1);
            args.writeToParcel(data, 0);
            binder.transact(TX_ATTACH_APP_V13, data, reply, 0);
            reply.readException();
            return;
        } catch (Throwable ignored) {
        } finally {
            reply.recycle();
            data.recycle();
        }

        Parcel d11 = Parcel.obtain();
        Parcel r11 = Parcel.obtain();
        try {
            d11.writeInterfaceToken(SERVICE_DESC);
            d11.writeStrongBinder(APP_STUB);
            d11.writeString(packageName);
            binder.transact(TX_ATTACH_APP_V11, d11, r11, 0);
            r11.readException();
        } catch (Throwable ignored) {
        } finally {
            r11.recycle();
            d11.recycle();
        }
    }

    private static boolean checkPermissionLive() {
        IBinder b = serviceBinder;
        if (b == null || !b.pingBinder()) return false;
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(SERVICE_DESC);
            b.transact(TX_CHECK_SELF_PERM, data, reply, 0);
            reply.readException();
            permissionGranted = reply.readInt() != 0;
            return permissionGranted;
        } catch (Throwable ignored) {
            return permissionGranted;
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static int queryInt(int tx, int fallback) {
        IBinder b = serviceBinder;
        if (b == null || !b.pingBinder()) return fallback;
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(SERVICE_DESC);
            b.transact(tx, data, reply, 0);
            reply.readException();
            return reply.readInt();
        } catch (Throwable ignored) {
            return fallback;
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static ParcelFileDescriptor getFd(IBinder proc, int tx) throws IOException {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(PROC_DESC);
            proc.transact(tx, data, reply, 0);
            reply.readException();
            if (reply.readInt() != 0) return ParcelFileDescriptor.CREATOR.createFromParcel(reply);
            return null;
        } catch (RemoteException e) {
            throw new IOException("IRemoteProcess fd error: " + e.getMessage(), e);
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static boolean waitForTimeout(IBinder proc, long timeoutMs) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(PROC_DESC);
            data.writeLong(timeoutMs);
            data.writeString("MILLISECONDS");
            proc.transact(PROC_TX_WAIT_TIMEOUT, data, reply, 0);
            reply.readException();
            return reply.readInt() != 0;
        } catch (Throwable ignored) {
            return false;
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static int exitValue(IBinder proc) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(PROC_DESC);
            proc.transact(PROC_TX_EXIT, data, reply, 0);
            reply.readException();
            return reply.readInt();
        } catch (Throwable ignored) {
            return -1;
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static void destroyProc(IBinder proc) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(PROC_DESC);
            proc.transact(PROC_TX_DESTROY, data, reply, 0);
            reply.readException();
        } catch (Throwable ignored) {
        } finally {
            reply.recycle();
            data.recycle();
        }
    }

    private static void drainFd(ParcelFileDescriptor pfd, ByteArrayOutputStream out) {
        if (pfd == null) return;
        try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) {
            byte[] buf = new byte[8192];
            int n;
            while ((n = in.read(buf)) >= 0) out.write(buf, 0, n);
        } catch (IOException ignored) {
        }
    }

    private static void closeQuietly(ParcelFileDescriptor pfd) {
        if (pfd != null) {
            try { pfd.close(); } catch (IOException ignored) {}
        }
    }
}
