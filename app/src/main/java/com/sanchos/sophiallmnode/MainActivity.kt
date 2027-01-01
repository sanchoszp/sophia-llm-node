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
import android.os.PowerManager
import android.provider.Settings
import android.widget.Button
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

class MainActivity : Activity() {

    private val handler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private lateinit var tvStatus: TextView
    private lateinit var tvHealth: TextView
    private lateinit var tvHub: TextView
    private lateinit var tvModels: TextView
    private lateinit var btnStorage: Button
    private lateinit var btnBattery: Button
    private lateinit var btnSdDownload: Button
    private lateinit var btnHyperDownload: Button

    private val refreshRunnable = object : Runnable {
        override fun run() {
            refreshUi()
            handler.postDelayed(this, 2000L)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#0D1117"))
            setPadding(36, 48, 36, 36)
        }

        val title = TextView(this).apply {
            text = "Sophia OS · All-in-One"
            textSize = 24f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.WHITE)
        }
        val subtitle = TextView(this).apply {
            text = "LiteRT-LM 0.21.0 + QNN 2.53.0 (:8770) · CyberGirl Hub (:8787)"
            textSize = 12f
            setTextColor(Color.parseColor("#8B949E"))
            setPadding(0, 4, 0, 20)
        }

        tvStatus = TextView(this).apply {
            text = "Checking..."
            textSize = 14f
            setTextColor(Color.parseColor("#58A6FF"))
            setBackgroundColor(Color.parseColor("#161B22"))
            setPadding(24, 18, 24, 18)
        }

