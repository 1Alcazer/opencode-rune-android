package ai.opencode.rune;

import android.content.Context;
import android.content.SharedPreferences;

/** Persistent zero-root control preferences for OpenCode Rune Android. */
public final class ControlPrefs {
    private static final String PREFS = "opencode_control_prefs";
    private static final String KEY_ADB_TARGET = "adb_target";
    private static final String KEY_SETUP_SHOWN = "setup_prompt_shown";
    private static final String KEY_UNRESTRICTED = "unrestricted_mode";

    private ControlPrefs() {
    }

    private static SharedPreferences sp(Context ctx) {
        return ctx.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    public static String adbTarget(Context ctx) {
        return sp(ctx).getString(KEY_ADB_TARGET, "");
    }

    public static void setAdbTarget(Context ctx, String target) {
        sp(ctx).edit().putString(KEY_ADB_TARGET, target == null ? "" : target.trim()).apply();
    }

    public static boolean setupPromptShown(Context ctx) {
        return sp(ctx).getBoolean(KEY_SETUP_SHOWN, false);
    }

    public static void setSetupPromptShown(Context ctx) {
        sp(ctx).edit().putBoolean(KEY_SETUP_SHOWN, true).apply();
    }

    public static boolean unrestricted(Context ctx) {
        return sp(ctx).getBoolean(KEY_UNRESTRICTED, true);
    }
}
