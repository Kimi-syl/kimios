package com.kimios.libos;

import android.app.Activity;
import android.content.pm.ActivityInfo;
import android.graphics.Color;
import android.os.Bundle;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Thin host for the native KimiOS library-OS. The whole GUI runs in Rust on a
 * native thread; this Activity just provides a Surface (ANativeWindow framebuffer),
 * forwards touches, and keeps the 9:16 framebuffer aspect-fit (letterboxed).
 */
public class MainActivity extends Activity
        implements SurfaceHolder.Callback, View.OnTouchListener {

    private SurfaceView view;

    /**
     * Counted down once the native library is initialised AND the GUI thread has
     * been started.  Intent-driven work (win32/linux/guest runs) is dispatched from
     * its own thread and must not talk to the guest layer before that point: a cold
     * start (first launch after install) otherwise fails inside the guest process
     * with CURLE_FAILED_INIT because the host-syscall bridge is not up yet.
     */
    private static final CountDownLatch KIMI_READY = new CountDownLatch(1);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        requestWindowFeature(Window.FEATURE_NO_TITLE);
        getWindow().setFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN,
                WindowManager.LayoutParams.FLAG_FULLSCREEN);
        setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);
        // The shell is the OS: it must own the whole panel, including the
        // strips Android reserves for its own status and navigation bars. With
        // FLAG_FULLSCREEN alone the window was inset at the sides and the guest
        // painted inside a letterbox, which is what made every app look like a
        // window rather than a full-screen app.
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        view = new SurfaceView(this);
        root.addView(view, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT, Gravity.CENTER));
        setContentView(root);
        // Only now is the decor attached, so the insets controller exists.
        hideSystemBars();

        view.getHolder().addCallback(this);
        view.setOnTouchListener(this);

        KimiBridge.setContext(getApplicationContext());
        KimiBridge.watchGuestNetwork(getApplicationContext());
        KimiBridge.setActivity(this);
        KimiBridge.nativeInit(getFilesDir().getAbsolutePath());
        new Thread(new Runnable() {
            @Override public void run() { Toolbox.ensure(MainActivity.this); }
        }, "kimi-toolbox").start();
        new Thread(new Runnable() {
            @Override public void run() { Models.ensure(MainActivity.this); }
        }, "kimi-models").start();
        // The browser's guest renderer is a static Linux binary unpacked into
        // the Alpine sysroot; until this finishes the shell falls back to the
        // in-process engine.
        new Thread(new Runnable() {
            @Override public void run() { Toolbox.ensureGuest(MainActivity.this); }
        }, "kimi-mb-unpack").start();
        // Hub token refresh talks to the network, and the guest only checks
        // whether one is due, so the blocking half runs here instead of in the
        // draw loop (where it froze the splash for tens of seconds on a slow
        // link). Fifteen seconds is well inside the one-minute refresh window.
        new Thread(new Runnable() {
            @Override public void run() {
                for (;;) {
                    try {
                        if (KimiBridge.nativeRefreshPending() != 0) {
                            KimiBridge.nativeRefreshToken();
                        }
                        Thread.sleep(15000);
                    } catch (InterruptedException e) {
                        return;
                    } catch (Throwable t) {
                        return;
                    }
                }
            }
        }, "kimi-token").start();
        maybeRunGuest(getIntent());
    }

    private boolean requestedLocation;
    void requestLocationPermissions() {
        if (requestedLocation || isFinishing() || isDestroyed()) return;
        requestedLocation=true;
        if (checkSelfPermission(android.Manifest.permission.ACCESS_FINE_LOCATION)
                != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{
                    android.Manifest.permission.ACCESS_FINE_LOCATION,
                    android.Manifest.permission.ACCESS_COARSE_LOCATION}, 1);
        }
    }

    @Override
    public void onBackPressed() {
        // The guest owns "back": it closes the on-screen keyboard, walks the
        // browser or app history, and only then returns to the home screen.
        // Finishing the activity here (the platform default) drops the reader
        // out of KimiOS to the stock launcher, which is never what they want.
        KimiBridge.nativeRequestBack();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, android.content.Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == ThemePicker.OPEN || requestCode == ThemePicker.SAVE) {
            ThemePicker.complete(getApplicationContext(), requestCode, resultCode, data);
            return;
        }
        if (requestCode == KimiBridge.REQ_IMPORT) KimiBridge.handleImportResult(resultCode, data);
    }

    @Override
    protected void onDestroy() {
        KimiBridge.nativeAudio(null, 2);
        KimiBridge.clearActivity(this);
        super.onDestroy();
    }

    @Override
    protected void onNewIntent(android.content.Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        maybeRunGuest(intent);
    }

    private void maybeRunGuest(final android.content.Intent intent) {
        if (intent == null) return;
        // This is called from onCreate() on the UI thread, and the latch is
        // counted down from surfaceCreated() - waiting here would block the UI
        // thread that has to create the surface, so the wait could never end.
        new Thread(new Runnable() {
            @Override public void run() {
                awaitNativeReady();
                dispatchGuest(intent);
            }
        }, "kimi-intent").start();
    }

    private void dispatchGuest(android.content.Intent intent) {
        if (intent.getStringExtra("openapp") != null) {
            final int kind = Integer.parseInt(intent.getStringExtra("openapp"));
            new Thread(new Runnable() {
                @Override public void run() { KimiBridge.nativeOpenApp(kind); }
            }, "kimi-open").start();
            return;
        }
        if (intent.getStringExtra("url") != null) {
            final String url = intent.getStringExtra("url");
            new Thread(new Runnable() {
                @Override public void run() {
                    int r = KimiBridge.nativeOpenInBrowser(url);
                    android.util.Log.i("KimiOS-guest", "open url start=" + r + " " + url);
                }
            }, "kimi-url").start();
            return;
        }
        if (intent.getStringExtra("oauthcap") != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    int r = KimiBridge.nativeOAuthCapture();
                    android.util.Log.i("KimiOS-guest", "oauth capture start=" + r);
                }
            }, "kimi-oauth").start();
            return;
        }
        if (intent.getStringExtra("vroiddl") != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    int r = KimiBridge.nativeVroidDownload();
                    android.util.Log.i("KimiOS-guest", "vroid download start=" + r);
                }
            }, "kimi-vroiddl").start();
            return;
        }
        if (intent.getStringExtra("sys") != null) {            new Thread(new Runnable() {
                @Override public void run() { KimiBridge.nativeSysTest(); }
            }, "kimi-sys").start();
            return;
        }
        if (intent.getStringExtra("kpkg") != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    int r = KimiBridge.nativeKpkgUpdate();
                    android.util.Log.i("KimiOS-guest", "kpkg update result=" + r);
                }
            }, "kimi-kpkg").start();
            return;
        }
        final String w32exe = intent.getStringExtra("w32");
        if (w32exe != null) {
            String w32args = intent.getStringExtra("arg");
            final String w32multi = intent.getStringExtra("wargs");
            if (w32multi != null) {
                // "wargs" carries several arguments in one extra so that a
                // single adb command can exercise multi-argument tools
                // (`--es wargs "--version -v"`).
                w32args = w32args == null ? w32multi : w32args + " " + w32multi;
            }
            final String w32argsF = w32args;
            final String w32out = intent.getStringExtra("dest");
            new Thread(new Runnable() {
                @Override public void run() {
                    String exe = w32exe.startsWith("/") ? w32exe
                            : new java.io.File(getFilesDir(), "disk/" + w32exe).getAbsolutePath();
                    String out = w32out == null ? "tmp/win32_out.txt" : w32out;
                    String outPath = out.startsWith("/") ? out
                            : new java.io.File(getFilesDir(), "disk/" + out).getAbsolutePath();
                    int code = KimiWin32.run(exe, w32argsF == null ? "" : w32argsF, outPath);
                    android.util.Log.i("KimiOS-guest", "win32_run " + exe + " exit=" + code);
                }
            }, "kimi-win32").start();
            return;
        }
        final String inst = intent.getStringExtra("install");
        if (inst != null) {
            final String dest = intent.getStringExtra("dest");
            new Thread(new Runnable() {
                @Override public void run() {
                    KimiBridge.nativeKpkgUpdate();
                    String d = dest != null ? dest : "/disk/fonts/" + inst + ".kfont";
                    int r = KimiBridge.nativeInstall(inst, d);
                    android.util.Log.i("KimiOS-guest", "install " + inst + " result=" + r);
                }
            }, "kimi-install").start();
            return;
        }
        final String lb = intent.getStringExtra("linux");
        if (lb != null) {
            final String la = intent.getStringExtra("arg");
            new Thread(new Runnable() {
                @Override public void run() {
                    int code = KimiBridge.nativeLinuxRun(lb, la == null ? "" : la);
                    android.util.Log.i("KimiOS-guest", "linux_run " + lb + " exit=" + code);
                }
            }, "kimi-linux").start();
            return;
        }
        if (intent.getStringExtra("api") != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    long port = KimiBridge.nativePluginTest(null, 0);
                    android.util.Log.i("KimiOS-guest", "plugin api port=" + port);
                }
            }, "kimi-plugin-api").start();
            return;
        }
        final String ialp = intent.getStringExtra("imalpine");
        if (ialp != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    int r = KimiBridge.nativeImportAlpine(ialp);
                    android.util.Log.i("KimiOS-guest", "import-alpine " + ialp + " result=" + r);
                }
            }, "kimi-imalpine").start();
            return;
        }
        final String mstore = intent.getStringExtra("mstore");
        if (mstore != null) {
            final String mq = intent.getStringExtra("q");
            new Thread(new Runnable() {
                @Override public void run() {
                    int f = 0;
                    try { f = Integer.parseInt(mstore); } catch (Exception e) {}
                    long n = KimiBridge.nativeStoreCount(f, mq == null ? "" : mq);
                    android.util.Log.i("KimiOS-guest", "mstore filter=" + f + " count=" + n);
                }
            }, "kimi-mstore").start();
            return;
        }
        final String mrun = intent.getStringExtra("mrun");
        if (mrun != null) {
            final String mn = intent.getStringExtra("name");
            new Thread(new Runnable() {
                @Override public void run() {
                    int s = 0;
                    try { s = Integer.parseInt(mrun); } catch (Exception e) {}
                    long r = KimiBridge.nativeStoreRun(mn == null ? "" : mn, s);
                    android.util.Log.i("KimiOS-guest", "mstore run name=" + mn + " src=" + s + " result=" + r);
                }
            }, "kimi-mrun").start();
            return;
        }
        if (intent.getStringExtra("term") != null) {
            new Thread(new Runnable() {
                @Override public void run() {
                    long n = KimiBridge.nativeTermTest();
                    android.util.Log.i("KimiOS-guest", "term-test result=" + n);
                }
            }, "kimi-term").start();
            return;
        }
        final String pl = intent.getStringExtra("plugin");
        if (pl != null) {
            final int bg = "1".equals(intent.getStringExtra("bg")) ? 1 : 0;
            new Thread(new Runnable() {
                @Override public void run() {
                    long r = KimiBridge.nativePluginTest(pl, bg);
                    android.util.Log.i("KimiOS-guest", "plugin " + pl + " result=" + r);
                }
            }, "kimi-plugin").start();
            return;
        }
        final String g = intent.getStringExtra("guest");
        if (g == null) return;
        String a = intent.getStringExtra("arg");
        if (a == null) a = "node".equals(g) ? "console.log('hello from node')"
                                            : "print('hello from python')";
        final String arg = a;
        new Thread(new Runnable() {
            @Override public void run() {
                int code = KimiGuest.run(getFilesDir(), g, arg);
                android.util.Log.i("KimiOS-guest", "guest " + g + " exit=" + code);
            }
        }, "kimi-guest").start();
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {
        KimiBridge.nativeSetSurface(holder.getSurface());
        KimiBridge.nativeStart();
        KIMI_READY.countDown();
    }
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {}
    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        KimiBridge.nativeSetSurface(null);
    }

    @Override
    public boolean onTouch(View v, MotionEvent ev) {
        int w = Math.max(1, v.getWidth()), h = Math.max(1, v.getHeight());
        int x = clamp((int) (ev.getX() / w * 1080), 0, 1079);
        int y = clamp((int) (ev.getY() / h * 1920), 0, 1919);
        switch (ev.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                dragStartY = y;
                KimiBridge.nativeTouch(x,y,1);
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
                // Start a pinch without restarting the primary press.
                if (ev.getPointerCount() == 2) {
                    KimiBridge.nativePointers(2,x,y,
                            clamp((int)(ev.getX(1)/w*1080),0,1079),
                            clamp((int)(ev.getY(1)/h*1920),0,1919));
                }
                break;
            case MotionEvent.ACTION_MOVE:
                // Android batches several samples into one MotionEvent when the
                // app is slow to drain input; replaying only the newest sample
                // starves a drag into a single (or no) delta on the guest side.
                if (ev.getPointerCount() >= 2) {
                    // Two fingers are a pinch: send both positions plus the
                    // finger count so the shell measures the pair, and skip the
                    // single-pointer move so the gesture does not also scroll.
                    int x1 = clamp((int) (ev.getX(1) / w * 1080), 0, 1079);
                    int y1 = clamp((int) (ev.getY(1) / h * 1920), 0, 1919);
                    int hist = ev.getHistorySize();
                    for (int i = 0; i < hist; i++) {
                        int hx = clamp((int) (ev.getHistoricalX(0, i) / w * 1080), 0, 1079);
                        int hy = clamp((int) (ev.getHistoricalY(0, i) / h * 1920), 0, 1919);
                        int hx1 = clamp((int) (ev.getHistoricalX(1, i) / w * 1080), 0, 1079);
                        int hy1 = clamp((int) (ev.getHistoricalY(1, i) / h * 1920), 0, 1919);
                        KimiBridge.nativePointers(2, hx, hy, hx1, hy1);
                    }
                    KimiBridge.nativePointers(2, x, y, x1, y1);
                } else {
                    int hist = ev.getHistorySize();
                    for (int i = 0; i < hist; i++) {
                        int hx = clamp((int) (ev.getHistoricalX(0, i) / w * 1080), 0, 1079);
                        int hy = clamp((int) (ev.getHistoricalY(0, i) / h * 1920), 0, 1919);
                        KimiBridge.nativeMove(hx, hy);
                    }
                    KimiBridge.nativeMove(x, y);
                }
                break;
            case MotionEvent.ACTION_POINTER_UP:
                if (ev.getPointerCount() == 2) KimiBridge.nativePointers(1,x,y,x,y);
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                KimiBridge.nativeTouch(x,y,ev.getActionMasked()==MotionEvent.ACTION_CANCEL ? -1 : 0);
                // A swipe from the very top (or up from the bottom) makes
                // Android reveal its transient status/navigation bars over the
                // shell. KimiOS draws its own chrome, so put them away again as
                // soon as the finger leaves the glass.
                if (dragStartY >= 0 && (dragStartY <= 95 || dragStartY >= 1785)) {
                    hideSystemBars();
                }
                dragStartY = -1;
                break;
        }
        return true;
    }

    /** Wait for the native side to be ready before any guest process is started. */
    private static void awaitNativeReady() {
        try {
            if (!KIMI_READY.await(15, TimeUnit.SECONDS))
                android.util.Log.w("KimiOS-guest", "native ready wait timed out");
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private static int clamp(int v, int lo, int hi) { return v < lo ? lo : (v > hi ? hi : v); }

    /** Where the current touch began, in normalized 1080x1920 input units; -1 = none. */
    private int dragStartY = -1;

    /**
     * Immersive full screen: no status bar, no navigation bar, and the guest may
     * draw into the display cutout. With FLAG_FULLSCREEN alone the window was
     * inset at the sides and every screen was painted inside a letterbox, which
     * is what made the shell look like a window manager rather than an OS.
     */
    private void hideSystemBars() {
        try {
            hideSystemBarsInner();
        } catch (RuntimeException e) {
            // Immersive mode is cosmetic; never let it abort startup.
        }
    }

    private void hideSystemBarsInner() {
        // The legacy immersive flags still work on every API level we run on and
        // are the reliable path; the insets controller is the modern equivalent
        // and is layered on top when the platform offers it. Using only the
        // controller left the system bars visible on API 30+, which put a clock,
        // a signal meter and a battery pill back on top of the shell.
        getWindow().getDecorView().setSystemUiVisibility(
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                        | View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                        | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        if (android.os.Build.VERSION.SDK_INT >= 28) {
            getWindow().getAttributes().layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        }
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController c =
                    getWindow().getDecorView().getWindowInsetsController();
            if (c != null) {
                c.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                c.hide(WindowInsets.Type.systemBars());
            }
        }
        getWindow().setStatusBarColor(0x00000000);
        getWindow().setNavigationBarColor(0x00000000);
    }

    /**
     * Hardware keyboards: a USB or Bluetooth keyboard, and everything that
     * `adb shell input text` injects, lands here. Text characters are handed to
     * the guest, which feeds them to the focused app the way on-screen keys
     * are fed. Keys the guest has no use for (home, volume, back) fall through
     * to the platform.
     */
    @Override
    public boolean dispatchKeyEvent(android.view.KeyEvent event) {
        int action = event.getAction();
        if (action == android.view.KeyEvent.ACTION_DOWN) {
            int unicode = event.getUnicodeChar(event.getMetaState());
            if (unicode == 0) {
                int code = event.getKeyCode();
                if (code == android.view.KeyEvent.KEYCODE_DEL) {
                    unicode = 0x08;
                } else if (code == android.view.KeyEvent.KEYCODE_ENTER) {
                    unicode = 0x0a;
                } else if (code == android.view.KeyEvent.KEYCODE_TAB) {
                    unicode = 0x09;
                }
            }
            if (unicode != 0) {
                KimiBridge.nativeKey(unicode, event.getKeyCode());
                return true;
            }
        } else if (action == android.view.KeyEvent.ACTION_UP) {
            if (event.getUnicodeChar(event.getMetaState()) != 0) {
                return true;
            }
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    protected void onResume() {
        super.onResume();
        hideSystemBars();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            hideSystemBars();
        }
    }

}
