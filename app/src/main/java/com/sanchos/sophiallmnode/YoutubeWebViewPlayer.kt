package com.sanchos.sophiallmnode

import android.annotation.SuppressLint
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.View
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/**
 * Background Chromium WebView player for music.youtube.com.
 * Solves YouTube HTTP 403 / SABR / PO-Token / JS-challenge issues natively via Android's V8 engine
 * and shares CookieManager with YoutubeLoginActivity for ad-free YouTube Premium playback.
 */
object YoutubeWebViewPlayer {
    private const val TAG = "YoutubeWebViewPlayer"
    const val MOBILE_CHROME_UA =
        "Mozilla/5.0 (Linux; Android 15; SM-S931B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Mobile Safari/537.36"

    private val mainHandler = Handler(Looper.getMainLooper())
    private var webView: BackgroundWebView? = null

    private val activeFlag = AtomicBoolean(false)
    private val playingFlag = AtomicBoolean(false)
    private val pausedFlag = AtomicBoolean(false)
    private val endedFlag = AtomicBoolean(false)
    private val posMsRef = AtomicInteger(0)
    private val durMsRef = AtomicInteger(0)
    private val startedAtMs = AtomicLong(0L)
    private val volumeRef = AtomicReference(0.85f)
    private val seekSecRef = AtomicInteger(0)
    private val currentUrlRef = AtomicReference("")

    /**
     * Custom WebView that always reports VISIBLE to Chromium so YouTube Music keeps playing
     * when the screen is off or the app is in the background.
     */
    private class BackgroundWebView(context: Context) : WebView(context) {
        override fun onWindowVisibilityChanged(visibility: Int) {
            super.onWindowVisibilityChanged(View.VISIBLE)
        }
    }

    private class JsBridge {
        @JavascriptInterface
        fun onState(playing: Boolean, paused: Boolean, posMs: Int, durMs: Int, ended: Boolean) {
            if (!activeFlag.get()) return
            posMsRef.set(posMs.coerceAtLeast(0))
            if (durMs > 0) durMsRef.set(durMs)
            if (ended) {
                Log.i(TAG, "YouTube Music track ended (pos=${posMs}ms, dur=${durMs}ms)")
                endedFlag.set(true)
                playingFlag.set(false)
                pausedFlag.set(false)
                activeFlag.set(false)
                mainHandler.post { destroyWebViewLocked() }
                return
            }
            if (playing) {
                playingFlag.set(true)
                pausedFlag.set(false)
            } else if (paused) {
                playingFlag.set(false)
                pausedFlag.set(true)
            }
        }
    }

    fun extractVideoId(input: String): String? {
        val s = input.trim()
        if (s.length == 11 && s.all { it.isLetterOrDigit() || it == '-' || it == '_' }) {
            return s
        }
        val patterns = listOf("v=", "youtu.be/", "/shorts/", "/embed/", "/live/")
        for (pat in patterns) {
            val idx = s.indexOf(pat)
            if (idx >= 0) {
                val tail = s.substring(idx + pat.length)
                val id = tail.takeWhile { it.isLetterOrDigit() || it == '-' || it == '_' }
                if (id.length == 11) return id
            }
        }
        return null
    }

    fun isYoutubeUrl(url: String): Boolean {
        val low = url.lowercase()
        return low.contains("youtube.com/") || low.contains("youtu.be/")
    }

    fun isActive(): Boolean = activeFlag.get()

    fun isPlaying(): Boolean {
        if (!activeFlag.get()) return false
        if (pausedFlag.get() || endedFlag.get()) return false
        // Grace window (14s) while Chromium loads music.youtube.com so hub status poller doesn't skip early
        val elapsed = System.currentTimeMillis() - startedAtMs.get()
        return playingFlag.get() || elapsed < 14_000L
    }

    fun isPaused(): Boolean = activeFlag.get() && pausedFlag.get()

    fun getPositionMs(): Int = posMsRef.get()
    fun getDurationMs(): Int = durMsRef.get()

    @SuppressLint("SetJavaScriptEnabled")
    fun play(context: Context, videoIdOrUrl: String, volume: Float, seekMs: Int = 0): Boolean {
        val vid = extractVideoId(videoIdOrUrl)
        val targetUrl = if (vid != null) {
            "https://music.youtube.com/watch?v=$vid"
        } else if (videoIdOrUrl.startsWith("http://") || videoIdOrUrl.startsWith("https://")) {
            videoIdOrUrl
        } else {
            return false
        }

        val clampedVol = volume.coerceIn(0.05f, 1f)
        volumeRef.set(clampedVol)
        seekSecRef.set((seekMs / 1000).coerceAtLeast(0))
        currentUrlRef.set(targetUrl)
        activeFlag.set(true)
        playingFlag.set(false)
        pausedFlag.set(false)
        endedFlag.set(false)
        posMsRef.set(seekMs.coerceAtLeast(0))
        durMsRef.set(0)
        startedAtMs.set(System.currentTimeMillis())

        val appCtx = context.applicationContext
        mainHandler.post {
            try {
                destroyWebViewLocked()
                val wv = BackgroundWebView(appCtx)
                val cm = CookieManager.getInstance()
                cm.setAcceptCookie(true)
                cm.setAcceptThirdPartyCookies(wv, true)

                wv.settings.apply {
                    javaScriptEnabled = true
                    domStorageEnabled = true
                    mediaPlaybackRequiresUserGesture = false
                    mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
                    cacheMode = WebSettings.LOAD_DEFAULT
                    userAgentString = MOBILE_CHROME_UA
                }
                wv.measure(
                    View.MeasureSpec.makeMeasureSpec(412, View.MeasureSpec.EXACTLY),
                    View.MeasureSpec.makeMeasureSpec(732, View.MeasureSpec.EXACTLY),
                )
                wv.layout(0, 0, 412, 732)
                wv.addJavascriptInterface(JsBridge(), "SophiaYtBridge")
                wv.webChromeClient = WebChromeClient()
                wv.webViewClient = object : WebViewClient() {
                    override fun onPageFinished(view: WebView, url: String) {
                        if (!activeFlag.get()) return
                        injectControllerJs(view)
                    }
                }
                webView = wv
                Log.i(TAG, "Loading background YouTube Music WebView: $targetUrl (vol=$clampedVol)")
                wv.loadUrl(targetUrl)
            } catch (e: Exception) {
                Log.e(TAG, "Failed to start YouTube WebView player", e)
                activeFlag.set(false)
            }
        }
        return true
    }

