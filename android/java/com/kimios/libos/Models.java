package com.kimios.libos;

import android.content.Context;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.ByteArrayOutputStream;
import java.util.zip.GZIPInputStream;

/**
 * Prebundled 3D character catalog, shipped as assets/petmodels.tar.gz and
 * extracted into <files>/disk/pet/catalog on first run.
 *
 * The Marketplace "Avatars" tab installs from this catalog into
 * /disk/pet/models, and the Pet app picks which installed model is active.
 */
public final class Models {
    public static void ensure(Context ctx) {
        File root = new File(ctx.getFilesDir(), "disk/pet/catalog");
        File marker = new File(ctx.getFilesDir(), "disk/.petmodels.v1");
        if (marker.exists()) return;
        try {
            InputStream raw = ctx.getAssets().open("petmodels.tar.gz");
            GZIPInputStream gz = new GZIPInputStream(raw);
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            byte[] buf = new byte[65536];
            int r;
            while ((r = gz.read(buf)) > 0) bos.write(buf, 0, r);
            gz.close();
            root.mkdirs();
            extractTar(bos.toByteArray(), root);
            marker.getParentFile().mkdirs();
            marker.createNewFile();
            android.util.Log.i("KimiOS", "pet model catalog extracted");
        } catch (Throwable t) {
            android.util.Log.i("KimiOS", "pet model extract failed: " + t);
        }
    }

    private static void extractTar(byte[] t, File root) throws Exception {
        int off = 0;
        while (off + 512 <= t.length) {
            boolean zero = true;
            for (int i = 0; i < 512; i++) { if (t[off + i] != 0) { zero = false; break; } }
            if (zero) break;
            String name = str(t, off, 100);
            long size = octal(t, off + 124, 12);
            char type = (char) (t[off + 156] & 0xff);
            off += 512;
            name = clean(name);
            if (name.isEmpty() || name.indexOf("..") >= 0) break;
            if (type == '0' || type == 0) {
                File out = new File(root, name);
                File parent = out.getParentFile();
                if (parent != null) parent.mkdirs();
                FileOutputStream fos = new FileOutputStream(out);
                fos.write(t, off, (int) size);
                fos.close();
            }
            off += (int) ((size + 511) / 512 * 512);
        }
    }

    private static String str(byte[] t, int off, int len) {
        int end = off;
        while (end < off + len && t[end] != 0) end++;
        return new String(t, off, end - off);
    }

    private static long octal(byte[] t, int off, int len) {
        String s = str(t, off, len).trim();
        if (s.isEmpty()) return 0;
        try {
            return Long.parseLong(s, 8);
        } catch (NumberFormatException e) {
            return 0;
        }
    }

    private static String clean(String n) {
        StringBuilder b = new StringBuilder();
        for (int i = 0; i < n.length(); i++) {
            char c = n.charAt(i);
            if (c == '\\' || c == '/' || (c >= ' ' && c < 127) || c > 160) b.append(c);
        }
        return b.toString();
    }
}