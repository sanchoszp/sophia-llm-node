package com.sanchos.sophiallmnode

import android.annotation.SuppressLint
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.webkit.CookieManager
import android.webkit.WebChromeClient
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity

/**
 * Simple one-time YouTube Premium login screen sharing CookieManager with YoutubeWebViewPlayer.
 */
class YoutubeLoginActivity : AppCompatActivity() {

    private var loginWebView: WebView? = null

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#0D1117"))
        }

        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(Color.parseColor("#161B22"))
            setPadding(24, 18, 24, 18)
        }

        val title = TextView(this).apply {
            text = "YouTube Music · Вход в Premium"
            setTextColor(Color.WHITE)
            textSize = 15f
        }

        val btnDone = Button(this).apply {
            text = "Готово"
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.parseColor("#0F766E"))
            setOnClickListener {
                runCatching { CookieManager.getInstance().flush() }
                Toast.makeText(this@YoutubeLoginActivity, "Сессия YouTube сохранена", Toast.LENGTH_SHORT).show()
                finish()
            }
        }

        topBar.addView(title, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        topBar.addView(btnDone)

        val wv = WebView(this).apply {
            val cm = CookieManager.getInstance()
            cm.setAcceptCookie(true)
            cm.setAcceptThirdPartyCookies(this, true)
            settings.apply {
                javaScriptEnabled = true
                domStorageEnabled = true
                mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
                userAgentString = YoutubeWebViewPlayer.MOBILE_CHROME_UA
            }
            webChromeClient = WebChromeClient()
            webViewClient = WebViewClient()
            loadUrl("https://music.youtube.com")
        }
        loginWebView = wv

        root.addView(topBar, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT))
        root.addView(wv, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
        setContentView(root)
    }

    override fun onDestroy() {
        runCatching { CookieManager.getInstance().flush() }
        runCatching { loginWebView?.destroy() }
        loginWebView = null
        super.onDestroy()
    }
}
