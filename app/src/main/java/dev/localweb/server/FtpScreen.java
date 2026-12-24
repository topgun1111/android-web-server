package dev.localweb.server;

import android.app.AlertDialog;
import android.content.Intent;
import android.content.Context;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.net.Uri;
import android.text.InputType;
import android.view.View;
import android.view.WindowManager;
import android.widget.*;
import org.json.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.ArrayDeque;
import java.util.concurrent.Executors;
import java.util.concurrent.ExecutorService;

final class FtpScreen {
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    // Keep the pause control available if Android recreates the Activity during a transfer.
    private static volatile File activePauseMarker;
    private static volatile TransferLog recentLog;
    private JSONObject loggedRequest;
    private TransferLog requestLog;
    private final MainActivity activity;
    private final JSONObject settings = new JSONObject();
    private String folder = "/";
    private JSONArray items = new JSONArray();

    FtpScreen(MainActivity activity) { this.activity = activity; }
    static File archive(Context context) { return new File(context.getFilesDir(), "ftp-ready.zip"); }
    static boolean operationActive() { return activePauseMarker != null; }
    static boolean hasRecentLog() { return recentLog != null; }

    // Keep every event in order, independently of status/UI refresh throttling.
    // Bounded in-memory history is shared across Activity instances and retries.
    private static final class TransferLog {
        private static final int MAX_EVENTS = 1000, MAX_CHARS = 96 * 1024;
        private static final java.time.format.DateTimeFormatter TIME =
                java.time.format.DateTimeFormatter.ofPattern("HH:mm:ss", java.util.Locale.ROOT);
        private final ArrayDeque<String> events = new ArrayDeque<>();
        private int characters;
        private long version;
        private long lastEvent = android.os.SystemClock.elapsedRealtime();
        private boolean truncated;
        private String status = "";

        void append(String value) { append(value, true); }

        synchronized void append(String value, boolean updateStatus) {
            if (value == null || value.isEmpty()) return;
            if (updateStatus) status = value.length() > 2048 ? value.substring(0, 2048) + "…" : value;
            String prefix = "[" + java.time.LocalTime.now().format(TIME) + "] ";
            if (value.length() > MAX_CHARS - prefix.length() - 2) {
                value = value.substring(0, MAX_CHARS - prefix.length() - 2) + "…";
                truncated = true;
            }
            String event = prefix + value + "\n";
            events.addLast(event);
            characters += event.length();
            while (events.size() > MAX_EVENTS || characters > MAX_CHARS) {
                characters -= events.removeFirst().length();
                truncated = true;
            }
            lastEvent = android.os.SystemClock.elapsedRealtime();
            version++;
        }

        synchronized long secondsSinceEvent() {
            return (android.os.SystemClock.elapsedRealtime() - lastEvent) / 1000;
        }

        synchronized LogSnapshot snapshot(long previous) {
            if (version == previous) return null;
            StringBuilder output = new StringBuilder(characters + 96);
            if (truncated) output.append("… Önceki günlük satırları kaldırıldı.\n");
            for (String event : events) output.append(event);
            return new LogSnapshot(version, output.toString(), status);
        }
    }

    private static final class LogSnapshot {
        final long version;
        final String text, status;
        LogSnapshot(long version, String text, String status) {
            this.version = version; this.text = text; this.status = status;
        }
    }

    // Poll at a modest rate rather than posting one UI operation for every file.
    // Stop refreshing as soon as the dialog closes or its Activity is destroyed.
    private static final class LogView extends ScrollView {
        private final MainActivity activity;
        private final TransferLog log;
        private final TextView text, currentStatus, elapsed;
        private final boolean live;
        private long seen = -1;
        private boolean followOnLayout;
        private final Runnable refreshLog = new Runnable() {
            @Override public void run() {
                if (!isAttachedToWindow() || activity.isFinishing() || activity.isDestroyed()) return;
                LogSnapshot snapshot = log.snapshot(seen);
                if (snapshot != null) {
                    followOnLayout = seen == -1 || followOnLayout || !canScrollVertically(1);
                    seen = snapshot.version;
                    if (!snapshot.status.contentEquals(currentStatus.getText()))
                        currentStatus.setText(snapshot.status);
                    // Keep the full bounded history for copying, but avoid laying out 96 KiB on each refresh.
                    String visible = snapshot.text;
                    if (visible.length() > 16000) {
                        int first = visible.indexOf('\n', visible.length() - 16000);
                        if (first >= 0) visible = "… Önceki günlük satırları gizli; tam günlük kopyalanabilir.\n" + visible.substring(first + 1);
                    }
                    text.setText(visible);
                }
                if (live) {
                    long seconds = log.secondsSinceEvent();
                    elapsed.setText(seconds >= 15 ? "Yeni ilerleme bildirimi yok • " + seconds + " sn"
                            : "Son güncelleme: " + seconds + " sn önce");
                }
                postDelayed(this, 500);
            }
        };

