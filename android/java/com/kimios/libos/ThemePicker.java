package com.kimios.libos;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import java.io.*;

/** Dedicated ZIP picker. User-provided filenames are never used as paths. */
final class ThemePicker {
    static final int OPEN = 4701, SAVE = 4702;
    private static final int LIMIT = 10 * 1024 * 1024;
    // 0 idle, 1 pending, 2 imported, 3 cancelled, 4 failed, 5 saved, 6 too big.
    private static volatile int state;

    static synchronized long request(final Activity activity, int action) {
        if (action == 3) return state;
        if (activity == null || state == 1 || (action != 1 && action != 2)) return -1;
        final boolean save = action == 2;
        state = 1;
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                Intent intent = new Intent(save ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("application/zip");
                if (save) intent.putExtra(Intent.EXTRA_TITLE, "KimiOS.zip");
                else intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                        "application/zip", "application/x-zip-compressed", "application/octet-stream"});
                try {
                    activity.startActivityForResult(intent, save ? SAVE : OPEN);
                } catch (RuntimeException unavailable) { state = 4; }
            }
        });
        return 1;
    }

    static void complete(final Context ctx, int code, int resultCode, Intent data) {
        if (resultCode != Activity.RESULT_OK || data == null || data.getData() == null) {
            state = 3;
            return;
        }
        final Uri uri = data.getData();
        final boolean save = code == SAVE;
        new Thread(new Runnable() {
            @Override public void run() {
                File folder = new File(ctx.getFilesDir(), "disk/themes");
                File inbox = new File(folder, "inbox");
                File temp = null;
                try {
                    if (!save) {
                        inbox.mkdirs();
                        temp = File.createTempFile(".import", ".part", inbox);
                    }
                    try (InputStream in = save ? new FileInputStream(new File(folder, "KimiOS.zip"))
                            : ctx.getContentResolver().openInputStream(uri);
                         OutputStream out = save ? ctx.getContentResolver().openOutputStream(uri, "wt")
                            : new FileOutputStream(temp)) {
                        if (in == null || out == null) throw new IOException();
                        byte[] bytes = new byte[32768];
                        int total = 0, n;
                        while ((n = in.read(bytes)) > 0) {
                            total += n;
                            if (total > LIMIT) { state = 6; return; }
                            out.write(bytes, 0, n);
                        }
                        if (total == 0) throw new IOException();
                    }
                    if (!save) {
                        File dest = new File(inbox, "pack-" + System.currentTimeMillis() + ".zip");
                        if (dest.exists() || !temp.renameTo(dest)) throw new IOException();
                    }
                    state = save ? 5 : 2;
                } catch (Exception e) {
                    state = 4;
                } finally {
                    if (temp != null) temp.delete();
                }
            }
        }, "kimi-theme-picker").start();
    }
}
