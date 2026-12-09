package com.kimios.libos;

import android.app.Activity;
import android.os.Bundle;
import android.view.WindowManager;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/** Full-screen real WebView opened by SYS_OPEN_URL (KimiBridge.nativeOpenUrl). */
public class WebActivity extends Activity {
    private WebView web;

    /** Where a kimios:// redirect is parked for the library-OS to poll. */
    private static final String CALLBACK_SCHEME = "kimios://";
    private static final String CALLBACK_FILE = "oauth_callback.txt";

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().setFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN,
                WindowManager.LayoutParams.FLAG_FULLSCREEN);
        web = new WebView(this);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setBuiltInZoomControls(true);
        s.setDisplayZoomControls(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_ALWAYS_ALLOW);
        s.setUseWideViewPort(true);
        s.setLoadWithOverviewMode(true);
        web.setWebViewClient(new CallbackClient());
        web.setWebChromeClient(new WebChromeClient());
        setContentView(web);
        String url = getIntent() != null ? getIntent().getStringExtra("url") : null;
        if (url != null) web.loadUrl(url);
    }

    /** Hands kimios:// redirects to the library-OS instead of letting the
     *  WebView fail on an unknown scheme. Used by the VRoid Hub OAuth flow:
     *  the authorize page redirects to kimios://oauth?code=...&state=... and
     *  the kernel-side oauthflow module picks the file up on its next poll. */
    private final class CallbackClient extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, String url) {
            return capture(url);
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            return capture(request != null && request.getUrl() != null
                    ? request.getUrl().toString() : null);
        }

        /** Returns true when the URL was consumed (navigation cancelled). */
        private boolean capture(String url) {
            if (url == null || !url.startsWith(CALLBACK_SCHEME)) return false;
            try {
                java.io.File dir = new java.io.File(getFilesDir(), "disk");
                if (!dir.exists() && !dir.mkdirs()) throw new java.io.IOException("mkdirs " + dir);
                java.io.File target = new java.io.File(dir, CALLBACK_FILE);
                java.io.File tmp = new java.io.File(dir, CALLBACK_FILE + ".part");
                java.io.FileOutputStream out = new java.io.FileOutputStream(tmp);
                try {
                    out.write(url.getBytes("UTF-8"));
                } finally {
                    out.close();
                }
                // Rename so the poller never reads a half-written redirect.
                if (!tmp.renameTo(target)) {
                    if (!target.delete() || !tmp.renameTo(target)) {
                        throw new java.io.IOException("rename " + tmp + " -> " + target);
                    }
                }
                android.util.Log.i("KimiOS", "oauth callback captured, " + url.length() + " bytes");
            } catch (Exception e) {
                android.util.Log.e("KimiOS", "oauth callback write failed: " + e);
            }
            finish();
            return true;
        }
    }

    @Override
    public void onBackPressed() {
        if (web != null && web.canGoBack()) web.goBack();
        else super.onBackPressed();
    }

    @Override
    protected void onDestroy() {
        if (web != null) { web.destroy(); web = null; }
        super.onDestroy();
    }
}