        LogView(MainActivity activity, TransferLog log, TextView currentStatus, TextView elapsed, boolean live) {
            super(activity);
            this.activity = activity;
            this.log = log;
            this.currentStatus = currentStatus;
            this.elapsed = elapsed;
            this.live = live;
            int density = Math.round(12 * activity.getResources().getDisplayMetrics().density);
            setBackgroundColor(0xff161b22);
            setFillViewport(true);
            text = new TextView(activity);
            text.setTextColor(0xffe6edf3);
            text.setTypeface(android.graphics.Typeface.MONOSPACE);
            text.setTextSize(12);
            text.setPadding(density, density, density, density);
            text.setTextIsSelectable(true);
            addView(text, new ScrollView.LayoutParams(-1, -2));
        }

        @Override protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
            super.onLayout(changed, left, top, right, bottom);
            // New text height is reliable after the layout pass, not immediately after setText.
            if (followOnLayout) {
                followOnLayout = false;
                scrollTo(0, text.getHeight());
            }
        }

        @Override protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            post(refreshLog);
        }
        @Override protected void onDetachedFromWindow() {
            removeCallbacks(refreshLog);
            super.onDetachedFromWindow();
        }
    }

    private static View logPanel(MainActivity activity, TransferLog log, boolean live) {
        LinearLayout container = new LinearLayout(activity);
        container.setOrientation(LinearLayout.VERTICAL);
        int height = Math.round(activity.getResources().getDisplayMetrics().heightPixels * 0.50f);
        TextView currentStatus = new TextView(activity);
        int padding = Math.round(12 * activity.getResources().getDisplayMetrics().density);
        currentStatus.setPadding(padding, padding, padding, padding);
        currentStatus.setMaxLines(2);
        currentStatus.setEllipsize(android.text.TextUtils.TruncateAt.END);
        container.addView(currentStatus, new LinearLayout.LayoutParams(-1, -2));
        TextView elapsed = new TextView(activity);
        if (live) {
            elapsed.setTextSize(12);
            elapsed.setPadding(padding, 0, padding, padding / 2);
            container.addView(elapsed, new LinearLayout.LayoutParams(-1, -2));
        }
        container.addView(new LogView(activity, log, currentStatus, elapsed, live), new LinearLayout.LayoutParams(-1, height));
        return container;
    }

    static void showRecentLog(MainActivity activity) {
        TransferLog log = recentLog;
        if (log == null) return;
        AlertDialog dialog = new AlertDialog.Builder(activity).setTitle("FTP işlem günlüğü")
                .setView(logPanel(activity, log, false)).setPositiveButton("Kapat", null)
                .setNeutralButton("Kopyala", null).show();
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> {
            LogSnapshot snapshot = log.snapshot(-1);
            ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
            if (snapshot != null && clipboard != null) {
                clipboard.setPrimaryClip(ClipData.newPlainText("FTP işlem günlüğü", snapshot.text));
                Toast.makeText(activity, "FTP günlüğü kopyalandı.", Toast.LENGTH_SHORT).show();
            }
        });
    }

    static synchronized boolean pauseActiveOperation() throws IOException {
        return pauseOperation(activePauseMarker);
    }

    private static synchronized boolean pauseOperation(File marker) throws IOException {
        if (marker == null || marker != activePauseMarker) return false;
        if (marker.createNewFile() || marker.isFile()) {
            WebService.status = "FTP duraklatılıyor…";
            TransferLog log = recentLog;
            if (log != null) log.append(WebService.status);
            return true;
        }
        return false;
    }

    private static synchronized void clearActiveOperation(File marker) {
        if (activePauseMarker == marker) activePauseMarker = null;
        marker.delete();
    }

    void open() {
        JSONObject remembered = new JSONObject();
        try { remembered = FtpProfile.read(activity); }
        catch (Exception error) { note("Kayıtlı FTP bilgileri okunamadı."); }
        LinearLayout form = new LinearLayout(activity);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(24, 8, 24, 8);
        EditText host = input(form, "FTP sunucusu", remembered.optString("host", "ftpupload.net"), false);
        EditText port = input(form, "Port", remembered.optString("port", "21"), false);
        port.setInputType(InputType.TYPE_CLASS_NUMBER);
        EditText user = input(form, "FTP kullanıcı adı", remembered.optString("user"), false);
        EditText pass = input(form, "FTP parolası", remembered.optString("password"), true);
        EditText path = input(form, "Başlangıç klasörü", remembered.optString("folder", "/"), false);
        CheckBox tls = new CheckBox(activity);
        tls.setText("Açık TLS (FTPS, önerilen)");
        tls.setChecked(remembered.optBoolean("tls", true));
        form.addView(tls);
        Button save = new Button(activity);
        save.setText("FTP bilgilerini kaydet");
        save.setOnClickListener(view -> {
            try {
                int number = Integer.parseInt(port.getText().toString().trim());
                if (number < 1 || number > 65535 || host.getText().toString().trim().isEmpty())
                    throw new IllegalArgumentException();
                JSONObject profile = new JSONObject().put("host", host.getText().toString().trim())
                        .put("port", number).put("user", user.getText().toString().trim())
                        .put("password", pass.getText().toString()).put("folder", path.getText().toString().trim())
                        .put("tls", tls.isChecked());
                FtpProfile.save(activity, profile);
                note("FTP bilgileri kaydedildi.");
            } catch (Exception error) { note("FTP bilgileri kaydedilemedi."); }
        });
        form.addView(save);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(form);
        AlertDialog dialog = new AlertDialog.Builder(activity).setTitle("FTP’den site al")
                .setView(scroll).setPositiveButton("Bağlan", null).setNegativeButton("İptal", null).create();
        if (archive(activity).isFile()) dialog.setButton(AlertDialog.BUTTON_NEUTRAL, "Son ZIP’i dışa aktar",
                (d, which) -> activity.exportFtpArchive());
        dialog.show();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            try {
                settings.put("host", host.getText().toString().trim());
                settings.put("port", Integer.parseInt(port.getText().toString().trim()));
                settings.put("user", user.getText().toString().trim());
                settings.put("password", pass.getText().toString());
                settings.put("tls", tls.isChecked());
                String requested = path.getText().toString().trim();
                if (!tls.isChecked()) {
                    new AlertDialog.Builder(activity).setTitle("Şifresiz FTP")
                            .setMessage("FTP parolası bu bağlantıda ağdan şifrelenmeden geçer.")
                            .setNegativeButton("Vazgeç", null)
                            .setPositiveButton("Bağlan", (d, which) -> { dialog.dismiss(); showFolder(requested); }).show();
                } else {
                    dialog.dismiss();
                    showFolder(requested);
                }
            } catch (Exception error) { host.setError("Sunucu ve geçerli port girin."); }
        });
    }

    private EditText input(LinearLayout form, String hint, String initial, boolean secret) {
        EditText field = new EditText(activity);
        field.setSingleLine(true);
        field.setHint(hint);
        field.setText(initial);
        if (secret) {
            field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
            field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        }
        form.addView(field);
        return field;
    }

    private void showFolder(String requested) {
        try {
            JSONObject data = new JSONObject(settings.toString());
            data.put("folder", requested).put("mode", "list");
            run(data, result -> {
                try {
                    items = result.getJSONArray("items");
                    folder = result.getString("folder");
                    pick();
                } catch (JSONException error) { alert("FTP dosya listesi okunamadı.", this::open); }
            }, () -> showFolder(requested));
        } catch (JSONException error) { alert("FTP isteği oluşturulamadı.", this::open); }
    }

    private void pick() {
        ArrayList<String> labels = new ArrayList<>();
        for (int i = 0; i < items.length(); i++) {
            JSONObject item = items.optJSONObject(i);
            String kind = item.optString("kind");
            labels.add((kind.equals("dir") ? "▸ " : kind.equals("unsupported") ? "✕ " : "    ") + item.optString("name")
                    + (kind.equals("file") && !item.isNull("size")
                    ? "  ·  " + android.text.format.Formatter.formatShortFileSize(activity, item.optLong("size")) : ""));
        }
        LinearLayout content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        TextView target = new TextView(activity);
        target.setPadding(24, 12, 24, 12);
        target.setText("Yerel hedef: " + RuntimeFiles.siteRelative(activity));
        content.addView(target);
        ListView list = new ListView(activity);
        list.setChoiceMode(ListView.CHOICE_MODE_MULTIPLE);
        list.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_list_item_multiple_choice, labels));
        content.addView(list, new LinearLayout.LayoutParams(-1, (int)(245 * activity.getResources().getDisplayMetrics().density)));
        LinearLayout navigation = new LinearLayout(activity);
        content.addView(navigation);
        Button up = new Button(activity);
        up.setText("Üst klasör");
        navigation.addView(up);
        up.setEnabled(!folder.equals("/"));
        Button enter = new Button(activity);
        enter.setText("Seçili klasörü aç");
        navigation.addView(enter);
        Button all = new Button(activity);
        all.setText("Tümü");
        all.setOnClickListener(v -> {
            for (int i = 0; i < items.length(); i++)
                list.setItemChecked(i, !items.optJSONObject(i).optString("kind").equals("unsupported"));
        });
        navigation.addView(all);
        CheckBox changes = new CheckBox(activity);
        changes.setText("Yalnız değişen dosyaları kopyala");
        content.addView(changes);
        Button sync = new Button(activity);
        sync.setText("Karşıdan eşitle");
        content.addView(sync);
        AlertDialog dialog = new AlertDialog.Builder(activity).setTitle(folder).setView(content)
                .setNegativeButton("Kapat", null).setPositiveButton("ZIP oluştur", null)
                .setNeutralButton("Yerel siteye kopyala", null).create();
        sync.setOnClickListener(view -> {
            dialog.dismiss();
            transfer("copy", new JSONArray(), true, true);
        });
        dialog.show();
        up.setOnClickListener(v -> {
            dialog.dismiss();
            int slash = folder.lastIndexOf('/');
            showFolder(slash <= 0 ? "/" : folder.substring(0, slash));
        });
        enter.setOnClickListener(v -> {
            JSONArray picked = selection(list);
            if (picked.length() != 1) { note("Tek bir klasör seçin."); return; }
            for (int i = 0; i < items.length(); i++) {
                JSONObject item = items.optJSONObject(i);
                if (item.optString("name").equals(picked.optString(0)) && item.optString("kind").equals("dir")) {
                    dialog.dismiss();
                    showFolder((folder.equals("/") ? "" : folder) + "/" + picked.optString(0));
                    return;
                }
            }
            note("Seçilen öğe bir klasör değil.");
        });
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            JSONArray picked = selection(list);
            if (picked.length() == 0) { note("Dosya veya klasör seçin."); return; }
            dialog.dismiss();
            transfer("zip", picked, false, false);
        });
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> {
            JSONArray picked = selection(list);
            if (picked.length() == 0 && !changes.isChecked()) { note("Dosya veya klasör seçin."); return; }
            String destination = RuntimeFiles.siteRelative(activity);
            boolean flatten = false;
            if (picked.length() == 1) {
                for (int i = 0; i < items.length(); i++) {
                    JSONObject item = items.optJSONObject(i);
                    if (picked.optString(0).equals(item.optString("name"))) flatten = item.optString("kind").equals("dir");
                }
            }
            StringBuilder preview = new StringBuilder(changes.isChecked() ? "Yalnız değişen dosyalar\n" : "Tam kopya\n");
            for (int i = 0; i < Math.min(picked.length(), 8); i++) {
                String name = picked.optString(i);
                preview.append(folder.equals("/") ? "" : folder).append('/').append(name).append(" → ")
                        .append(destination).append(flatten ? "/" : "/" + name).append('\n');
            }
            if (picked.length() == 0) preview.append("Geçerli FTP klasörü otomatik taranacak.\n");
            if (picked.length() > 8) preview.append("… +").append(picked.length() - 8);
            new AlertDialog.Builder(activity).setTitle("FTP kaynak ve hedef")
                    .setMessage(preview.toString())
                    .setNegativeButton("Vazgeç", null).setPositiveButton("Kopyala", (d, which) -> {
                        dialog.dismiss();
                        transfer("copy", picked, changes.isChecked(), false);
                    }).show();
        });
    }

    private JSONArray selection(ListView list) {
        JSONArray result = new JSONArray();
        for (int i = 0; i < items.length(); i++)
            if (list.isItemChecked(i)) result.put(items.optJSONObject(i).optString("name"));
        return result;
    }

    private void transfer(String mode, JSONArray selection, boolean changes, boolean sync) {
        try {
            JSONObject data = new JSONObject(settings.toString()).put("mode", mode).put("folder", folder)
                    .put("selected", selection).put("scan", changes).put("changes", changes)
                    .put("sync", sync).put("conflict", sync ? "replace" : "").put("work", "/aws/ftp-work")
                    .put("target", mode.equals("zip") ? "/aws/ftp-ready.zip" : RuntimeFiles.transferTarget(activity));
            runTransfer(data);
        } catch (JSONException error) { alert("FTP isteği oluşturulamadı.", this::pick); }
    }

    private void runTransfer(JSONObject data) {
        run(data, result -> {
            if (result.has("review")) {
                String report = result.optString("summary");
                AlertDialog.Builder review = new AlertDialog.Builder(activity).setTitle(
                        result.optBoolean("refreshed") ? "FTP güncel tarama sonucu" : "FTP tarama sonucu")
                        .setNegativeButton("Kapat", null);
                if (report.length() <= 16000) review.setMessage(report);
                else {
                    // A virtualized list keeps a large comparison responsive without omitting any rows.
                    ListView rows = new ListView(activity);
                    rows.setAdapter(new ArrayAdapter<String>(activity, android.R.layout.simple_list_item_1,
                            report.split("\\n\\n", -1)));
                    LinearLayout area = new LinearLayout(activity);
                    area.setOrientation(LinearLayout.VERTICAL);
                    int height = Math.round(activity.getResources().getDisplayMetrics().heightPixels * 0.60f);
                    area.addView(rows, new LinearLayout.LayoutParams(-1, height));
                    review.setView(area);
                }
                if (result.optInt("changed") > 0) review.setPositiveButton("Kopyala", (dialog, which) -> {
                    try { data.put("scan", false).put("review", result.getString("review")); runTransfer(data); }
                    catch (JSONException error) { note("Tarama sonucu uygulanamadı."); }
                });
                review.show();
            } else if (result.has("conflicts")) {
                String[] labels = {"Mevcut dosyaları koru", "Üzerine yaz", "İki kopyayı da sakla"};
                String[] policies = {"skip", "replace", "both"};
                new AlertDialog.Builder(activity)
                        .setTitle(result.optInt("conflicts") + " aynı adlı dosya • " + result.optInt("identical") + " aynı içerik")
                        .setItems(labels, (dialog, index) -> {
                            try { data.put("conflict", policies[index]); runTransfer(data); }
                            catch (JSONException error) { note("FTP seçimi uygulanamadı."); }
                        })
                        .setNegativeButton("İptal", null).show();
            } else if (data.optString("mode").equals("zip")) activity.exportFtpArchive();
            else {
                String message = result.optInt("files") + " dosya kopyalandı, "
                        + result.optInt("unchanged") + " değişmemiş dosya atlandı.";
                if (result.has("totals")) {
                    new AlertDialog.Builder(activity).setTitle("Eşitleme tamamlandı")
                            .setMessage(message + "\n\n" + result.optString("totals"))
                            .setPositiveButton("Kapat", null).show();
                } else note(message);
            }
        }, () -> runTransfer(data));
    }

    private interface Result { void accept(JSONObject result); }

    private void run(JSONObject data, Result completed, Runnable retry) {
        if (!activity.beginFtpOperation()) { note("Önce yerel sunucuyu durdurun."); return; }
        if (loggedRequest != data) {
            loggedRequest = data;
            requestLog = new TransferLog();
        }
        TransferLog log = requestLog;
        recentLog = log;
        String markerName = "ftp-pause-" + java.util.UUID.randomUUID();
        File marker = new File(activity.getFilesDir(), markerName);
        try { data.put("pause", "/aws/" + markerName); }
        catch (JSONException error) { activity.endFtpOperation(); note("FTP isteği oluşturulamadı."); return; }
        activePauseMarker = marker;
        WebService.status = "FTP işlemi sürüyor…";
        log.append(WebService.status);
        AlertDialog waiting = new AlertDialog.Builder(activity).setTitle("FTP işlem günlüğü")
                .setView(logPanel(activity, log, true)).setCancelable(false)
                .setNegativeButton("Duraklat", null).show();
        waiting.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        waiting.getButton(AlertDialog.BUTTON_NEGATIVE).setOnClickListener(view -> {
            try {
                if (pauseOperation(marker)) {
                    view.setEnabled(false);
                }
            } catch (IOException error) { note("Duraklatma isteği gönderilemedi."); }
        });
        TransferService.Hold hold = TransferService.begin(activity, "FTP işlemi sürüyor", () -> WebService.status, "Duraklat", () -> {
            try { pauseOperation(marker); }
            catch (IOException error) { log.append("Duraklatma isteği gönderilemedi."); }
        });
        WORK.execute(() -> {
            JSONObject result = null;
            String failure = null;
            String finalStatus = "FTP işlemi tamamlanamadı.";
            try {
                final long[] lastUpdate = {0};
                result = execute(data, value -> {
                    log.append(value, !marker.isFile());
                    long now = android.os.SystemClock.elapsedRealtime();
                    if (now - lastUpdate[0] < 150 || marker.isFile()) return;
                    lastUpdate[0] = now;
                    WebService.status = value;
                });
                if (result.optBoolean("paused")) finalStatus = "FTP duraklatıldı. Aynı seçimi yeniden deneyerek devam edebilirsiniz.";
                else if (result.has("review")) finalStatus = "FTP taraması tamamlandı.";
                else if (result.has("conflicts")) finalStatus = "FTP karşılaştırması tamamlandı.";
                else if (data.optString("mode").equals("list")) finalStatus = "FTP klasörü listelendi.";
                else if (data.optString("mode").equals("zip")) finalStatus = "FTP ZIP yedeği hazır.";
                else finalStatus = result.optInt("files") + " dosya kopyalandı, "
                        + result.optInt("unchanged") + " değişmemiş dosya atlandı.";
            } catch (Exception error) {
                failure = error.getMessage();
                finalStatus = "FTP hatası: " + (failure == null ? "İşlem tamamlanamadı." : failure);
            } finally {
                clearActiveOperation(marker);
                log.append(finalStatus);
                if (result != null && result.has("totals")) log.append(result.optString("totals"), false);
                WebService.status = finalStatus;
                activity.endFtpOperation();
                hold.close();
            }
            JSONObject reply = result;
            String message = failure;
            activity.runOnUiThread(() -> {
                if (activity.isFinishing() || activity.isDestroyed()) return;
                waiting.dismiss();
                if (reply != null && reply.optBoolean("paused")) {
                    new AlertDialog.Builder(activity).setTitle("FTP duraklatıldı")
                            .setMessage("İndirilen dosyalar korundu.")
                            .setPositiveButton("Devam et", (d, which) -> run(data, completed, retry))
                            .setNegativeButton("Kapat", null).show();
                } else if (reply != null) completed.accept(reply);
                else alert(message == null ? "FTP işlemi tamamlanamadı." : message, retry);
            });
        });
    }

    JSONObject execute(JSONObject data, java.util.function.Consumer<String> progress) throws Exception {
        if (!data.optString("mode").startsWith("github-")) {
            String host = data.optString("host");
            if (!host.matches("[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?"))
                throw new IOException("FTP sunucusu alanına yalnızca sunucu adını girin.");
            progress.accept("FTP sunucu adresi çözümleniyor…");
            JSONArray resolved = new JSONArray();
            try {
                for (java.net.InetAddress address : java.net.InetAddress.getAllByName(host))
                    resolved.put(address.getHostAddress().split("%", 2)[0]);
            } catch (java.net.UnknownHostException error) {
                throw new IOException("FTP sunucusu bulunamadı: " + host + ". Sunucu adresini ve internet bağlantısını kontrol edin.");
            }
            data.put("resolved", resolved);
        } else {
            // GitHub yolu: PRoot içindeki PHP DNS çözemeyebilir (curl kodu 6); adresi burada çözüp veririz.
            progress.accept("GitHub adresi çözümleniyor…");
            JSONArray resolved = new JSONArray();
            try {
                for (java.net.InetAddress address : java.net.InetAddress.getAllByName("api.github.com"))
                    resolved.put(address.getHostAddress().split("%", 2)[0]);
            } catch (java.net.UnknownHostException error) {
                throw new IOException("GitHub adresi bulunamadı. İnternet bağlantısını kontrol edin.");
            }
            data.put("resolved", resolved);
        }
        RuntimeFiles.prepare(activity);
        File files = activity.getFilesDir();
        File script = new File(files, "ftp-transfer.php");
        try (InputStream input = activity.getAssets().open("ftp-transfer.php"); OutputStream out = new FileOutputStream(script)) {
            RuntimeFiles.copy(input, out);
        }
        File certificates = new File(files, "ftp-ca.pem");
        try (InputStream input = activity.getAssets().open("ftp-ca.pem"); OutputStream out = new FileOutputStream(certificates)) {
            RuntimeFiles.copy(input, out);
        }
        String libs = activity.getApplicationInfo().nativeLibraryDir;
        java.util.List<String> command = new java.util.ArrayList<>(java.util.Arrays.asList(
                libs + "/libproot.so", "-0", "--kill-on-exit", "-r", RuntimeFiles.runtime(activity).getPath(),
                "-w", "/", "-b", "/dev", "-b", "/proc", "-b", files.getPath() + ":/aws"));
        String target = data.optString("target");
        if (!target.isEmpty() && !target.equals("/aws/ftp-ready.zip")) {
            if (!target.equals(RuntimeFiles.transferTarget(activity)))
                throw new IOException("Site klasörü değişti. İşlemi yeniden başlatın.");
            RuntimeFiles.requireExternal(activity);
            if (!RuntimeFiles.externalPath(activity).isEmpty()) {
                command.add("-b");
                command.add(RuntimeFiles.site(activity).getParentFile().getPath() + ":" + RuntimeFiles.externalMount(activity));
                data.put("external", true);
            }
        }
        command.add("/usr/bin/php84");
        command.add("/aws/ftp-transfer.php");
        ProcessBuilder pb = new ProcessBuilder(command).redirectErrorStream(true);
        pb.environment().put("PROOT_LOADER", libs + "/libproot-loader.so");
        pb.environment().put("PROOT_TMP_DIR", activity.getCacheDir().getPath());
        pb.environment().put("PROOT_NO_SECCOMP", "1");
        Process process = pb.start();
        try {
            try (Writer writer = new OutputStreamWriter(process.getOutputStream(), StandardCharsets.UTF_8)) {
                writer.write(data.toString());
                writer.write('\n');
            }
            JSONObject reply = null;
            try (BufferedReader reader = new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
                for (String line; (line = reader.readLine()) != null; ) {
                    if (!line.startsWith("{")) continue;
                    JSONObject event = new JSONObject(line);
                    if (event.has("status")) {
                        String value = event.optString("status");
                        progress.accept(value);
                    } else {
                        reply = event;
                        progress.accept("FTP yanıtı alındı; işlem kapatılıyor…");
                        break;
                    }
                }
            }
            if (reply != null && reply.has("error")) throw new IOException(reply.getString("error"));
            if (!process.waitFor(15, java.util.concurrent.TimeUnit.SECONDS))
                throw new IOException("FTP yanıtı alındı ancak işlem kapanmadı. Yeniden denemeden önce sonucu kontrol edin.");
            if (process.exitValue() != 0 || reply == null) throw new IOException("FTP istemcisi tamamlanamadı.");
            return reply;
        } finally { if (process.isAlive()) process.destroyForcibly(); }
    }

    private void alert(String message, Runnable retry) {
        new AlertDialog.Builder(activity).setTitle("FTP").setMessage(message)
                .setPositiveButton("Yeniden dene", (d, which) -> retry.run()).setNegativeButton("Kapat", null).show();
    }

    private void note(String message) {
        Toast.makeText(activity, message, Toast.LENGTH_LONG).show();
    }
}

