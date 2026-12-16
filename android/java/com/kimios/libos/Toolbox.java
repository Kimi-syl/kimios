package com.kimios.libos;

import android.content.Context;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.ByteArrayOutputStream;
import java.util.zip.GZIPInputStream;

/**
 * Prebundled TUI toolbox (dash + coreutils + libs), shipped as
 * assets/toolbox.tar.gz and extracted into <files>/disk/alpine/root on first
 * run. Real musl ELFs are used because busybox *applets* die under Android's
 * per-app seccomp (SIGSYS), while dash/coreutils run like any other guest.
 */
public final class Toolbox {
    public static void ensure(Context ctx) {
        File root = new File(ctx.getFilesDir(), "disk/alpine/root");
        File marker = new File(ctx.getFilesDir(), "disk/.toolbox.v2");
        if (marker.exists()) return;
        try {
            InputStream raw = ctx.getAssets().open("toolbox.tar.gz");
            GZIPInputStream gz = new GZIPInputStream(raw);
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            byte[] buf = new byte[65536];
            int r;
            while ((r = gz.read(buf)) > 0) bos.write(buf, 0, r);
            gz.close();
            root.mkdirs();
            extractTar(bos.toByteArray(), root);
            marker.getParentFile().mkdirs();
            if (!marker.createNewFile() && !marker.exists()) {
                android.util.Log.i("KimiOS", "toolbox marker create failed");
            }
            android.util.Log.i("KimiOS", "toolbox extracted");
        } catch (Throwable t) {
            android.util.Log.i("KimiOS", "toolbox extract failed: " + t);
        }
    }

    /**
     * Guest browser renderer (`kimi-mb`), shipped as assets/kimi-mb.tar.gz.
     *
     * It is a static Linux binary built from the vendored MiniBrowser, not a
     * shell feature: it renders a page to one RGBA frame off the UI thread and
     * exits, so it is unpacked into the Alpine sysroot like any other guest
     * program (mode 0755, because this one really is exec'd).
     */
    public static void ensureGuest(Context ctx) {
        File root = new File(ctx.getFilesDir(), "disk/alpine/root");
        File marker = new File(ctx.getFilesDir(), "disk/.kimi-mb.v1");
        // The marker records the asset this install was unpacked from. A new APK
        // can ship a newer renderer, and the old marker must not keep the stale
        // binary: compare the asset's length+CRC and unpack again when it moved.
        String want = null;
        try {
            want = assetStamp(ctx, "kimi-mb.tar.gz");
        } catch (Throwable t) {
            android.util.Log.i("KimiOS", "guest asset stamp failed: " + t);
        }
        String have = null;
        try {
            if (marker.exists()) {
                java.io.FileInputStream mi = new java.io.FileInputStream(marker);
                byte[] mb = new byte[64];
                int mn = mi.read(mb);
                mi.close();
                if (mn > 0) have = new String(mb, 0, mn, "UTF-8").trim();
            }
        } catch (Throwable t) {}
        if (want != null && want.equals(have)) return;
        try {
            InputStream raw = ctx.getAssets().open("kimi-mb.tar.gz");
            GZIPInputStream gz = new GZIPInputStream(raw);
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            byte[] buf = new byte[65536];
            int r;
            while ((r = gz.read(buf)) > 0) bos.write(buf, 0, r);
            gz.close();
            root.mkdirs();
            extractTar(bos.toByteArray(), root);
            marker.getParentFile().mkdirs();
            if (want != null) {
                java.io.FileOutputStream mo = new java.io.FileOutputStream(marker);
                mo.write(want.getBytes("UTF-8"));
                mo.close();
            } else if (!marker.createNewFile() && !marker.exists()) {
                android.util.Log.i("KimiOS", "guest marker create failed");
            }
            android.util.Log.i("KimiOS", "guest renderer extracted " + want);
        } catch (Throwable t) {
            android.util.Log.i("KimiOS", "guest extract failed: " + t);
        }
    }

    /** Length and CRC32 of an APK asset, as a short version string. */
    private static String assetStamp(Context ctx, String name) throws Exception {
        InputStream in = ctx.getAssets().open(name);
        java.util.zip.CRC32 crc = new java.util.zip.CRC32();
        byte[] buf = new byte[65536];
        long total = 0;
        int r;
        while ((r = in.read(buf)) > 0) { crc.update(buf, 0, r); total += r; }
        in.close();
        return total + ":" + crc.getValue();
    }
    private static void extractTar(byte[] t, File root) throws Exception {
        int off = 0;
        while (off + 512 <= t.length) {
            boolean zero = true;
            for (int i = 0; i < 512; i++) { if (t[off + i] != 0) { zero = false; break; } }
            if (zero) break;
            String name = str(t, off, 100);
            String prefix = str(t, off + 345, 155);
            if (prefix.length() > 0) name = prefix + "/" + name;
            long size = octal(t, off + 124, 12);
            char type = (char) (t[off + 156] & 0xff);
            String link = str(t, off + 157, 100);
            long mode = octal(t, off + 100, 8);
            off += 512;
            name = clean(name);
            if (name.isEmpty() || name.startsWith("..") || name.indexOf("..") >= 0) {
                off += pad(size);
                continue;
            }
            File dest = new File(root, name);
            if (type == '5' || (size == 0 && name.endsWith("/"))) {
                dest.mkdirs();
            } else if (type == '2') {
                dest.getParentFile().mkdirs();
                dest.delete();
                try { android.system.Os.symlink(link, dest.getAbsolutePath()); } catch (Throwable e) {}
            } else if (type == '0' || type == 0 || type == '7') {
                dest.getParentFile().mkdirs();
                FileOutputStream fo = new FileOutputStream(dest);
                fo.write(t, off, (int) size);
                fo.close();
                if ((mode & 0111) != 0) {
                    try { android.system.Os.chmod(dest.getAbsolutePath(), 0755); } catch (Throwable e) {}
                }
            }
            off += pad(size);
        }
    }

    private static int pad(long size) { return (int) (((size + 511) / 512) * 512); }

    private static String clean(String n) {
        if (n.startsWith("./")) n = n.substring(2);
        return n.replace('\\', '/');
    }

    private static String str(byte[] b, int o, int len) {
        int end = o;
        while (end < o + len && b[end] != 0) end++;
        return new String(b, o, end - o);
    }

    private static long octal(byte[] b, int o, int len) {
        if ((b[o] & 0x80) != 0) { // GNU base-256
            long v = 0;
            for (int i = o + 1; i < o + len; i++) v = (v << 8) | (b[i] & 0xff);
            return v;
        }
        long v = 0;
        int i = o;
        while (i < o + len && b[i] == ' ') i++;
        for (; i < o + len; i++) {
            int c = b[i];
            if (c < '0' || c > '7') break;
            v = v * 8 + (c - '0');
        }
        return v;
    }
}