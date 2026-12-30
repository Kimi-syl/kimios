package com.kimios.libos;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.location.Location;
import android.location.LocationManager;
import android.media.MediaPlayer;
import android.net.Uri;
import android.view.Surface;

/** JNI bridge to the native KimiOS library-OS (libkimios.so). */
public final class KimiBridge {
    static { System.loadLibrary("kimios"); }

    public static native void nativeInit(String filesDir);
    public static native void nativeSetSurface(Surface surface);
    public static native void nativeStart();
    public static native void nativeTouch(int x, int y, int down);
    public static native void nativeMove(int x, int y);
    public static native void nativePointers(int count, int x0, int y0, int x1, int y1);

    /** One character from a hardware keyboard (USB/BT or adb input text). */
    public static native void nativeKey(int unicode, int keycode);

    /** Run a Linux ELF guest natively (forked child on the Android kernel).
     *  Returns the guest exit code. Blocks; call from a background thread. */
    public static native int nativeRunElf(String exe, String sysroot,
                                          String[] argv, String[] envp);

    /** Run an Alpine sysroot binary via SYS_LINUX_RUN (shell node/python path). */
    public static native int nativeLinuxRun(String bin, String arg);

    /** Test hook: fetch+cache the kpkg repo from GitHub (1 = success). */
    public static native int nativeKpkgUpdate();

    /** Test hook: install a repo asset to a /disk path (1 = success). */
    public static native int nativeInstall(String name, String dest);

    /** Test hook: auto-import an Alpine package as a plugin (1 = success). */
    public static native int nativeImportAlpine(String pkg);

    /** Test hook: build the Marketplace store with a source filter + query;
     *  returns the row count (logs the first rows). */
    public static native long nativeStoreCount(int filter, String query);

    /** Test hook: run a store row by (name, src); returns captured length+1
     *  (0 = not found) and logs the captured output. */
    public static native long nativeStoreRun(String name, int src);

    /** Test hook: interactive PTY shell round-trip; returns captured bytes. */
    public static native long nativeTermTest();

    /** Test hook: exercise sysinfo/proclist/copy syscalls (logs real values). */
    public static native int nativeSysTest();

    /** Test hook: open an app by AppKind discriminant (0=Music..14=Monitor). */
    public static native int nativeOpenApp(int kind);

    /** Open {@code url} in the in-guest browser (intent extra "url"). */
    public static native int nativeOpenInBrowser(String url);

    /** Forward the Android back key to the guest, which decides what "back"
     *  means here: close the keyboard, walk the page or app history, go home. */
    public static native int nativeRequestBack();

    /** Is a Hub token refresh due? Pure state in the guest: no network, so a
     *  watchdog thread can poll it while the GUI thread keeps painting. */
    public static native int nativeRefreshPending();

    /** Run the due Hub token refresh. Blocks for the length of the POST, so
     *  call it from a worker thread, never from the GUI thread. */
    public static native int nativeRefreshToken();

    /** Test hook: drive the VRoid Hub OAuth callback capture with a synthetic
     *  kimios:// redirect (intent extra "oauthcap"). 1 = started. */
    public static native int nativeOAuthCapture();

    /** Test hook: start one cached-Hub model download (intent extra "vroiddl"). */
    public static native int nativeVroidDownload();

    /** Test hook (SYS_PLUGIN_API/RUN): id=null starts/queries the Plugin API
     *  server and returns its port; otherwise runs plugin id (background=1
     *  detaches). Returns the syscall result (ERROR = -1). */
    public static native long nativePluginTest(String id, int background);

    /** User-Agent for page fetches: a real mobile browser so sites send
     *  the narrow-screen layout they built for this width. */
    private static final String BROWSER_UA = "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36 KimiOS/1.0";

    /** User-Agent for machine endpoints (map tiles, feeds) that police their
     *  traffic by app name. OSM's tile servers answer 418 "Access blocked" to a
     *  browser-impersonating UA with no contact, and their policy asks for a
     *  descriptive one, so tiles get this instead of {@link #BROWSER_UA}. */
    private static final String APP_UA = "KimiOS/0.9 (+https://kimios.dev; mobile client)";

    // Host services for GUI-thread syscalls. Set by MainActivity on the Java
    // side so the static methods below never need a Context passed through C.
    private static volatile Context appContext;
    private static volatile Activity activity;
    private static volatile String pendingImportDir;
    public static final int REQ_IMPORT = 4700;

    public static void setContext(Context c) { appContext = c; }
    public static void setActivity(Activity a) { activity = a; }
    public static void clearActivity(Activity a) { if (activity == a) activity = null; }

