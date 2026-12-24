package dev.localweb.server;

import android.app.Activity;
import android.content.Context;
import android.os.Bundle;
import android.os.SystemClock;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * tools/smoke.py denemesi: arka plana alınan uygulamada iş parçacığı her saniye bir satır yazar.
 * guarded=true aktarım hizmetiyle, false hizmetsiz (karşılaştırma) çalışır.
 */
public final class TransferProbe extends Activity {
    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (saved != null) return;
        boolean guarded = getIntent().getBooleanExtra("guarded", true);
        Context app = getApplicationContext();
        File out = new File(getFilesDir(), guarded ? "probe-guarded.txt" : "probe-plain.txt");
        out.delete();
        TransferService.Hold hold = guarded
                ? TransferService.begin(this, "Deneme aktarımı", () -> "sürüyor", null, null) : null;
        new Thread(() -> {
            try {
                if (guarded) append(out, "sync " + syncSurvivesPause(app));
                for (int i = 0; i < 40; i++) {
                    append(out, "tick " + SystemClock.elapsedRealtime());
                    Thread.sleep(1000);
                }
                append(out, "done");
            } catch (Exception error) {
                android.util.Log.e("LocalWebServer", "Transfer probe failed", error);
            } finally { if (hold != null) hold.close(); }
        }, "transfer-probe").start();
    }

    /** Ekran kapanınca süren oyun eşitlemesinin iptal edilmediğini gerçek GameSync kuralıyla denetler. */
    private static String syncSurvivesPause(Context app) throws Exception {
        Field runningField = GameSync.class.getDeclaredField("RUNNING");
        Field generation = GameSync.class.getDeclaredField("generation");
        Method check = GameSync.class.getDeclaredMethod("check", Context.class, boolean.class, long.class);
        runningField.setAccessible(true);
        generation.setAccessible(true);
        check.setAccessible(true);
        AtomicBoolean running = (AtomicBoolean) runningField.get(null);
        running.set(true);
        try {
            GameSync.activity(app, true);
            long epoch = generation.getLong(null);
            GameSync.activity(app, false);
            check.invoke(null, app, false, epoch);
            return "ok";
        } catch (java.lang.reflect.InvocationTargetException cancelled) {
            return "cancelled";
        } finally { running.set(false); }
    }

    private static void append(File file, String line) throws IOException {
        try (FileOutputStream out = new FileOutputStream(file, true)) {
            out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
        }
    }
}