    private fun injectControllerJs(wv: WebView) {
        val vol = volumeRef.get().coerceIn(0.05f, 1f)
        val seekSec = seekSecRef.get()
        val js = """
            (function(){
              if (window.__sophiaYtHooked) return;
              window.__sophiaYtHooked = true;
              window.__sophiaVol = $vol;
              window.__sophiaUserPaused = false;
              window.__sophiaSeekDone = ${seekSec <= 0};
              window.__sophiaSeekSec = $seekSec;
              window.__sophiaHadPlay = false;

              try {
                Object.defineProperty(document, 'hidden', { get: function(){ return false; }, configurable: true });
                Object.defineProperty(document, 'visibilityState', { get: function(){ return 'visible'; }, configurable: true });
                document.addEventListener('visibilitychange', function(e){ e.stopImmediatePropagation(); }, true);
              } catch(e) {}

              function tick() {
                try {
                  var v = document.querySelector('video') || document.querySelector('audio');
                  if (!v) return;
                  if (Math.abs(v.volume - window.__sophiaVol) > 0.02) {
                    v.volume = window.__sophiaVol;
                  }
                  if (v.muted) v.muted = false;

                  if (!window.__sophiaSeekDone && v.readyState >= 1 && v.duration > 5) {
                    window.__sophiaSeekDone = true;
                    if (window.__sophiaSeekSec < v.duration - 2) {
                      v.currentTime = window.__sophiaSeekSec;
                    }
                  }

                  var durMs = (v.duration && isFinite(v.duration)) ? Math.floor(v.duration * 1000) : 0;
                  var posMs = (v.currentTime && isFinite(v.currentTime)) ? Math.floor(v.currentTime * 1000) : 0;
                  var ended = !!v.ended || (window.__sophiaHadPlay && durMs > 5000 && posMs >= durMs - 800 && v.paused);

                  if (!window.__sophiaUserPaused && v.paused && !ended) {
                    var p = v.play();
                    if (p && p.catch) p.catch(function(){});
                    var playBtn = document.querySelector('tp-yt-paper-icon-button#play-pause-button, .ytp-large-play-button, button[aria-label="Play"], button[aria-label="Воспроизвести"]');
                    if (playBtn && posMs < 500) { try { playBtn.click(); } catch(e){} }
                  }

                  if (!v.paused && posMs > 300) {
                    window.__sophiaHadPlay = true;
                  }

                  if (window.SophiaYtBridge) {
                    window.SophiaYtBridge.onState(!v.paused && !ended, window.__sophiaUserPaused && v.paused, posMs, durMs, ended);
                  }
                } catch(e) {}
              }
              setInterval(tick, 750);
              setTimeout(tick, 350);
            })();
        """.trimIndent()
        wv.evaluateJavascript(js, null)
    }

    fun setVolume(vol: Float) {
        val clamped = vol.coerceIn(0f, 1f)
        volumeRef.set(clamped)
        if (!activeFlag.get()) return
        mainHandler.post {
            webView?.evaluateJavascript(
                "(function(){window.__sophiaVol=$clamped;var v=document.querySelector('video')||document.querySelector('audio');if(v){v.volume=$clamped;v.muted=false;}})()",
                null,
            )
        }
    }

    fun pause() {
        if (!activeFlag.get()) return
        pausedFlag.set(true)
        playingFlag.set(false)
        mainHandler.post {
            webView?.evaluateJavascript(
                "(function(){window.__sophiaUserPaused=true;var v=document.querySelector('video')||document.querySelector('audio');if(v)v.pause();})()",
                null,
            )
        }
    }

    fun resume() {
        if (!activeFlag.get()) return
        pausedFlag.set(false)
        playingFlag.set(true)
        mainHandler.post {
            webView?.evaluateJavascript(
                "(function(){window.__sophiaUserPaused=false;var v=document.querySelector('video')||document.querySelector('audio');if(v)v.play().catch(function(){});})()",
                null,
            )
        }
    }

    fun stop() {
        activeFlag.set(false)
        playingFlag.set(false)
        pausedFlag.set(false)
        endedFlag.set(false)
        posMsRef.set(0)
        durMsRef.set(0)
        mainHandler.post { destroyWebViewLocked() }
    }

    private fun destroyWebViewLocked() {
        val wv = webView ?: return
        webView = null
        runCatching {
            wv.evaluateJavascript("(function(){var v=document.querySelector('video');if(v)v.pause();})()", null)
        }
        runCatching { wv.stopLoading() }
        runCatching { wv.loadUrl("about:blank") }
        runCatching { wv.clearHistory() }
        runCatching { wv.onPause() }
        runCatching { wv.destroy() }
    }
}