        // Primary Sophia actions: Fullscreen Avatar + Dashboard :8787
        val sophiaRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 18, 0, 0)
        }
        val btnScreen = makeButton("Sophia Screen", "#7C3AED") {
            startActivity(Intent(this, SophiaScreenActivity::class.java))
        }
        val btnChat = makeButton("💬 Чат", "#2563EB") {
            startActivity(Intent(this, SophiaChatActivity::class.java))
        }
        val btnDash = makeButton(":8787", "#0F766E") {
            runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:8787"))) }
        }
        val btnYtLogin = makeButton("▶ YT", "#DC2626") {
            startActivity(Intent(this, YoutubeLoginActivity::class.java))
        }
        sophiaRow.addView(btnScreen, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1.15f).apply { marginEnd = 6 })
        sophiaRow.addView(btnChat, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.9f).apply { marginEnd = 6 })
        sophiaRow.addView(btnDash, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.75f).apply { marginEnd = 6 })
        sophiaRow.addView(btnYtLogin, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 0.7f))

        // Service controls
        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 12, 0, 12)
        }
        val btnStart = makeButton("Start", "#1F6FEB") {
            LlmNodeService.start(this)
            refreshUi()
        }
        val btnStop = makeButton("Stop", "#484F58") {
            LlmNodeService.stop(this)
            refreshUi()
        }
        val btnUnload = makeButton("Unload", "#9E2A2B") {
            LlmNodeService.unload(this)
            refreshUi()
        }
        val btnRestartHub = makeButton("Hub ↻", "#334155") {
            LlmNodeService.restartHub(this)
            refreshUi()
        }
        btnRow.addView(btnStart, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = 8 })
        btnRow.addView(btnStop, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = 8 })
        btnRow.addView(btnUnload, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = 8 })
        btnRow.addView(btnRestartHub, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))

        btnStorage = makeButton("Grant All Files Access (/sdcard/SophiaHub & Models)", "#D97706") {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName")))
                }.onFailure {
                    startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
                }
            }
        }

        btnBattery = makeButton("⚡ Allow Unrestricted Battery (24/7 Keep-Alive)", "#B45309") {
            runCatching {
                startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
            }.onFailure {
                runCatching { startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }
            }
        }

        btnSdDownload = makeButton("🎨 SD: Download AbsoluteReality + 4x Upscaler", "#6D28D9") {
            SdImageEngine.startDownloadAsync(true, SdImageEngine.MODEL_ABSOLUTE_REALITY)
            refreshUi()
        }

        btnHyperDownload = makeButton("⚡ SD: Download HyperSpire V5 (1.24 GB)", "#0F766E") {
            SdImageEngine.startDownloadAsync(true, SdImageEngine.MODEL_HYPERSPIRE_V5)
            refreshUi()
        }

        val prefs = getSharedPreferences(LlmNodeService.PREFS, Context.MODE_PRIVATE)
        val cbAuto = CheckBox(this).apply {
            text = "Auto-start on boot"
            setTextColor(Color.parseColor("#C9D1D9"))
            isChecked = prefs.getBoolean(LlmNodeService.KEY_AUTO_START, true)
            setOnCheckedChangeListener { _, checked ->
                prefs.edit().putBoolean(LlmNodeService.KEY_AUTO_START, checked).apply()
            }
        }

        tvHealth = TextView(this).apply {
            text = "LLM :8770 /health: waiting..."
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#C9D1D9"))
            setBackgroundColor(Color.parseColor("#161B22"))
            setPadding(24, 18, 24, 18)
        }

        tvHub = TextView(this).apply {
            text = "CyberGirl Hub :8787: waiting..."
            textSize = 11.5f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#A7F3D0"))
            setBackgroundColor(Color.parseColor("#111827"))
            setPadding(24, 18, 24, 18)
        }

        tvModels = TextView(this).apply {
            text = ""
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#8B949E"))
            setBackgroundColor(Color.parseColor("#161B22"))
            setPadding(24, 18, 24, 18)
        }

        root.addView(title)
        root.addView(subtitle)
        root.addView(tvStatus)
        root.addView(sophiaRow)
        root.addView(btnRow)
        root.addView(btnStorage, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = 10 })
        root.addView(btnBattery, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = 12 })
        root.addView(btnSdDownload, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = 8 })
        root.addView(btnHyperDownload, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = 12 })
        root.addView(cbAuto)
        root.addView(tvHealth, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = 14 })
        root.addView(tvHub, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = 12 })
        root.addView(tvModels, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = 12 })

        val scroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#0D1117"))
            addView(root)
        }
        setContentView(scroll)

        requestRuntimePermissions()
        if (!LlmNodeService.isRunning) {
            LlmNodeService.start(this)
        }
    }

    override fun onResume() {
        super.onResume()
        updateStorageButtonVisibility()
        handler.post(refreshRunnable)
    }

    override fun onPause() {
        super.onPause()
        handler.removeCallbacks(refreshRunnable)
    }

    override fun onDestroy() {
        io.shutdownNow()
        super.onDestroy()
    }

    private fun requestRuntimePermissions() {
        val perms = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            perms.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (Build.VERSION.SDK_INT <= 32 &&
            checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED
        ) {
            perms.add(Manifest.permission.READ_EXTERNAL_STORAGE)
        }
        if (perms.isNotEmpty()) {
            requestPermissions(perms.toTypedArray(), 101)
        }
    }

    private fun updateStorageButtonVisibility() {
        val granted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else true
        btnStorage.visibility = if (granted) Button.GONE else Button.VISIBLE

        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        val batteryExempt = pm?.isIgnoringBatteryOptimizations(packageName) == true
        btnBattery.visibility = if (batteryExempt) Button.GONE else Button.VISIBLE
    }

    private fun refreshUi() {
        tvStatus.text = if (LlmNodeService.isRunning) {
            "RUNNING · LLM ${LlmNodeService.lastUrl}\n${HubProcessManager.lastStatus} · Data: ${HubProcessManager.dataDirPath}"
        } else {
            "STOPPED · ${LlmNodeService.lastStatus}"
        }

        tvHub.text = "CyberGirl Hub (:8787) · ${if (HubProcessManager.isHubRunning) "ONLINE" else "OFFLINE"}\n" +
            "Data dir: ${HubProcessManager.dataDirPath}\n" +
            "Put config.json / skins/<name>/*.mp4 there\n\n" +
            HubProcessManager.tailLogs(6)

        val sdSt = SdImageEngine.statusJson(this)
        val absReady = sdSt.optBoolean("absolutereality_ready")
        val hyperReady = sdSt.optBoolean("hyperspire_v5_ready")
        val dlActive = sdSt.optBoolean("downloading")
        val dlModel = sdSt.optString("downloading_model")
        val sdSummary = buildString {
            append("SD NPU · AbsoluteReality: ")
            append(if (absReady) "READY" else "not downloaded")
            append(" · HyperSpire V5: ")
            append(if (hyperReady) "READY" else "not downloaded")
            append("\nEngine: ")
            append(if (sdSt.optBoolean("engine_binary_present")) "OK" else "missing")
            append(" · 4x Upscaler: ")
            append(if (sdSt.optBoolean("upscaler_ready")) sdSt.optString("upscaler_file") else "2x fallback")
            if (dlActive) {
                append("\nDownload ($dlModel): ${sdSt.optInt("download_progress")}% — ${sdSt.optString("download_status")}")
            }
        }
        btnSdDownload.text = when {
            dlActive && dlModel != SdImageEngine.MODEL_HYPERSPIRE_V5 -> "⏳ ${sdSt.optInt("download_progress")}% · ${sdSt.optString("download_status")}"
            absReady -> "✅ SD AbsoluteReality Ready (Re-check Upscaler)"
            else -> "🎨 SD: Download AbsoluteReality + 4x Upscaler"
        }
        btnHyperDownload.text = when {
            dlActive && dlModel == SdImageEngine.MODEL_HYPERSPIRE_V5 -> "⏳ ${sdSt.optInt("download_progress")}% · ${sdSt.optString("download_status")}"
            hyperReady -> "✅ SD HyperSpire V5 Ready"
            else -> "⚡ SD: Download HyperSpire V5 (1.24 GB)"
        }
        tvModels.text = "$sdSummary\n\nWatched LLM folders:\n/sdcard/SophiaModels\n/sdcard/Download\n\nFound LLM models:\n" +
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
