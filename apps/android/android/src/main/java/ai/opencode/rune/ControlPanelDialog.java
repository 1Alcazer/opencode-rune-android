package ai.opencode.rune;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.PowerManager;
import android.provider.Settings;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

/**
 * Pure Android SDK Plug-and-Play control dialog and onboarding helper for OpenCode Rune.
 * Lets the user grant All-Files Access, exempt battery optimization, trigger Shizuku v11–v13,
 * or pair zero-config Wireless Debugging (pre-filled via {@link AdbBridge} NSD) in one tap.
 */
public final class ControlPanelDialog {
    private ControlPanelDialog() {
    }

    public static void showQuickSetupIfNeeded(Activity act) {
        if (act == null || act.isFinishing() || act.isDestroyed()) return;
        if (ControlPrefs.setupPromptShown(act)) return;
        boolean allFiles = Build.VERSION.SDK_INT >= 30 && Environment.isExternalStorageManager();
        if (allFiles) {
            ControlPrefs.setSetupPromptShown(act);
            return;
        }
        ControlPrefs.setSetupPromptShown(act);
        new AlertDialog.Builder(act, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setTitle("Plug & Play Access Setup")
                .setMessage("OpenCode Rune runs OpenCode 2.5.1 + Rune GPU natively on ARM64 without root.\n\n"
                        + "1) Grant All-Files Access once so agents can edit /storage/emulated/0 directly.\n"
                        + "2) Shizuku / Wireless Debugging (uid=2000) auto-connects when enabled, or can be paired anytime from the ⚡ Control menu.")
                .setPositiveButton("Grant All-Files", (d, w) -> openAllFilesSettings(act))
                .setNeutralButton("Device Controls", (d, w) -> showControlPanel(act))
                .setNegativeButton("Use App Sandbox", null)
                .show();
    }

    public static void showControlPanel(Activity act) {
        if (act == null || act.isFinishing()) return;
        // Start device-control discovery only when the panel is opened (saves battery).
        try {
            AdbBridge.startDiscovery(act.getApplicationContext());
            if (ShizukuBridge.isAlive() && !ShizukuBridge.hasPermission()) {
                ShizukuBridge.requestPermissionIfNeeded();
            }
        } catch (Throwable ignored) {
        }
        new Thread(() -> {
            String summary;
            boolean allFiles = Build.VERSION.SDK_INT >= 30 && Environment.isExternalStorageManager();
            PowerManager pm = act.getSystemService(PowerManager.class);
            boolean batteryUnrestricted = Build.VERSION.SDK_INT < 23
                    || (pm != null && pm.isIgnoringBatteryOptimizations(act.getPackageName()));
            try {
                JSONObject st = OpencodeControlServer.buildStatusJson(act);
                JSONObject shiz = st.optJSONObject("shizuku");
                JSONObject adb = st.optJSONObject("adb");
                summary = "Tier: " + st.optString("rootlessTier") + " (uid=" + st.optInt("appUid") + ")\n"
                        + "Engine: OpenCode " + st.optString("opencodeVersion") + " (bun --smol)\n"
                        + "All-Files Access: " + (allFiles ? "Granted" : "Not granted") + "\n"
                        + "Battery Unrestricted: " + (batteryUnrestricted ? "Yes" : "No (Recommended)") + "\n"
                        + "Shizuku (uid=2000): " + (shiz != null && shiz.optBoolean("permissionGranted")
                                ? "Ready (v" + shiz.optInt("version") + ")"
                                : (shiz != null && shiz.optBoolean("running")
                                        ? "Running (tap Grant)"
                                        : (shiz != null && shiz.optBoolean("installed")
                                                ? "Installed (not running)"
                                                : "Not installed"))) + "\n"
                        + "Wireless ADB (uid=2000): " + (adb != null && adb.optBoolean("shellReady")
                                ? "Connected (" + adb.optJSONArray("onlineDevices") + ")"
                                : (!AdbBridge.latestConnectTarget().isEmpty()
                                        ? "Discovered " + AdbBridge.latestConnectTarget()
                                        : "Not paired"));
            } catch (Exception e) {
                summary = "Status error: " + e.getMessage();
            }

            final String finalSummary = summary;
            act.runOnUiThread(() -> {
                if (act.isFinishing() || act.isDestroyed()) return;
                String[] actions = new String[]{
                        allFiles ? "All-Files Access (Granted)" : "Grant All-Files Access (1-Tap)",
                        batteryUnrestricted ? "Battery Optimization (Unrestricted)" : "Disable Battery Optimization (Recommended)",
                        ShizukuBridge.hasPermission() ? "Shizuku uid=2000 (Ready)"
                                : (ShizukuBridge.isAlive() ? "Authorize Shizuku Dialog" : "Open / Launch Shizuku"),
                        "Pair Wireless Debugging (Auto-Detected NSD)",
                };
                new AlertDialog.Builder(act, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                        .setTitle("OpenCode Rune Controls")
                        .setItems(actions, (d, which) -> {
                            switch (which) {
                                case 0: openAllFilesSettings(act); break;
                                case 1: openBatterySettings(act); break;
                                case 2: handleShizukuAction(act); break;
                                case 3: showAdbPairDialog(act); break;
                                default: break;
                            }
                        })
                        .setNeutralButton("Telemetry", (d, w) -> new AlertDialog.Builder(act, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                                .setTitle("Live Runtime Telemetry")
                                .setMessage(finalSummary)
                                .setPositiveButton("OK", null)
                                .show())
                        .setNegativeButton("Close", null)
                        .show();
            });
        }, "opencode-ctl-panel").start();
    }

    public static void openAllFilesSettings(Activity act) {
        if (Build.VERSION.SDK_INT >= 30) {
            try {
                act.startActivity(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                        Uri.parse("package:" + act.getPackageName())));
            } catch (Exception ignored) {
                act.startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
            }
        } else {
            act.requestPermissions(new String[]{
                    Manifest.permission.READ_EXTERNAL_STORAGE,
                    Manifest.permission.WRITE_EXTERNAL_STORAGE
            }, 102);
        }
    }

    private static void openBatterySettings(Activity act) {
        if (Build.VERSION.SDK_INT >= 23) {
            try {
                act.startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                        Uri.parse("package:" + act.getPackageName())));
                return;
            } catch (Exception ignored) {
            }
            act.startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS));
        }
    }

    private static void handleShizukuAction(Activity act) {
        if (ShizukuBridge.isAlive()) {
            if (!ShizukuBridge.hasPermission()) {
                ShizukuBridge.requestPermission(101);
                Toast.makeText(act, "Tap Allow on the Shizuku dialog", Toast.LENGTH_SHORT).show();
            } else {
                Toast.makeText(act, "Shizuku uid=2000 active!", Toast.LENGTH_SHORT).show();
            }
            return;
        }
        String pkg = ShizukuBridge.resolveInstalledManager(act);
        if (pkg != null) {
            Intent launch = act.getPackageManager().getLaunchIntentForPackage(pkg);
            if (launch != null) {
                act.startActivity(launch);
                return;
            }
        }
        Toast.makeText(act, "Install Shizuku or pair Wireless Debugging", Toast.LENGTH_SHORT).show();
    }

    private static void showAdbPairDialog(Activity act) {
        LinearLayout box = new LinearLayout(act);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(48, 24, 48, 12);

        TextView hint = new TextView(act);
        hint.setText("Developer Options -> Wireless Debugging -> Pair device with pairing code.\nDiscovered ports are pre-filled automatically:");
        box.addView(hint);

        EditText etPair = new EditText(act);
        etPair.setHint("Pairing IP:port (e.g. 127.0.0.1:37123)");
        etPair.setText(AdbBridge.latestPairingTarget());
        box.addView(etPair);

        EditText etCode = new EditText(act);
        etCode.setHint("6-digit pairing code");
        etCode.setInputType(InputType.TYPE_CLASS_NUMBER);
        box.addView(etCode);

        EditText etConn = new EditText(act);
        etConn.setHint("Connect IP:port (main Wireless Debugging port)");
        String conn = !AdbBridge.latestConnectTarget().isEmpty()
                ? AdbBridge.latestConnectTarget()
                : ControlPrefs.adbTarget(act);
        etConn.setText(conn);
        box.addView(etConn);

        new AlertDialog.Builder(act, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setTitle("Pair Wireless Debugging (uid=2000)")
                .setView(box)
                .setPositiveButton("Pair & Connect", (d, w) -> {
                    String pairHp = etPair.getText().toString().trim();
                    String code = etCode.getText().toString().trim();
                    String connHp = etConn.getText().toString().trim();
                    new Thread(() -> {
                        try {
                            if (!pairHp.isEmpty() && !code.isEmpty()) {
                                AdbBridge.pair(act, pairHp, code);
                            }
                            if (!connHp.isEmpty()) {
                                AdbBridge.connect(act, connHp);
                            } else {
                                AdbBridge.autoConnectIfNeeded(act);
                            }
                            act.runOnUiThread(() -> Toast.makeText(act,
                                    "Wireless ADB uid=2000 connected!", Toast.LENGTH_SHORT).show());
                        } catch (Exception e) {
                            act.runOnUiThread(() -> Toast.makeText(act,
                                    "ADB error: " + e.getMessage(), Toast.LENGTH_LONG).show());
                        }
                    }, "opencode-adb-pair").start();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }
}
