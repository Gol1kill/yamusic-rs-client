package io.github.spolzermod.yamusicrs;

import android.app.NativeActivity;
import android.os.Build;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.Window;
import android.view.WindowInsetsController;

public final class MusicActivity extends NativeActivity {
    public void musicHaptic(boolean confirm) {
        runOnUiThread(() -> {
            if (isFinishing() || !hasWindowFocus()) return;
            int effect = confirm && Build.VERSION.SDK_INT >= 30
                ? HapticFeedbackConstants.CONFIRM
                : HapticFeedbackConstants.CLOCK_TICK;
            getWindow().getDecorView().performHapticFeedback(effect);
        });
    }

    public void musicSystemBars(int surface, boolean lightBackground) {
        runOnUiThread(() -> {
            Window window = getWindow();
            window.setNavigationBarColor(surface);
            if (Build.VERSION.SDK_INT >= 29) {
                window.setNavigationBarContrastEnforced(false);
            }
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController controller = window.getInsetsController();
                if (controller != null) {
                    int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    controller.setSystemBarsAppearance(lightBackground ? mask : 0, mask);
                }
            } else {
                View decor = window.getDecorView();
                int mask = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                decor.setSystemUiVisibility((decor.getSystemUiVisibility() & ~mask) | (lightBackground ? mask : 0));
            }
        });
    }
}
