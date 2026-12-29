package com.sanchos.sophiallmnode

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import android.view.View
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/**
 * Zero-bloat headless Chromium browser using Android's system WebView.
 * Replaces Windows inbrowse.exe on Samsung S25 for JS-rendered fetch, eval, and PNG screenshots.
 */
object WebViewBrowser {
    private val mainHandler = Handler(Looper.getMainLooper())

    @SuppressLint("SetJavaScriptEnabled")
    fun fetchText(context: Context, url: String, waitMs: Long = 2200L): String {
        val latch = CountDownLatch(1)
        val resultRef = AtomicReference(
            JSONObject().put("ok", false).put("error", "WebView timeout").toString()
        )
        val clampedWait = waitMs.coerceIn(500L, 12000L)

        mainHandler.post {
            val wv = createWebView(context, 1280, 800)
            var done = false
            fun finish(json: String) {
                if (done) return
                done = true
                resultRef.set(json)
                runCatching { wv.stopLoading(); wv.destroy() }
                latch.countDown()
            }

            wv.webViewClient = object : WebViewClient() {
                override fun onPageFinished(view: WebView, loadedUrl: String) {
                    mainHandler.postDelayed({
                        if (done) return@postDelayed
                        view.evaluateJavascript(
                            "(function(){return JSON.stringify({title:document.title||'',url:location.href,content:(document.body?document.body.innerText:'').slice(0,4500)});})()"
                        ) { raw ->
                            val parsed = decodeJsString(raw)
                            val obj = runCatching { JSONObject(parsed) }.getOrNull()
                            if (obj != null) {
                                obj.put("ok", true)
                                obj.put("engine", "android-webview-chromium")
                                finish(obj.toString())
                            } else {
                                finish(
                                    JSONObject()
                                        .put("ok", true)
                                        .put("engine", "android-webview-chromium")
                                        .put("url", loadedUrl)
                                        .put("content", parsed.take(4500))
                                        .toString()
                                )
                            }
                        }
                    }, clampedWait)
                }

                override fun onReceivedError(view: WebView, req: WebResourceRequest, err: WebResourceError) {
                    if (req.isForMainFrame) {
                        finish(JSONObject().put("ok", false).put("error", "WebView error: ${err.description}").toString())
                    }
                }
            }
            wv.loadUrl(url)
            mainHandler.postDelayed({
                if (!done) finish(JSONObject().put("ok", false).put("error", "WebView load timeout").toString())
            }, 18000L)
        }

        latch.await(20L, TimeUnit.SECONDS)
        return resultRef.get()
    }

    @SuppressLint("SetJavaScriptEnabled")
    fun evalJs(context: Context, url: String, js: String, waitMs: Long = 2200L): String {
        val latch = CountDownLatch(1)
        val resultRef = AtomicReference(
            JSONObject().put("ok", false).put("error", "WebView eval timeout").toString()
        )
        val clampedWait = waitMs.coerceIn(500L, 12000L)

        mainHandler.post {
            val wv = createWebView(context, 1280, 800)
            var done = false
            fun finish(json: String) {
                if (done) return
                done = true
                resultRef.set(json)
                runCatching { wv.stopLoading(); wv.destroy() }
                latch.countDown()
            }

            wv.webViewClient = object : WebViewClient() {
                override fun onPageFinished(view: WebView, loadedUrl: String) {
                    mainHandler.postDelayed({
                        if (done) return@postDelayed
                        view.evaluateJavascript(js) { raw ->
                            val decoded = decodeJsString(raw)
                            finish(
                                JSONObject()
                                    .put("ok", true)
                                    .put("url", loadedUrl)
                                    .put("result", decoded.take(4000))
                                    .toString()
                            )
                        }
                    }, clampedWait)
                }

                override fun onReceivedError(view: WebView, req: WebResourceRequest, err: WebResourceError) {
                    if (req.isForMainFrame) {
                        finish(JSONObject().put("ok", false).put("error", "WebView error: ${err.description}").toString())
                    }
                }
            }
            wv.loadUrl(url)
            mainHandler.postDelayed({
                if (!done) finish(JSONObject().put("ok", false).put("error", "WebView eval timeout").toString())
            }, 18000L)
        }

        latch.await(20L, TimeUnit.SECONDS)
        return resultRef.get()
    }

    @SuppressLint("SetJavaScriptEnabled")
    fun screenshotPng(context: Context, url: String, waitMs: Long = 2600L): ByteArray? {
        val latch = CountDownLatch(1)
        val resultRef = AtomicReference<ByteArray?>(null)
        val clampedWait = waitMs.coerceIn(800L, 12000L)

        mainHandler.post {
            val w = 1280
            val h = 720
            val wv = createWebView(context, w, h)
            var done = false
            fun finish(png: ByteArray?) {
                if (done) return
                done = true
                resultRef.set(png)
                runCatching { wv.stopLoading(); wv.destroy() }
                latch.countDown()
            }

            wv.webViewClient = object : WebViewClient() {
                override fun onPageFinished(view: WebView, loadedUrl: String) {
                    mainHandler.postDelayed({
                        if (done) return@postDelayed
                        try {
                            val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                            val canvas = Canvas(bmp)
                            view.draw(canvas)
                            val baos = ByteArrayOutputStream()
                            bmp.compress(Bitmap.CompressFormat.PNG, 90, baos)
                            bmp.recycle()
                            finish(baos.toByteArray())
                        } catch (_: Exception) {
                            finish(null)
                        }
                    }, clampedWait)
                }
            }
            wv.loadUrl(url)
            mainHandler.postDelayed({
                if (!done) finish(null)
            }, 18000L)
        }

        latch.await(20L, TimeUnit.SECONDS)
        return resultRef.get()
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun createWebView(context: Context, w: Int, h: Int): WebView {
        return WebView(context.applicationContext).apply {
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.loadsImagesAutomatically = true
            settings.userAgentString =
                "Mozilla/5.0 (Linux; Android 15; SM-S931B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Mobile Safari/537.36"
            measure(
                View.MeasureSpec.makeMeasureSpec(w, View.MeasureSpec.EXACTLY),
                View.MeasureSpec.makeMeasureSpec(h, View.MeasureSpec.EXACTLY),
            )
            layout(0, 0, w, h)
        }
    }

    private fun decodeJsString(raw: String?): String {
        if (raw == null || raw == "null") return ""
        return runCatching {
            JSONObject("{\"v\":$raw}").optString("v", raw)
        }.getOrDefault(raw)
    }
}