    /** Called from C (SYS_FETCH_URL): GET url (HTTP/HTTPS) and write the body to
     *  the absolute sandbox path dest. Returns bytes written, or -1 on error. */
    public static long nativeFetchUrl(String url, String dest) {
        try {
            java.io.File f = new java.io.File(dest);
            java.io.File parent = f.getParentFile();
            if (parent != null) parent.mkdirs();
            java.net.HttpURLConnection c =
                    (java.net.HttpURLConnection) new java.net.URL(url).openConnection();
            c.setInstanceFollowRedirects(true);
            c.setConnectTimeout(30000);
            c.setReadTimeout(60000);
            c.setRequestProperty("User-Agent", "KimiOS-libos");
            int code = c.getResponseCode();
            if (code != 200) { c.disconnect(); return -1; }
            java.io.InputStream in = c.getInputStream();
            java.io.FileOutputStream out = new java.io.FileOutputStream(f);
            byte[] buf = new byte[8192];
            long total = 0; int n;
            while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); total += n; }
            out.close(); in.close(); c.disconnect();
            return total;
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "fetchUrl failed: " + e);
            return -1;
        }
    }

    /** GET url -> dest with Authorization: Bearer <bearer>. Returns bytes or -1. */
    public static long nativeFetchAuth(String url, String dest, String bearer) {
        try {
            java.io.File f = new java.io.File(dest);
            java.io.File parent = f.getParentFile();
            if (parent != null) parent.mkdirs();
            java.net.HttpURLConnection c = (java.net.HttpURLConnection) new java.net.URL(url).openConnection();
            c.setInstanceFollowRedirects(true);
            c.setConnectTimeout(15000);
            c.setReadTimeout(20000);
            c.setRequestProperty("User-Agent", "KimiOS-libos");
            if (bearer != null && bearer.length() > 0) c.setRequestProperty("Authorization", "Bearer " + bearer);
            int code = c.getResponseCode();
            if (code != 200) { c.disconnect(); return -1; }
            java.io.InputStream in = c.getInputStream();
            java.io.FileOutputStream out = new java.io.FileOutputStream(f);
            byte[] buf = new byte[8192]; long total = 0; int n;
            while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); total += n; }
            out.close(); in.close(); c.disconnect();
            return total;
        } catch (Exception e) { android.util.Log.e("KimiOS", "fetchAuth: " + e); return -1; }
    }

    /** GET url -> dest with one extra request header. Returns bytes or -1. */
    public static long nativeFetchHdr(String url, String dest, String name, String value) {
        try {
            java.io.File f = new java.io.File(dest);
            java.io.File parent = f.getParentFile();
            if (parent != null) parent.mkdirs();
            java.net.HttpURLConnection c = (java.net.HttpURLConnection) new java.net.URL(url).openConnection();
            c.setInstanceFollowRedirects(true);
            c.setConnectTimeout(15000);
            c.setReadTimeout(25000);
            c.setRequestProperty("User-Agent", "KimiOS-libos");
            if (name != null && name.length() > 0) c.setRequestProperty(name, value == null ? "" : value);
            int code = c.getResponseCode();
            if (code != 200) { c.disconnect(); return -1; }
            java.io.InputStream in = c.getInputStream();
            java.io.FileOutputStream out = new java.io.FileOutputStream(f);
            byte[] buf = new byte[8192]; long total = 0; int n;
            while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); total += n; }
            out.close(); in.close(); c.disconnect();
            return total;
        } catch (Exception e) { android.util.Log.e("KimiOS", "fetchHdr: " + e); return -1; }
    }

    /**
     * POST a body to url, writing the response to dest, plus one extra header.
     * Returns bytes written on 2xx, or -1. On a non-2xx status the response
     * body is still written so the caller can read the server's error JSON.
     */
    public static long nativeFetchPost(String url, String dest, String body,
                                       String contentType, String name, String value) {
        try {
            java.io.File f = new java.io.File(dest);
            java.io.File parent = f.getParentFile();
            if (parent != null) parent.mkdirs();
            java.net.HttpURLConnection c = (java.net.HttpURLConnection) new java.net.URL(url).openConnection();
            c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(15000);
            c.setReadTimeout(25000);
            c.setRequestMethod("POST");
            c.setDoOutput(true);
            c.setRequestProperty("User-Agent", "KimiOS-libos");
            c.setRequestProperty("Content-Type",
                    (contentType == null || contentType.length() == 0)
                            ? "application/x-www-form-urlencoded" : contentType);
            if (name != null && name.length() > 0) c.setRequestProperty(name, value == null ? "" : value);
            byte[] payload = (body == null ? "" : body).getBytes("UTF-8");
            c.setFixedLengthStreamingMode(payload.length);
            java.io.OutputStream os = c.getOutputStream();
            os.write(payload);
            os.close();
            int code = c.getResponseCode();
            java.io.InputStream in = (code >= 200 && code < 300) ? c.getInputStream() : c.getErrorStream();
            long total = 0;
            if (in != null) {
                java.io.FileOutputStream out = new java.io.FileOutputStream(f);
                byte[] buf = new byte[8192]; int n;
                while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); total += n; }
                out.close(); in.close();
            }
            c.disconnect();
            android.util.Log.d("KimiOS", "fetchPost " + code + " " + total + "B");
            return (code >= 200 && code < 300) ? total : -1;
        } catch (Exception e) { android.util.Log.e("KimiOS", "fetchPost: " + e); return -1; }
    }

    /**
     * General HTTP(S) request. Returns {status, bytes} for any HTTP response;
     * {-1,-1} only for transport/validation failure. Non-2xx bodies are written
     * to dest so the caller can read server error JSON. When responseHeaderFile
     * is set, status and all response headers (including Location) go there.
     * Redirect handling is per-connection; callers carrying a bearer token pass
     * follow=false so it never leaks to a CDN presigned URL.
     */
    public static long[] nativeFetchEx(String method, String url, String dest, String body,
                                       String[] headerNames, String[] headerValues,
                                       boolean follow, String responseHeaderFile) {
        long[] fail = new long[]{-1, -1};
        try {
            java.io.File f = new java.io.File(dest);
            java.io.File parent = f.getParentFile();
            if (parent != null) parent.mkdirs();
            java.net.HttpURLConnection c = (java.net.HttpURLConnection) new java.net.URL(url).openConnection();
            c.setInstanceFollowRedirects(follow);
            c.setConnectTimeout(15000);
            c.setReadTimeout(60000);
            c.setRequestMethod(method);
            c.setRequestProperty("User-Agent", BROWSER_UA);
            for (int i = 0; headerNames != null && i < headerNames.length; i++) {
                if (headerNames[i] != null && headerNames[i].length() > 0)
                    c.setRequestProperty(headerNames[i], headerValues[i] == null ? "" : headerValues[i]);
            }
            if ("POST".equals(method) && body != null) {
                byte[] payload = body.getBytes("UTF-8");
                c.setDoOutput(true);
                c.setFixedLengthStreamingMode(payload.length);
                java.io.OutputStream os = c.getOutputStream();
                os.write(payload); os.close();
            }
            int code = c.getResponseCode(); // non-2xx does not throw here
            java.io.InputStream in = (code >= 200 && code < 300) ? c.getInputStream() : c.getErrorStream();
            java.io.FileOutputStream out = new java.io.FileOutputStream(f); // truncate stale data
            byte[] buf = new byte[8192]; long total = 0; int n;
            if (in != null) while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); total += n; }
            out.close();
            if (in != null) in.close();
            if (responseHeaderFile != null && responseHeaderFile.length() > 0) {
                java.io.File hf = new java.io.File(responseHeaderFile);
                java.io.File hp = hf.getParentFile();
                if (hp != null) hp.mkdirs();
                StringBuilder sb = new StringBuilder();
                sb.append("STATUS ").append(code).append('\n');
                for (int i = 0; ; i++) {
                    String key = c.getHeaderFieldKey(i);
                    String val = c.getHeaderField(i);
                    if (key == null && val == null) break;
                    if (key == null) continue;
                    sb.append(key).append(": ").append(val == null ? "" : val).append('\n');
                }
                java.io.FileOutputStream ho = new java.io.FileOutputStream(hf);
                ho.write(sb.toString().getBytes("UTF-8")); ho.close();
            }
            c.disconnect();
            android.util.Log.d("KimiOS", "fetchEx " + method + " " + code + " " + total + "B");
            return new long[]{code, total};
        } catch (Exception e) { android.util.Log.e("KimiOS", "fetchEx: " + e); return fail; }
    }

    // ---- async download with real progress (for installers) ----
    /** How many downloads may be in flight at once. The browser fetches images
     *  through slots 0..FETCH_SLOTS-1 so a page with a dozen pictures does not
     *  serialise every round trip. Slot 0 is what every legacy caller uses. */
    static final int FETCH_SLOTS = 4;
    // One progress triple per slot, so two images downloading at the same time
    // cannot overwrite each other's counters. Atomic variants are used because
    // the download threads write them while the GUI thread polls them.
    private static final java.util.concurrent.atomic.AtomicLongArray dlDone =
        new java.util.concurrent.atomic.AtomicLongArray(FETCH_SLOTS);
    private static final java.util.concurrent.atomic.AtomicLongArray dlTotal =
        new java.util.concurrent.atomic.AtomicLongArray(FETCH_SLOTS);
    private static final java.util.concurrent.atomic.AtomicIntegerArray dlState =
        new java.util.concurrent.atomic.AtomicIntegerArray(FETCH_SLOTS); // 0 idle, 1 running, 2 done, 3 error

    /** Start a background HTTP(S) GET -> file, updating dlDone/dlTotal. */
    public static long nativeFetchAsync(String url, String dest) {
        return nativeFetchAsyncExSlot(url, dest, null, null, null, 0);
    }

    /** Same as {@link #nativeFetchAsync(String,String)} but sends `cookie` (a
     *  ready-to-use `a=1; b=2` header, or null) and, when `headerFile` is not
     *  null, writes every response header of every hop to it so the guest can
     *  keep a cookie jar. Redirects are followed by hand because
     *  HttpURLConnection hides the 302's Set-Cookie otherwise. */
    public static long nativeFetchAsyncEx(final String url, final String dest,
                                          final String cookie, final String headerFile) {
        return nativeFetchAsyncExSlot(url, dest, cookie, headerFile, null, 0);
    }

    /** Same as {@link #nativeFetchAsyncEx} but in download slot `slot`
     *  (0..FETCH_SLOTS-1). Each slot keeps its own destination file and its own
     *  progress triple, so several requests can run concurrently.
     *
     *  `requestHeaderFile` is an optional guest file holding up to eight
     *  `Name: value` lines. It is read once, before connecting, and only the
     *  browser's whitelist of request headers is forwarded - on the first hop
     *  only, because a redirect target must not receive the bearer token. A
     *  missing or empty file means "no extra request headers". */
    public static long nativeFetchAsyncExSlot(final String url, final String dest,
                                              final String cookie, final String headerFile,
                                              final String requestHeaderFile,
                                              final int slot) {
        return startFetch(url, dest, null, null, cookie, headerFile, requestHeaderFile, slot);
    }

    /** Asynchronous POST: `body` (UTF-8 text) goes out on the first hop and the
     *  response streams to `dest`, with the same slot/progress semantics as the
     *  GET variants so the guest polls one download slot either way. */
    public static long nativeFetchPostAsyncSlot(final String url, final String dest,
                                                final String body, final String contentType,
                                                final String cookie, final String headerFile,
                                                final String requestHeaderFile,
                                                final int slot) {
        return startFetch(url, dest, body, contentType, cookie, headerFile, requestHeaderFile, slot);
    }

    private static long startFetch(final String url, final String dest, final String body,
                                   final String contentType, final String cookie,
                                   final String headerFile, final String requestHeaderFile,
                                   final int slot) {
        if (slot < 0 || slot >= FETCH_SLOTS) return -1;
        dlDone.set(slot, 0);
        dlTotal.set(slot, 0);
        dlState.set(slot, 1);
        final String u = url, d = dest, b = body, ct = contentType;
        new Thread(new Runnable() {
            @Override public void run() {
                java.io.FileWriter hw = null;
                try {
                    java.io.File f = new java.io.File(d);
                    java.io.File parent = f.getParentFile();
                    if (parent != null) parent.mkdirs();
                    if (headerFile != null) {
                        try { hw = new java.io.FileWriter(headerFile, false); }
                        catch (Throwable ignored) { hw = null; }
                    }
                    // Request headers are read once, before connect(), and only
                    // the whitelist survives; they are applied on hop 0 only.
                    final java.util.LinkedHashMap<String, String> extra =
                        readRequestHeaders(requestHeaderFile);
                    // Tickets the server hands us along the chain, in order.
                    java.util.LinkedHashMap<String, String> jar =
                        new java.util.LinkedHashMap<String, String>();
                    if (cookie != null) {
                        for (String part : cookie.split(";")) {
                            int eq = part.indexOf('=');
                            if (eq > 0) jar.put(part.substring(0, eq).trim(), part.substring(eq + 1).trim());
                        }
                    }
                    String cur = u;
                    int code = 0;
                    java.net.HttpURLConnection c = null;
                    for (int hop = 0; hop < 6; hop++) {
                        c = (java.net.HttpURLConnection) new java.net.URL(cur).openConnection();
                        c.setInstanceFollowRedirects(false);
                        c.setConnectTimeout(30000);
                        c.setReadTimeout(60000);
                        boolean tiles = cur.contains("openstreetmap.org");
                        c.setRequestProperty("User-Agent", tiles ? APP_UA : BROWSER_UA);
                        if (tiles) c.setRequestProperty("Referer", "https://kimios.dev/");
                        StringBuilder ck = new StringBuilder();
                        for (java.util.Map.Entry<String, String> e : jar.entrySet()) {
                            if (ck.length() > 0) ck.append("; ");
                            ck.append(e.getKey()).append('=').append(e.getValue());
                        }
                        if (ck.length() > 0) c.setRequestProperty("Cookie", ck.toString());
                        // Whitelisted request headers only on the first hop: a
                        // redirect target must never receive the bearer token.
                        if (hop == 0 && extra != null) {
                            for (java.util.Map.Entry<String, String> e : extra.entrySet())
                                c.setRequestProperty(e.getKey(), e.getValue());
                        }
                        if (hop == 0 && b != null) {
                            byte[] bytes = b.getBytes("UTF-8");
                            c.setDoOutput(true);
                            c.setRequestMethod("POST");
                            c.setRequestProperty("Content-Type",
                                ct != null ? ct : "application/x-www-form-urlencoded");
                            c.setFixedLengthStreamingMode(bytes.length);
                            java.io.OutputStream os = c.getOutputStream();
                            try { os.write(bytes); os.flush(); }
                            finally { try { os.close(); } catch (Throwable ignored) { } }
                        }
                        code = c.getResponseCode();
                        // Absorb this hop's cookies before deciding what to do.
                        java.util.List<String> sc = c.getHeaderFields().get("Set-Cookie");
                        if (sc != null) for (String v : sc) {
                            int semi = v.indexOf(';');
                            String pair = semi >= 0 ? v.substring(0, semi) : v;
                            int eq = pair.indexOf('=');
                            if (eq > 0) {
                                String cn = pair.substring(0, eq).trim();
                                String cv = pair.substring(eq + 1).trim();
                                if (cv.length() == 0) jar.remove(cn);
                                else jar.put(cn, cv);
                            }
                        }
                        if (hw != null) {
                            hw.write("STATUS " + code + "\n");
                            hw.write("X-Kimi-Hop " + hop + " " + cur + "\n");
                            for (java.util.Map.Entry<String, java.util.List<String>> e
                                 : c.getHeaderFields().entrySet()) {
                                if (e.getKey() == null) continue;
                                for (String v : e.getValue())
                                    hw.write(e.getKey() + ": " + v + "\n");
                            }
                            hw.flush();
                        }
                        String loc = c.getHeaderField("Location");
                        if (code >= 300 && code < 400 && loc != null && hop < 5) {
                            java.net.URL base = new java.net.URL(cur);
                            cur = new java.net.URL(base, loc).toString();
                            c.disconnect();
                            continue;
                        }
                        break;
                    }
                    if (hw != null) { hw.close(); hw = null; }
                    if (c == null) throw new java.io.IOException("no response");
                    if (code < 200 || code >= 300) {
                        // Report the status back through dlTotal (negative) so the
                        // guest can say "HTTP 404 not found" instead of guessing.
                        dlTotal.set(slot, -code);
                        android.util.Log.i("KimiOS", "asyncFetch[" + u + "] HTTP " + code);
                        dlState.set(slot, 3);
                        c.disconnect();
                        return;
                    }
                    long total = c.getContentLengthLong();
                    dlTotal.set(slot, total > 0 ? total : 0);
                    java.io.InputStream in = c.getInputStream();
                    java.io.FileOutputStream out = new java.io.FileOutputStream(f);
                    byte[] buf = new byte[65536];
                    int n; long tot = 0;
                    while ((n = in.read(buf)) > 0) { out.write(buf, 0, n); tot += n; dlDone.set(slot, tot); }
                    out.close(); in.close(); c.disconnect();
                    dlState.set(slot, 2);
                } catch (Throwable e) {
                    android.util.Log.e("KimiOS", "asyncFetch[" + u + "]: " + e);
                    dlState.set(slot, 3);
                } finally {
                    try { if (hw != null) hw.close(); } catch (Throwable ignored) { }
                }
            }
        }, "kimi-dl-" + slot).start();
        return 0;
    }

    /** Request headers the guest may ask us to forward. Everything else in the
     *  request-header file is dropped silently: Cookie, Host, Content-Length and
     *  Connection belong to the transport and must never come from a page. */
    private static final String[] REQ_HDR_OK = {
        "accept", "accept-language", "authorization", "x-requested-with", "cache-control"
    };

    /** Read up to eight `Name: value` lines from a guest file; a missing or
     *  empty file yields null. Names are matched case-insensitively against
     *  {@link #REQ_HDR_OK}; unknown names, bad lines and over-long values are
     *  dropped. Content-Type is deliberately excluded - the POST path already
     *  sets it and duplicating it would send two values. */
    private static java.util.LinkedHashMap<String, String> readRequestHeaders(String path) {
        if (path == null || path.length() == 0) return null;
        java.util.LinkedHashMap<String, String> out =
            new java.util.LinkedHashMap<String, String>();
        java.io.BufferedReader r = null;
        try {
            r = new java.io.BufferedReader(new java.io.FileReader(path));
            String line;
            int count = 0;
            while ((line = r.readLine()) != null && count < 8) {
                int colon = line.indexOf(':');
                if (colon <= 0) continue;
                String name = line.substring(0, colon).trim();
                String value = line.substring(colon + 1).trim();
                if (name.length() == 0 || name.length() > 32) continue;
                if (value.length() > 256) value = value.substring(0, 256);
                String lower = name.toLowerCase(java.util.Locale.US);
                boolean allowed = false;
                for (int i = 0; i < REQ_HDR_OK.length; i++)
                    if (REQ_HDR_OK[i].equals(lower)) allowed = true;
                if (!allowed) continue;
                if (out.containsKey(lower)) continue;
                out.put(lower, value);
                count++;
            }
        } catch (Throwable ignored) {
        } finally {
            try { if (r != null) r.close(); } catch (Throwable ignored) { }
        }
        return out.isEmpty() ? null : out;
    }

    /** [done, total, state] for download slot 0 (legacy callers). */
    public static long[] fetchProgress() {
        return nativeFetchProgressSlot(0);
    }

    /** [done, total, state] for download slot `slot`. */
    public static long[] nativeFetchProgressSlot(int slot) {
        if (slot < 0 || slot >= FETCH_SLOTS) return new long[] { 0, 0, 0 };
        return new long[] { dlDone.get(slot), dlTotal.get(slot), dlState.get(slot) };
    }

    /** Called from C (SYS_LOCAL_TIME): local device time as
     *  [epoch_s, year, month(1-12), day, hour, minute, second,
     *   weekday(0=Sunday..6), tz_offset_minutes]. */
    public static long[] nativeLocalTime() {
        long now = System.currentTimeMillis();
        java.util.Calendar c = java.util.Calendar.getInstance();
        c.setTimeInMillis(now);
        int offMs = c.get(java.util.Calendar.ZONE_OFFSET) + c.get(java.util.Calendar.DST_OFFSET);
        return new long[] {
                now / 1000,
                c.get(java.util.Calendar.YEAR),
                c.get(java.util.Calendar.MONTH) + 1,
                c.get(java.util.Calendar.DAY_OF_MONTH),
                c.get(java.util.Calendar.HOUR_OF_DAY),
                c.get(java.util.Calendar.MINUTE),
                c.get(java.util.Calendar.SECOND),
                c.get(java.util.Calendar.DAY_OF_WEEK) - 1,
                offMs / 60000
        };
    }

    private static final long FIX_FRESH_MS = 30 * 60 * 1000;   // last-known freshness
    private static final long CACHE_REUSE_MS = 5 * 60 * 1000;  // skip slow path if cache fresh
    private static final long IP_RETRY_MS = 60 * 1000;         // backoff after IP-geo failure
    private static volatile long[] cachedFix;
    private static volatile long cachedFixAt;
    private static volatile long ipFailAt;

    private static long[] fixFromLocation(Location l) {
        long[] r = new long[] {
                Double.doubleToRawLongBits(l.getLatitude()),
                Double.doubleToRawLongBits(l.getLongitude()),
                (long) l.getAccuracy(), 1};
        cachedFix = r;
        cachedFixAt = System.currentTimeMillis();
        return r.clone();
    }

    /** HTTPS GET + JSON parse of an IP-geolocation endpoint. Returns
     *  [lat_bits, lon_bits, 0 (IP accuracy), 1] or null. No permission needed. */
    private static long[] ipGeoFix(String endpoint, int timeoutMs) {
        java.net.HttpURLConnection c = null;
        try {
            c = (java.net.HttpURLConnection) new java.net.URL(endpoint).openConnection();
            c.setInstanceFollowRedirects(true);
            c.setConnectTimeout(timeoutMs);
            c.setReadTimeout(timeoutMs);
            c.setRequestProperty("User-Agent", "KimiOS-libos");
            if (c.getResponseCode() != 200) return null;
            java.io.InputStream in = c.getInputStream();
            java.io.ByteArrayOutputStream bos = new java.io.ByteArrayOutputStream();
            byte[] buf = new byte[4096];
            int n; long total = 0;
            while ((n = in.read(buf)) > 0 && total < 65536) { bos.write(buf, 0, n); total += n; }
            in.close();
            org.json.JSONObject j = new org.json.JSONObject(bos.toString("UTF-8"));
            if (!j.optBoolean("success", true)) return null;   // ipwho.is failure payload
            if (j.optBoolean("error", false)) return null;     // ipapi.co failure payload
            if (!j.has("latitude") || !j.has("longitude")) return null;
            double lat = j.getDouble("latitude"), lon = j.getDouble("longitude");
            if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return null;
            long[] r = new long[] {
                    Double.doubleToRawLongBits(lat), Double.doubleToRawLongBits(lon), 0, 1};
            cachedFix = r;
            cachedFixAt = System.currentTimeMillis();
            android.util.Log.i("KimiOS", "location via IP geo (" + endpoint + ")");
            return r.clone();
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "ip geo " + endpoint + " failed: " + e);
            return null;
        } finally {
            if (c != null) c.disconnect();
        }
    }

    // Location is polled by both Maps and Weather. Never wait for a provider
    // on the render thread. Request access when a location app is first opened.
    private static final java.util.concurrent.atomic.AtomicBoolean locating =
            new java.util.concurrent.atomic.AtomicBoolean();
    private static volatile long retryLocationAt;
    private static final long[] NO_LOCATION = {0,0,0,0};
    public static long[] nativeLocation() {
        Context ctx=appContext;
        if (ctx==null) return NO_LOCATION;
        long now=System.currentTimeMillis();
        if (ctx.checkSelfPermission(android.Manifest.permission.ACCESS_COARSE_LOCATION)
                != PackageManager.PERMISSION_GRANTED &&
                ctx.checkSelfPermission(android.Manifest.permission.ACCESS_FINE_LOCATION)
                != PackageManager.PERMISSION_GRANTED) {
            final Activity current=activity;
            if (current instanceof MainActivity && now>=retryLocationAt) {
                retryLocationAt=now+3000;
                current.runOnUiThread(new Runnable() {
                    @Override public void run() {
                        ((MainActivity)current).requestLocationPermissions();
                    }
                });
            }
            return NO_LOCATION;
        }
        long[] latest=cachedFix;
        if ((latest==null || now-cachedFixAt>=CACHE_REUSE_MS) && now>=retryLocationAt
                && locating.compareAndSet(false,true)) {
            new Thread(new Runnable() {
                @Override public void run() {
                    try {
                        resolveLocation();
                    } finally {
                        retryLocationAt=System.currentTimeMillis()+15000;
                        locating.set(false);
                    }
                }
            }, "kimi-location").start();
        }
        return latest==null ? NO_LOCATION : latest.clone();
    }

    private static long[] resolveLocation() {
        final long[] none = new long[] {0, 0, 0, 0};
        Context ctx = appContext;
        if (ctx == null) return cachedFix != null ? cachedFix.clone() : none;
        Location best = null;
        try {
            boolean permitted =
                    ctx.checkSelfPermission(android.Manifest.permission.ACCESS_FINE_LOCATION)
                            == PackageManager.PERMISSION_GRANTED
                    || ctx.checkSelfPermission(android.Manifest.permission.ACCESS_COARSE_LOCATION)
                            == PackageManager.PERMISSION_GRANTED;
            LocationManager lm = permitted
                    ? (LocationManager) ctx.getSystemService(Context.LOCATION_SERVICE) : null;
            if (lm != null) {
                String[] providers = {LocationManager.GPS_PROVIDER, LocationManager.NETWORK_PROVIDER,
                        LocationManager.PASSIVE_PROVIDER};
                for (String p : providers) {
                    try {
                        Location l = lm.getLastKnownLocation(p);
                        if (l != null && (best == null || l.getTime() > best.getTime())) best = l;
                    } catch (Exception ignored) {}
                }
                if (best != null && System.currentTimeMillis() - best.getTime() <= FIX_FRESH_MS)
                    return fixFromLocation(best);
            }
            long[] cache = cachedFix;
            if (cache != null && System.currentTimeMillis() - cachedFixAt <= CACHE_REUSE_MS)
                return cache.clone();
            if (lm != null) {
                final java.util.concurrent.CountDownLatch latch =
                        new java.util.concurrent.CountDownLatch(1);
                final java.util.concurrent.atomic.AtomicReference<Location> got =
                        new java.util.concurrent.atomic.AtomicReference<Location>();
                android.location.LocationListener listener = new android.location.LocationListener() {
                    @Override public void onLocationChanged(Location loc) {
                        if (loc != null && got.compareAndSet(null, loc)) latch.countDown();
                    }
                    @Override public void onStatusChanged(String p, int s, android.os.Bundle e) {}
                    @Override public void onProviderEnabled(String p) {}
                    @Override public void onProviderDisabled(String p) {}
                };
                boolean registered = false;
                for (String p : new String[]{LocationManager.GPS_PROVIDER,
                        LocationManager.NETWORK_PROVIDER}) {
                    try {
                        if (lm.isProviderEnabled(p)) {
                            lm.requestLocationUpdates(p, 0L, 0f, listener, android.os.Looper.getMainLooper());
                            registered = true;
                        }
                    } catch (Exception ignored) {}
                }
                if (registered) {
                    try {
                        latch.await(8, java.util.concurrent.TimeUnit.SECONDS);
                    } catch (InterruptedException ie) {
                        Thread.currentThread().interrupt();
                    } finally {
                        try { lm.removeUpdates(listener); } catch (Exception ignored) {}
                    }
                }
                Location active = got.get();
                if (active != null) return fixFromLocation(active);
            }
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "location failed: " + e);
        }
        if (System.currentTimeMillis() - ipFailAt > IP_RETRY_MS) {
            long[] ip = ipGeoFix("https://ipwho.is/", 5000);
            if (ip == null) ip = ipGeoFix("https://ipapi.co/json/", 4000);
            if (ip != null) return ip;
            ipFailAt = System.currentTimeMillis();
        }
        if (best != null) return fixFromLocation(best);
        return cachedFix != null ? cachedFix.clone() : none;
    }

    /** Called from C (SYS_OPEN_URL): open url in a real WebView (WebActivity).
     *  Returns 0 on launch, -1 on error. */
    public static long nativeOpenUrl(String url) {
        Context ctx = appContext;
        if (ctx == null || url == null || url.isEmpty()) return -1;
        try {
            Intent i = new Intent(ctx, WebActivity.class);
            i.putExtra("url", url);
            i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            ctx.startActivity(i);
            return 0;
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "openUrl failed: " + e);
            return -1;
        }
    }

    // musl reads resolv.conf. Follow Android's current network instead of
    // pinning a public DNS server or carrying an old network across a switch.
    private static boolean watchingNetwork;
    public static synchronized void watchGuestNetwork(Context context) {
        if (watchingNetwork) return;
        final java.io.File root = new java.io.File(context.getFilesDir(), "disk/alpine/root/etc");
        android.net.ConnectivityManager cm = (android.net.ConnectivityManager)
                context.getSystemService(Context.CONNECTIVITY_SERVICE);
        if (cm == null) return;
        try {
            cm.registerDefaultNetworkCallback(new android.net.ConnectivityManager.NetworkCallback() {
                private android.net.Network active;
                @Override public void onLinkPropertiesChanged(android.net.Network network, android.net.LinkProperties props) {
                    active = network;
                    StringBuilder text = new StringBuilder();
                    // Do not substitute plaintext resolvers on a private DNS network.
                    if (android.os.Build.VERSION.SDK_INT < 28 || !props.isPrivateDnsActive()) {
                        for (java.net.InetAddress address : props.getDnsServers()) {
                            text.append("nameserver ").append(address.getHostAddress()).append('\n');
                        }
                    }
                    write(text.toString());
                }
                @Override public void onLost(android.net.Network network) {
                    if (network.equals(active)) { active = null; write(""); }
                }
                private void write(String data) {
                    try {
                        root.mkdirs();
                        java.nio.file.Path temp = java.nio.file.Files.createTempFile(root.toPath(), ".dns", ".tmp");
                        try {
                            java.nio.file.Files.write(temp, data.getBytes("UTF-8"));
                            java.nio.file.Files.move(temp, root.toPath().resolve("resolv.conf"),
                                    java.nio.file.StandardCopyOption.ATOMIC_MOVE, java.nio.file.StandardCopyOption.REPLACE_EXISTING);
                        } finally { java.nio.file.Files.deleteIfExists(temp); }
                    } catch (Exception e) { android.util.Log.w("KimiOS", "Guest DNS not updated", e); }
                }
            });
            watchingNetwork = true;
        } catch (RuntimeException e) { android.util.Log.w("KimiOS", "Guest networking unavailable", e); }
    }

    public static long themePicker(int action) { return ThemePicker.request(activity, action); }

    public static long guestTools(int action) {
        if (action == 0) return GuestTools.status();
        if (action == 2) return GuestTools.stop();
        String cpu = System.getProperty("os.arch", "");
        String abi = cpu.equals("aarch64") || cpu.equals("arm64") ? "aarch64"
                : cpu.equals("x86_64") || cpu.equals("amd64") ? "x86_64" : null;
        if (abi == null) return 104;
        Context ctx = appContext;
        if (ctx == null) return 102;
        try {
            return GuestTools.start(new java.io.File(ctx.getFilesDir(), "disk"),
                    ctx.getAssets().open("guest-" + abi + ".list"));
        } catch (java.io.IOException e) {
            return 102;
        }
    }

    /** Reports only the active transport. The device owns pairing, network
     *  selection and credentials. No location or nearby-device access needed. */
    public static long nativeConnections(int action) {
        try {
            Context ctx = appContext;
            if (ctx == null) return -1;
            if (action == 0) {
                android.net.ConnectivityManager cm = (android.net.ConnectivityManager)
                        ctx.getSystemService(Context.CONNECTIVITY_SERVICE);
                if (cm == null || android.os.Build.VERSION.SDK_INT < 23) return -1;
                android.net.NetworkCapabilities caps = cm.getNetworkCapabilities(cm.getActiveNetwork());
                return caps != null && caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI)
                        ? 1 : 0;
            }
            if (action != 1 && action != 2) return -1;
            Activity a = activity;
            if (a == null) return -1;
            a.startActivity(new Intent(action == 1
                    ? android.provider.Settings.ACTION_WIFI_SETTINGS
                    : android.provider.Settings.ACTION_BLUETOOTH_SETTINGS));
            return 1;
        } catch (RuntimeException unavailable) {
            return -1;
        }
    }

    /** Called from C (SYS_SET_WINDOW_BRIGHTNESS=69): apply 0..100 to the current
     *  window (not the system setting, so no WRITE_SETTINGS permission). The
     *  value maps to screenBrightness 0.01..1.0. 101 restores system control.
     *  Returns 1 when the window accepted the change, 0 otherwise. Idempotent. */
    public static long nativeSetWindowBrightness(int percent) {
        Activity a = activity;
        if (a == null) return 0;
        final Activity act = a;
        final int p = Math.max(0, Math.min(100, percent));
        final float v = percent == 101
                ? android.view.WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
                : Math.max(0.01f, p / 100.0f);
        final java.util.concurrent.CountDownLatch done = new java.util.concurrent.CountDownLatch(1);
        final boolean[] ok = new boolean[1];
        act.runOnUiThread(new Runnable() {
            @Override public void run() {
                try {
                    android.view.Window w = act.getWindow();
                    android.view.WindowManager.LayoutParams lp = w.getAttributes();
                    lp.screenBrightness = v;
                    w.setAttributes(lp);
                    ok[0] = true;
                } catch (Throwable t) {
                    ok[0] = false;
                }
                done.countDown();
            }
        });
        try {
            done.await(300, java.util.concurrent.TimeUnit.MILLISECONDS);
        } catch (InterruptedException ie) {
            Thread.currentThread().interrupt();
            return 0;
        }
        return ok[0] ? 1 : 0;
    }

    // ---- SYS_WEB=48: embedded offscreen browser (KimiWeb). Called from C on
    // the GUI pthread; every WebView operation hops to the main looper. ----

    /** Sub-op 0: create/resize the offscreen WebView (device px). 0 ok. */
    public static long nativeWebInit(int w, int h) {
        Context ctx = activity != null ? activity : appContext;
        return KimiWeb.init(ctx, w, h);
    }

    /** Sub-op 1: direct ByteBuffer holding RGBA pixels (C: GetDirectBufferAddress). */
    public static java.nio.ByteBuffer nativeWebBuf() { return KimiWeb.buf(); }

    /** Sub-op 2: pull-render; returns seqlock sequence (even = stable frame). */
    public static long nativeWebRender(boolean force) { return KimiWeb.render(force); }

    /** Sub-op 3: touch; action 0=down, 1=up, 2=move, 3=cancel. 0 ok. */
    public static long nativeWebTouch(int x, int y, int action) { return KimiWeb.touch(x, y, action); }

    /** Sub-op 4: navigate. 0 ok. */
    public static long nativeWebLoad(String url) { return KimiWeb.load(url); }

    /** Sub-op 5. 0 ok. */
    public static long nativeWebBack() { return KimiWeb.back(); }

    /** Sub-op 6. 0 ok. */
    public static long nativeWebForward() { return KimiWeb.forward(); }

    /** Sub-op 7. 0 ok. */
    public static long nativeWebReload() { return KimiWeb.reload(); }

    /** Sub-op 8: cached current URL (never null). */
    public static String nativeWebUrl() { return KimiWeb.url(); }

    /** Sub-op 9: cached page title (never null). */
    public static String nativeWebTitle() { return KimiWeb.title(); }

    /** Instant UI-element snapshot from the accessibility service (SYS_UI_READ). */
    public static String uiSnapshot() { return KimiA11yService.snapshot(); }

    /** Sub-op 10: 0/1 from volatile cache. */
    public static long nativeWebCanGoBack() { return KimiWeb.canGoBack(); }

    /** Sub-op 11: 0/1 from volatile cache. */
    public static long nativeWebCanGoForward() { return KimiWeb.canGoForward(); }

    /** Sub-op 12: resize viewport; reallocates bitmap + pixel buffer. 0 ok. */
    public static long nativeWebViewport(int w, int h) { return KimiWeb.viewport(w, h); }

    /** Sub-op 13: pause JS timers etc. 0 ok. */
    public static long nativeWebPause() { return KimiWeb.pause(); }

    /** Sub-op 14. 0 ok. */
    public static long nativeWebResume() { return KimiWeb.resume(); }

    private static final Object AUDIO_LOCK = new Object();
    private static MediaPlayer player;

    /** Called from C (SYS_AUDIO): cmd 0=play(path), 1=pause, 2=stop/release,
     *  3=resume. Returns 0 ok, -1 error. */
    public static long nativeAudio(String path, int cmd) {
        synchronized (AUDIO_LOCK) {
            try {
                switch (cmd) {
                    case 0: {
                        if (path == null) return -1;
                        releasePlayerLocked();
                        MediaPlayer mp = new MediaPlayer();
                        mp.setOnErrorListener(new MediaPlayer.OnErrorListener() {
                            @Override public boolean onError(MediaPlayer m, int what, int extra) {
                                android.util.Log.e("KimiOS", "audio error " + what + "/" + extra);
                                synchronized (AUDIO_LOCK) {
                                    if (player == m) player = null;
                                    try { m.release(); } catch (Exception ignored) {}
                                }
                                return true;
                            }
                        });
                        mp.setDataSource(path);
                        mp.prepare();
                        mp.start();
                        player = mp;
                        return 0;
                    }
                    case 1:
                        if (player == null) return -1;
                        if (player.isPlaying()) player.pause();
                        return 0;
                    case 2:
                        releasePlayerLocked();
                        return 0;
                    case 3:
                        if (player == null) return -1;
                        if (!player.isPlaying()) player.start();
                        return 0;
                    default:
                        return -1;
                }
            } catch (Exception e) {
                android.util.Log.e("KimiOS", "audio cmd " + cmd + " failed: " + e);
                releasePlayerLocked();
                return -1;
            }
        }
    }

    private static void releasePlayerLocked() {
        if (player != null) {
            try { player.stop(); } catch (Exception ignored) {}
            try { player.release(); } catch (Exception ignored) {}
            player = null;
        }
    }

    /** Called from C (SYS_AUDIO cmd 4): [position_ms, duration_ms, is_playing]. */
    public static long[] nativeAudioQuery() {
        synchronized (AUDIO_LOCK) {
            long pos = 0, dur = 0, playing = 0;
            if (player != null) {
                try { pos = player.getCurrentPosition(); } catch (Exception ignored) {}
                try { dur = player.getDuration(); } catch (Exception ignored) {}
                try { playing = player.isPlaying() ? 1 : 0; } catch (Exception ignored) {}
            }
            return new long[] {pos, dur, playing};
        }
    }

    /** Called from C (SYS_IMPORT_FILE): launch the SAF picker; the picked file
     *  is copied async into absDir by handleImportResult. Returns 0 if launched. */
    public static long nativeImportFile(String absDir) {
        final Activity a = activity;
        if (a == null || absDir == null) return -1;
        try {
            new java.io.File(absDir).mkdirs();
            final Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            i.addCategory(Intent.CATEGORY_OPENABLE);
            i.setType("*/*");
            if (i.resolveActivity(a.getPackageManager()) == null) return -1;
            pendingImportDir = absDir;
            a.runOnUiThread(new Runnable() {
                @Override public void run() {
                    try {
                        a.startActivityForResult(i, REQ_IMPORT);
                    } catch (Exception e) {
                        pendingImportDir = null;
                        android.util.Log.e("KimiOS", "import picker failed: " + e);
                    }
                }
            });
            return 0;
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "importFile failed: " + e);
            return -1;
        }
    }

    /** MainActivity.onActivityResult hook: copy the picked Uri into the pending
     *  /disk dir on a background thread (userland refreshes the listing later). */
    public static void handleImportResult(int resultCode, Intent data) {
        final String dir = pendingImportDir;
        pendingImportDir = null;
        if (resultCode != Activity.RESULT_OK || data == null || data.getData() == null || dir == null)
            return;
        final Uri uri = data.getData();
        final Context ctx = appContext;
        if (ctx == null) return;
        new Thread(new Runnable() {
            @Override public void run() {
                try {
                    String name = null;
                    android.database.Cursor c =
                            ctx.getContentResolver().query(uri, null, null, null, null);
                    if (c != null) {
                        try {
                            int idx = c.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME);
                            if (idx >= 0 && c.moveToFirst()) name = c.getString(idx);
                        } finally { c.close(); }
                    }
                    if (name == null || name.isEmpty()) name = "imported-" + System.currentTimeMillis();
                    name = name.replace('/', '_');
                    java.io.File dirF = new java.io.File(dir);
                    dirF.mkdirs();
                    java.io.File out = new java.io.File(dirF, name);
                    java.io.InputStream in = ctx.getContentResolver().openInputStream(uri);
                    if (in == null) return;
                    java.io.FileOutputStream os = new java.io.FileOutputStream(out);
                    byte[] buf = new byte[8192]; int n;
                    while ((n = in.read(buf)) > 0) os.write(buf, 0, n);
                    os.close(); in.close();
                    android.util.Log.i("KimiOS", "imported " + out.getAbsolutePath());
                } catch (Exception e) {
                    android.util.Log.e("KimiOS", "import copy failed: " + e);
                }
            }
        }, "kimi-import").start();
    }

    // ---- SYS_SYSINFO=49 / SYS_PROCLIST=50: real host stats from /proc +
    // Android APIs. Called from C on the GUI pthread via cached method IDs. ----

    private static volatile String diskRoot;
    /** Set from C nativeInit: absolute sandbox disk root (<filesDir>/disk). */
    public static void setDiskRoot(String root) { diskRoot = root; }
    static String getDiskRoot() { return diskRoot; }

    // ---- SYS_PLUGIN_API=53 / SYS_PLUGIN_RUN=54: Plugin API server + manifest
    // parsing. Called from C on the GUI pthread via cached method IDs. ----

    /** Called from C (SYS_PLUGIN_API a0=0): lazily start the localhost Plugin
     *  API server (127.0.0.1, ephemeral port). Returns the port, -1 on error. */
    public static long nativePluginApi() {
        return KimiApiServer.start();
    }

    /** Called from C (SYS_PLUGIN_API a0=1): drain pending plugin notifications
     *  as flat NUL-terminated UTF-8 strings (title\0body\0 pairs). */
    public static byte[] nativePluginNotifications() {
        return KimiApiServer.drainNotifications();
    }

    /** Called from C (SYS_PLUGIN_RUN): parse plugins/<id>/plugin.json into
     *  String[]{runtime, entry, argsJoined} (args tokenized by spaces later in
     *  C). Null when the manifest is missing/invalid. */
    public static String[] nativePluginManifest(String id) {
        String root = diskRoot;
        if (root == null || id == null || id.isEmpty()) return null;
        if (id.contains("..") || id.indexOf('/') >= 0 || id.indexOf('\\') >= 0) return null;
        try {
            java.io.File f = new java.io.File(root + "/plugins/" + id + "/plugin.json");
            if (!f.isFile() || f.length() > 65536) return null;
            java.io.FileInputStream in = new java.io.FileInputStream(f);
            java.io.ByteArrayOutputStream bos = new java.io.ByteArrayOutputStream();
            try {
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) > 0) bos.write(buf, 0, n);
            } finally { in.close(); }
            org.json.JSONObject j = new org.json.JSONObject(bos.toString("UTF-8"));
            String entry = j.optString("entry", "");
            if (entry.isEmpty()) return null;
            StringBuilder sb = new StringBuilder();
            org.json.JSONArray args = j.optJSONArray("args");
            if (args != null) {
                for (int i = 0; i < args.length(); i++) {
                    if (i > 0) sb.append(' ');
                    sb.append(args.optString(i, ""));
                }
            }
            return new String[] {j.optString("runtime", "native"), entry, sb.toString()};
        } catch (Exception e) {
            android.util.Log.e("KimiOS", "pluginManifest failed: " + e);
            return null;
        }
    }

    private static String firstLine(String path) {
        try (java.io.BufferedReader r = new java.io.BufferedReader(new java.io.FileReader(path))) {
            return r.readLine();
        } catch (Exception e) {
            return null;
        }
    }

    private static long parseKb(String line) {
        String[] t = line.trim().split("\\s+");
        try { return t.length >= 2 ? Long.parseLong(t[1]) : 0; }
        catch (NumberFormatException e) { return 0; }
    }

    private static long cpuPrevTotal = -1, cpuPrevIdle;

    /** [total_jiffies, idle_jiffies] from /proc/stat's first line, or null. */
    private static long[] cpuSample() {
        String line = firstLine("/proc/stat");
        if (line == null || !line.startsWith("cpu ")) return null;
        String[] t = line.trim().split("\\s+");
        if (t.length < 8) return null;
        try {
            long total = 0;
            for (int i = 1; i <= 7; i++) total += Long.parseLong(t[i]); // user..softirq
            long idle = Long.parseLong(t[4]) + Long.parseLong(t[5]);    // idle + iowait
            return new long[] {total, idle};
        } catch (NumberFormatException e) {
            return null;
        }
    }

    /** CPU usage % x10. Uses the delta against the previous call's cached
     *  /proc/stat sample; the very first call samples twice ~100 ms apart.
     *  Falls back to /proc/loadavg normalized by core count. */
    private static synchronized long cpuPctX10() {
        long[] s = cpuSample();
        if (s == null) {
            String la = firstLine("/proc/loadavg");
            if (la != null) {
                try {
                    double load = Double.parseDouble(la.split("\\s+")[0]);
                    int cores = Math.max(1, Runtime.getRuntime().availableProcessors());
                    long v = (long) (load * 1000 / cores);
                    return v < 0 ? 0 : (v > 1000 ? 1000 : v);
                } catch (Exception ignored) {}
            }
            return 0;
        }
        long total = s[0], idle = s[1], pct;
        if (cpuPrevTotal >= 0) {
            long dt = total - cpuPrevTotal, di = idle - cpuPrevIdle;
            pct = dt > 0 ? (dt - di) * 1000 / dt : 0;
        } else {
            try { Thread.sleep(100); } catch (InterruptedException ie) { Thread.currentThread().interrupt(); }
            long[] s2 = cpuSample();
            if (s2 == null) return 0;
            long dt = s2[0] - total, di = s2[1] - idle;
            pct = dt > 0 ? (dt - di) * 1000 / dt : 0;
            total = s2[0]; idle = s2[1];
        }
        cpuPrevTotal = total; cpuPrevIdle = idle;
        return pct < 0 ? 0 : (pct > 1000 ? 1000 : pct);
    }

    private static boolean allDigits(String s) {
        if (s.isEmpty()) return false;
        for (int i = 0; i < s.length(); i++)
            if (s.charAt(i) < '0' || s.charAt(i) > '9') return false;
        return true;
    }

    private static long procCount() {
        String[] pids = new java.io.File("/proc").list();
        long n = 0;
        if (pids != null) for (String p : pids) if (allDigits(p)) n++;
        if (n == 0) {
            // hidepid may hide other uids' processes; count our own threads.
            String[] tasks = new java.io.File("/proc/self/task").list();
            n = tasks != null ? tasks.length : 1;
        }
        return n;
    }

    /** Called from C (SYS_SYSINFO): real system stats as
     *  [cpu_pct_x10, ram_total_kb, ram_used_kb, storage_total_kb, storage_used_kb,
     *   uptime_s, proc_count, battery_pct, battery_charging, battery_block].
     *  battery_block: bit0 = a battery was reported, bits 8..15 = level,
     *  bit16 = charging, bits 32..47 = rough minutes to empty (0 = unknown). */
    public static long[] nativeSysInfo() {
        long[] r = new long[10];
        r[0] = cpuPctX10();
        long memTotal = 0, memAvail = -1;
        try (java.io.BufferedReader br = new java.io.BufferedReader(new java.io.FileReader("/proc/meminfo"))) {
            String line;
            while ((line = br.readLine()) != null) {
                if (line.startsWith("MemTotal:")) memTotal = parseKb(line);
                else if (line.startsWith("MemAvailable:")) memAvail = parseKb(line);
            }
        } catch (Exception ignored) {}
        r[1] = memTotal;
        r[2] = memAvail >= 0 && memTotal > memAvail ? memTotal - memAvail : 0;
        String root = diskRoot;
        if (root == null) {
            Context ctx = appContext;
            root = ctx != null ? ctx.getFilesDir().getAbsolutePath() + "/disk" : "/data";
        }
        try {
            android.os.StatFs sf = new android.os.StatFs(root);
            long total = sf.getTotalBytes() / 1024;
            long avail = sf.getAvailableBytes() / 1024;
            r[3] = total;
            r[4] = total > avail ? total - avail : 0;
        } catch (Exception ignored) {}
        r[5] = android.os.SystemClock.elapsedRealtime() / 1000;
        r[6] = procCount();
        Context ctx = appContext;
        if (ctx != null) {
            try {
                Intent bi = ctx.registerReceiver(null,
                        new android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED));
                if (bi != null) {
                    int level = bi.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1);
                    int scale = bi.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, 100);
                    int status = bi.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1);
                    if (level >= 0 && scale > 0) r[7] = level * 100L / scale;
                    r[8] = (status == android.os.BatteryManager.BATTERY_STATUS_CHARGING
                            || status == android.os.BatteryManager.BATTERY_STATUS_FULL) ? 1 : 0;
                    // r[9]: bit0 present, bits 8..15 level, bit16 charging,
                    // bits 32..47 rough minutes to empty (0 = unknown).
                    long mins = 0;
                    if (r[8] == 0) {
                        try {
                            android.os.BatteryManager bm =
                                    (android.os.BatteryManager) ctx.getSystemService(
                                            Context.BATTERY_SERVICE);
                            if (bm != null) {
                                int counter = bm.getIntProperty(
                                        android.os.BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER);
                                int current = bm.getIntProperty(
                                        android.os.BatteryManager.BATTERY_PROPERTY_CURRENT_NOW);
                                long draw = current < 0 ? -(long) current : (long) current;
                                if (counter > 0 && draw > 0) {
                                    long m = (counter * 60L) / draw; // uAh / uA = h
                                    if (m > 0 && m < 0xffff) mins = m;
                                }
                            }
                        } catch (Exception ignored) {}
                    }
                    long block = 1L | ((r[7] & 0xffL) << 8) | ((r[8] & 1L) << 16);
                    block |= (mins & 0xffffL) << 32;
                    r[9] = block;
                }
            } catch (Exception ignored) {}
        }
        return r;
    }

    // pid -> {utime+stime jiffies, elapsedRealtime ms} from the previous call.
    private static java.util.HashMap<Integer, long[]> procPrev = new java.util.HashMap<>();

    /** Called from C (SYS_PROCLIST): flat records of 8 longs each:
     *  [pid, ppid, ram_kb, cpu_x10, state, name[0..8], name[8..16], name[16..24]]
     *  (name = 24 bytes NUL-padded, little-endian in the last 3 u64;
     *   state 0=run, 1=sleep, 2=zombie). Sorted by ram desc, capped at max. */
    public static synchronized long[] nativeProcList(int max) {
        if (max <= 0) return new long[0];
        if (max > 256) max = 256;
        java.io.File[] dirs = new java.io.File("/proc").listFiles();
        if (dirs == null) return new long[0];
        long now = android.os.SystemClock.elapsedRealtime();
        java.util.ArrayList<long[]> recs = new java.util.ArrayList<>();
        java.util.HashMap<Integer, long[]> cur = new java.util.HashMap<>();
        for (java.io.File d : dirs) {
            String nm = d.getName();
            if (!allDigits(nm)) continue;
            int pid;
            try { pid = Integer.parseInt(nm); } catch (NumberFormatException e) { continue; }
            String stat = firstLine("/proc/" + nm + "/stat");
            if (stat == null) continue;
            int lo = stat.indexOf('('), hi = stat.lastIndexOf(')');
            if (lo < 0 || hi <= lo) continue;
            String comm = stat.substring(lo + 1, hi);
            String[] t = stat.substring(hi + 1).trim().split("\\s+");
            if (t.length < 13) continue;
            long ppid, ticks;
            try {
                ppid = Long.parseLong(t[1]);
                ticks = Long.parseLong(t[11]) + Long.parseLong(t[12]); // utime + stime
            } catch (NumberFormatException e) { continue; }
            char sc = t[0].charAt(0);
            long state = sc == 'R' ? 0 : (sc == 'Z' ? 2 : 1);
            long ramKb = 0;
            try (java.io.BufferedReader br = new java.io.BufferedReader(
                    new java.io.FileReader("/proc/" + nm + "/status"))) {
                String line;
                while ((line = br.readLine()) != null)
                    if (line.startsWith("VmRSS:")) { ramKb = parseKb(line); break; }
            } catch (Exception ignored) {}
            long cpuX10 = 0;
            long[] prev = procPrev.get(pid);
            if (prev != null && now > prev[1] && ticks >= prev[0]) {
                cpuX10 = (ticks - prev[0]) * 100 / (now - prev[1]);
                if (cpuX10 > 1000) cpuX10 = 1000;
            }
            cur.put(pid, new long[] {ticks, now});
            byte[] nb = new byte[24];
            byte[] cb = comm.getBytes(java.nio.charset.StandardCharsets.UTF_8);
            System.arraycopy(cb, 0, nb, 0, Math.min(cb.length, 24));
            long w0 = 0, w1 = 0, w2 = 0;
            for (int i = 0; i < 8; i++) {
                w0 |= (nb[i] & 0xffL) << (8 * i);
                w1 |= (nb[i + 8] & 0xffL) << (8 * i);
                w2 |= (nb[i + 16] & 0xffL) << (8 * i);
            }
            recs.add(new long[] {pid, ppid, ramKb, cpuX10, state, w0, w1, w2});
        }
        procPrev = cur;
        java.util.Collections.sort(recs, new java.util.Comparator<long[]>() {
            @Override public int compare(long[] a, long[] b) { return Long.compare(b[2], a[2]); }
        });
        int n = Math.min(max, recs.size());
        long[] out = new long[n * 8];
        for (int i = 0; i < n; i++) System.arraycopy(recs.get(i), 0, out, i * 8, 8);
        return out;
    }

    private KimiBridge() {}
}
