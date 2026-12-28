package com.sanchos.sophiallmnode

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.ViewGroup
import android.widget.Button
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors
import org.json.JSONObject

class MainActivity : Activity() {

    private lateinit var tvStatus: TextView
    private lateinit var tvHealth: TextView
    private lateinit var tvModels: TextView
    private lateinit var btnStorage: Button
    private val handler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private val pollRunnable = object : Runnable {
        override fun run() {
            refreshUi()
            handler.postDelayed(this, 2500L)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 100)
            }
        }

        val pad = (18 * resources.displayMetrics.density).toInt()
        val gap = (10 * resources.displayMetrics.density).toInt()

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            setBackgroundColor(Color.parseColor("#111318"))
        }

        val title = TextView(this).apply {
            text = "Sophia LLM Node"
            textSize = 22f
            setTypeface(typeface, Typeface.BOLD)
            setTextColor(Color.parseColor("#E6EAF2"))
        }
        root.addView(title)

        val subtitle = TextView(this).apply {
            text = "Headless LiteRT-LM 0.21.0 + QNN 2.53.0 (port 8770)"
            textSize = 12f
            setTextColor(Color.parseColor("#8A94A6"))
            setPadding(0, 4, 0, gap * 2)
        }
        root.addView(subtitle)

        tvStatus = TextView(this).apply {
            textSize = 14f
            setTextColor(Color.parseColor("#7DD3FC"))
            setPadding(gap, gap, gap, gap)
            setBackgroundColor(Color.parseColor("#1B1F27"))
        }
        root.addView(tvStatus, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))

        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, gap, 0, 0)
        }
        val btnStart = makeButton("Start", "#1D4ED8") {
            LlmNodeService.start(this)
            handler.postDelayed({ refreshUi() }, 500L)
        }
        val btnStop = makeButton("Stop", "#374151") {
            LlmNodeService.stop(this)
            handler.postDelayed({ refreshUi() }, 500L)
        }
        val btnUnload = makeButton("Unload", "#7C2D12") {
            LlmNodeService.unload(this)
            handler.postDelayed({ refreshUi() }, 500L)
        }
        btnRow.addView(btnStart, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = gap / 2 })
        btnRow.addView(btnStop, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { marginStart = gap / 2; marginEnd = gap / 2 })
        btnRow.addView(btnUnload, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { marginStart = gap / 2 })
        root.addView(btnRow)

        val prefs = getSharedPreferences(LlmNodeService.PREFS, Context.MODE_PRIVATE)
        val cbAuto = CheckBox(this).apply {
            text = "Auto-start on boot"
            isChecked = prefs.getBoolean(LlmNodeService.KEY_AUTO_START, true)
            setTextColor(Color.parseColor("#CBD5E1"))
            setPadding(0, gap, 0, gap)
            setOnCheckedChangeListener { _, checked ->
                prefs.edit().putBoolean(LlmNodeService.KEY_AUTO_START, checked).apply()
            }
        }
        root.addView(cbAuto)

        btnStorage = makeButton("Grant All Files Access (/sdcard/Download)", "#0F766E") {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    val i = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
                        data = Uri.parse("package:$packageName")
                    }
                    startActivity(i)
                }.onFailure {
                    startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
                }
            }
        }
        root.addView(btnStorage, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { bottomMargin = gap })

        tvHealth = TextView(this).apply {
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#D1FAE5"))
            setPadding(gap, gap, gap, gap)
            setBackgroundColor(Color.parseColor("#141923"))
        }
        root.addView(tvHealth, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { bottomMargin = gap })

        tvModels = TextView(this).apply {
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#CBD5E1"))
            setPadding(gap, gap, gap, gap)
            setBackgroundColor(Color.parseColor("#1B1F27"))
        }
        root.addView(tvModels, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))

        val scroll = ScrollView(this).apply { addView(root) }
        setContentView(scroll)

        // Start service automatically if auto-start is enabled
        if (prefs.getBoolean(LlmNodeService.KEY_AUTO_START, true) && !LlmNodeService.isRunning) {
            LlmNodeService.start(this)
        }
    }

    override fun onResume() {
        super.onResume()
        updateStorageButtonVisibility()
        handler.post(pollRunnable)
    }

    override fun onPause() {
        handler.removeCallbacks(pollRunnable)
        super.onPause()
    }

    override fun onDestroy() {
        io.shutdownNow()
        super.onDestroy()
    }

    private fun updateStorageButtonVisibility() {
        val granted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else true
        btnStorage.visibility = if (granted) Button.GONE else Button.VISIBLE
    }

    private fun refreshUi() {
        tvStatus.text = if (LlmNodeService.isRunning) {
            "RUNNING · ${LlmNodeService.lastUrl}\n${LlmNodeService.lastStatus}"
        } else {
            "STOPPED · ${LlmNodeService.lastStatus}"
        }
        tvModels.text = "Watched folders:\n/sdcard/SophiaModels\n/sdcard/Download\n${getExternalFilesDir(null)?.absolutePath}\n\nFound models:\n" +
            findModelsSummary()

        if (!LlmNodeService.isRunning) {
            tvHealth.text = "/health: server stopped"
            return
        }
        io.execute {
            val txt = try {
                val conn = (URL("http://127.0.0.1:8770/health").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 800
                    readTimeout = 800
                }
                val body = conn.inputStream.bufferedReader().readText()
                conn.disconnect()
                val j = JSONObject(body)
                buildString {
                    appendLine("api: ${j.optString("api_version")}")
                    appendLine("model: ${j.opt("loaded_model")}")
                    appendLine("backend: ${j.optString("backend")}  ctx: ${j.optInt("max_context_tokens")}")
                    appendLine("RAM free: ${j.optInt("avail_ram_mb")} MB  bat: ${j.optInt("battery_pct")}%  therm: ${j.optString("thermal_status")}")
                    appendLine("last_ttft: ${j.optLong("last_ttft_ms")} ms  prefill: ${j.optDouble("last_prefill_tps")}  decode: ${j.optDouble("last_decode_tps")}")
                    val err = j.opt("last_init_error")
                    if (err != null && err != JSONObject.NULL) {
                        appendLine("ERROR: $err")
                    }
                }.trim()
            } catch (e: Exception) {
                "/health error: ${e.message}"
            }
            handler.post { tvHealth.text = txt }
        }
    }

    private fun findModelsSummary(): String {
        val dirs = listOfNotNull(
            File("/sdcard/SophiaModels"),
            File("/sdcard/Download"),
            getExternalFilesDir(null),
            filesDir,
        )
        val found = linkedSetOf<String>()
        for (d in dirs) {
            if (!d.exists()) continue
            d.walkTopDown().maxDepth(4)
                .filter { it.isFile && it.length() > 10_000_000L && it.name.endsWith(".litertlm", true) }
                .forEach { found.add("${it.name} (${it.length() / 1_000_000} MB)") }
        }
        return if (found.isEmpty()) "(none yet — put .litertlm in /sdcard/SophiaModels or /sdcard/Download)" else found.joinToString("\n")
    }

    private fun makeButton(label: String, colorHex: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.parseColor(colorHex))
            setOnClickListener { onClick() }
        }
}
