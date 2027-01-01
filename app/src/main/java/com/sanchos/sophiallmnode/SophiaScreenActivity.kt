package com.sanchos.sophiallmnode

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.BatteryManager
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.widget.Toast
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.VideoView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors
import kotlin.math.sin

class SophiaScreenActivity : Activity(), SensorEventListener {

    private val handler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private lateinit var rootFrame: FrameLayout
    private lateinit var videoView: VideoView
    private lateinit var imageView: ImageView
    private lateinit var orbView: SophiaOrbView
    private lateinit var neonBorderView: NeonBorderView
    private lateinit var quickPanel: LinearLayout
    private lateinit var tvPanelThreat: TextView
    private lateinit var tvPanelZoe: TextView
    private lateinit var tuyaContainer: LinearLayout
    private lateinit var hudContainer: LinearLayout
    private lateinit var tvClock: TextView
    private lateinit var tvWeather: TextView
    private lateinit var tvBadge: TextView
    private lateinit var tvAlert: TextView
    private lateinit var tvSubtitle: TextView
    private lateinit var controlsBar: LinearLayout

    // Push-to-talk 16kHz PCM mic in (24kHz Gemini Live + alert audio out lives 24/7 in SophiaDeviceBridge)
    private val micRunning = AtomicBoolean(false)
    private var micThread: Thread? = null
    @Volatile private var voiceSessionActive = false
    private lateinit var btnVoice: Button
    private lateinit var btnCam: Button
    private lateinit var ivCamPip: ImageView
    private var sensorManager: SensorManager? = null
    private var manualNightOverride = false
    private var faceDownSinceMs = 0L
    private var isFaceDownMuted = false
    @Volatile private var latestThreatText = "" 

    @Volatile private var currentSkin = "default"
    @Volatile private var currentEmotion = "neutral"
    @Volatile private var currentActivity = "auto"
    @Volatile private var nightMode = false
    @Volatile private var alertActive = false
    @Volatile private var alertTitle = ""
    @Volatile private var musicPlaying = false
    @Volatile private var musicTitle = ""
    @Volatile private var voiceState = "idle"
    @Volatile private var currentMediaPath: String? = null
    private var activePoolKey: String = ""
    private var activeClipPool: List<File> = emptyList()
    private var burnInTick = 0

    private val emotionsCycle = listOf("neutral", "happy", "loving", "wink", "surprised", "thinking", "sleepy")

    private val pollTask = object : Runnable {
        override fun run() {
            updateClockAndBurnIn()
            pollHubStatus()
            handler.postDelayed(this, 3000L)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        currentSkin = getSharedPreferences("sophia_screen_prefs", MODE_PRIVATE)
            .getString("active_skin", "default")?.trim()?.ifEmpty { "default" } ?: "default"
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        applyFullscreen()

        rootFrame = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#05070D"))
        }

        // Layer 1: Animated Cyberpunk Orb fallback
        orbView = SophiaOrbView(this)
        rootFrame.addView(orbView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))

        // Layer 2: Static Image fallback
        imageView = ImageView(this).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            visibility = View.GONE
        }
        rootFrame.addView(imageView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))

        // Layer 3: Hardware H.264/HEVC VideoView (60 fps local P4-style clips & skins)
        videoView = VideoView(this).apply {
            visibility = View.GONE
            setOnPreparedListener { mp ->
                mp.isLooping = activeClipPool.size <= 1
                mp.setVolume(0f, 0f)
                start()
            }
            setOnCompletionListener {
                if (activeClipPool.size > 1) {
                    playNextClipFromPool()
                } else {
                    start()
                }
            }
            setOnErrorListener { _, _, _ ->
                if (activeClipPool.size > 1) {
                    playNextClipFromPool()
                    true
                } else {
                    visibility = View.GONE
                    orbView.visibility = View.VISIBLE
                    true
                }
            }
        }
        val videoLp = FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
            Gravity.CENTER,
        )
        rootFrame.addView(videoView, videoLp)

        // Layer 3.5: Audio-reactive neon edge glow when music is playing
        neonBorderView = NeonBorderView(this)
        rootFrame.addView(neonBorderView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))

        // Layer 4: Minimal AMOLED-safe HUD overlay
        hudContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(36, 48, 36, 36)
        }

        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        tvClock = TextView(this).apply {
            text = "00:00"
            textSize = 36f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#E6F4FF"))
            setShadowLayer(8f, 0f, 2f, Color.BLACK)
        }
        tvWeather = TextView(this).apply {
            text = ""
            textSize = 15f
            setTextColor(Color.parseColor("#93C5FD"))
            setPadding(24, 0, 0, 0)
            setShadowLayer(6f, 0f, 1f, Color.BLACK)
        }
        topRow.addView(tvClock)
        topRow.addView(tvWeather)
        hudContainer.addView(topRow)

        tvBadge = TextView(this).apply {
            text = "SOPHIA · neutral · default"
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#67E8F9"))
            setPadding(0, 6, 0, 0)
        }
        hudContainer.addView(tvBadge)

        tvAlert = TextView(this).apply {
            text = ""
            textSize = 16f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.parseColor("#CCDC2626"))
            setPadding(20, 10, 20, 10)
            visibility = View.GONE
        }
        hudContainer.addView(tvAlert, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply { topMargin = 14 })

        val spacer = View(this)
        hudContainer.addView(spacer, LinearLayout.LayoutParams(1, 0, 1f))

        tvSubtitle = TextView(this).apply {
            text = "Подключение к CyberGirl Hub (:8787)..."
            textSize = 14.5f
            setLineSpacing(4f, 1.05f)
            setTextColor(Color.parseColor("#F1F5F9"))
            setBackgroundColor(Color.parseColor("#880B1220"))
            setPadding(24, 16, 24, 16)
        }
        val subtitleScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
            addView(tvSubtitle, FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
            ))
        }
        val maxSubHeight = (resources.displayMetrics.heightPixels * 0.34f).toInt().coerceAtLeast(240)
        hudContainer.addView(subtitleScroll, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply {
            // Keep HUD balanced while allowing full scrollable ThoughtStream text without truncation
            gravity = Gravity.BOTTOM
        })
        subtitleScroll.viewTreeObserver.addOnGlobalLayoutListener {
            if (subtitleScroll.height > maxSubHeight) {
                val lp = subtitleScroll.layoutParams
                if (lp.height != maxSubHeight) {
                    lp.height = maxSubHeight
                    subtitleScroll.layoutParams = lp
                }
            }
        }

        // Quick tap-to-toggle control bar
        controlsBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            visibility = View.GONE
            setPadding(0, 16, 0, 0)
        }
        btnVoice = makeHudBtn("🎙 Голос", "#0284C7") {
            toggleVoiceSession()
        }
        btnCam = makeHudBtn("📷 Кам", "#475569") {
            toggleFrontCamera()
        }
        val bChat = makeHudBtn("💬 Чат", "#2563EB") {
            startActivity(Intent(this, SophiaChatActivity::class.java))
        }
        val bPanel = makeHudBtn("⚡ Панель", "#7C3AED") {
            toggleQuickPanel()
        }
        val bNight = makeHudBtn("Night", "#1E293B") {
            manualNightOverride = true
            nightMode = !nightMode
            applyNightMode()
        }
        val bWeb = makeHudBtn(":8787", "#0F766E") {
            runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:8787"))) }
        }
        val bBack = makeHudBtn("←", "#334155") { finish() }
        listOf(btnVoice, bChat, btnCam, bPanel, bNight, bWeb, bBack).forEach { b ->
            controlsBar.addView(b, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = 8
            })
        }
        hudContainer.addView(controlsBar)

        rootFrame.addView(hudContainer, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))

        rootFrame.setOnClickListener {
            controlsBar.visibility = if (controlsBar.visibility == View.VISIBLE) View.GONE else View.VISIBLE
            applyFullscreen()
        }

        // Layer 5: Translucent AMOLED Quick Panel (Threats + ZOE + Tuya)
        ivCamPip = ImageView(this).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            setBackgroundColor(Color.parseColor("#CC0F172A"))
            setPadding(4, 4, 4, 4)
            visibility = View.GONE
            setOnClickListener { toggleFrontCamera() }
        }
        val pipW = (112 * resources.displayMetrics.density).toInt()
        val pipH = (148 * resources.displayMetrics.density).toInt()
        val pipMargin = (14 * resources.displayMetrics.density).toInt()
        rootFrame.addView(ivCamPip, FrameLayout.LayoutParams(pipW, pipH).apply {
            gravity = Gravity.TOP or Gravity.END
            topMargin = pipMargin * 2
            marginEnd = pipMargin
        })

        quickPanel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#EB090F1E"))
            setPadding(36, 56, 36, 36)
            visibility = View.GONE
        }
        val panelHeader = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val panelTitle = TextView(this).apply {
            text = "⚡ ПАНЕЛЬ СОФИИ (S25)"
            textSize = 16f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#38BDF8"))
        }
        val panelClose = makeHudBtn("✕ Закрыть", "#334155") {
            quickPanel.visibility = View.GONE
        }
        panelHeader.addView(panelTitle, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        panelHeader.addView(panelClose)
        quickPanel.addView(panelHeader)

        tvPanelThreat = TextView(this).apply {
            text = "🛡️ @eyes_everywhere_ua: ожидание сводки..."
            textSize = 13.5f
            setTextColor(Color.parseColor("#FDE68A"))
            setPadding(0, 20, 0, 12)
        }
        quickPanel.addView(tvPanelThreat)

        tvPanelZoe = TextView(this).apply {
            text = "💡 График ЗОЭ: загрузка..."
            textSize = 13f
            setTextColor(Color.parseColor("#CBD5E1"))
            setPadding(0, 0, 0, 16)
        }
        quickPanel.addView(tvPanelZoe)

        val tuyaHdr = TextView(this).apply {
            text = "🏠 УМНЫЙ ДОМ (TUYA)"
            textSize = 13f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#67E8F9"))
            setPadding(0, 8, 0, 10)
        }
        quickPanel.addView(tuyaHdr)

        tuyaContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val tuyaScroll = ScrollView(this).apply {
            addView(tuyaContainer)
        }
        quickPanel.addView(tuyaScroll, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            0,
            1f,
        ))
        rootFrame.addView(quickPanel, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
        ))

        sensorManager = getSystemService(Context.SENSOR_SERVICE) as? SensorManager

        setContentView(rootFrame)
        refreshAvatarVisual()
        connectWs()
        ensureMicPermission()
    }

    override fun onResume() {
        super.onResume()
        applyFullscreen()
        if (videoView.visibility == View.VISIBLE && !videoView.isPlaying && currentMediaPath != null) {
            runCatching { videoView.start() }
        } else if (currentMediaPath == null) {
            refreshAvatarVisual()
        }
        sensorManager?.let { sm ->
            sm.getDefaultSensor(Sensor.TYPE_LIGHT)?.let {
                sm.registerListener(this, it, SensorManager.SENSOR_DELAY_NORMAL)
            }
            sm.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)?.let {
                sm.registerListener(this, it, SensorManager.SENSOR_DELAY_NORMAL)
            }
        }
        handler.post(pollTask)
    }

    override fun onPause() {
        super.onPause()
        sensorManager?.unregisterListener(this)
        handler.removeCallbacks(pollTask)
    }

    override fun onDestroy() {
        FrontCameraBridge.stop()
        stopMicCapture()
        SophiaDeviceBridge.detachUiListener()
        runCatching { videoView.stopPlayback() }
        io.shutdownNow()
        super.onDestroy()
    }

    private fun applyFullscreen() {
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility = (
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                or View.SYSTEM_UI_FLAG_FULLSCREEN
                or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        )
    }

    private fun applyNightMode() {
        val lp = window.attributes
        lp.screenBrightness = if (nightMode) 0.08f else WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
        window.attributes = lp
        hudContainer.alpha = if (nightMode) 0.45f else 1.0f
        orbView.nightMode = nightMode
        orbView.invalidate()
    }

    private fun discoverSkinNames(): List<String> {
        val base = File(HubProcessManager.dataDirPath, "skins")
        val names = mutableSetOf<String>()
        base.listFiles()?.forEach { f ->
            if (f.isDirectory) {
                names.add(f.name)
            } else if (f.isFile && f.length() > 1024L) {
                val ext = f.extension.lowercase(Locale.US)
                if (ext in listOf("jpg", "jpeg", "png", "webp", "mp4", "webm")) {
                    names.add(f.nameWithoutExtension)
                }
            }
        }
        return if (names.isEmpty()) listOf("default") else names.sorted()
    }

    private fun connectWs() {
        SophiaDeviceBridge.attachUiListener(
            onMessage = { raw ->
                handler.post { handleHubCommand(raw) }
            },
            onState = { connected ->
                handler.post {
                    if (connected) {
                        tvBadge.text = "SOPHIA · $currentEmotion · $currentSkin · LIVE"
                    } else {
                        tvBadge.text = "SOPHIA · $currentEmotion · $currentSkin · waiting :8787"
                    }
                }
            },
        )
    }

    private fun handleHubCommand(raw: String) {
        val j = runCatching { JSONObject(raw) }.getOrNull() ?: return
        when (j.optString("type")) {
            "emotion" -> {
                val emo = j.optString("emotion", j.optString("value", "")).trim()
                if (emo.isNotEmpty()) {
                    currentEmotion = emo
                    refreshAvatarVisual()
                }
            }
            "skin" -> {
                val sk = j.optString("skin", j.optString("value", "")).trim()
                if (sk.isNotEmpty()) {
                    currentSkin = sk
                    getSharedPreferences("sophia_screen_prefs", MODE_PRIVATE)
                        .edit().putString("active_skin", sk).apply()
                    refreshAvatarVisual()
                }
            }
            "activity" -> {
                val act = j.optString("activity", j.optString("value", "")).trim()
                if (act.isNotEmpty()) {
                    currentActivity = act
                    refreshAvatarVisual()
                }
            }
            "display" -> {
                if (j.has("night")) {
                    nightMode = j.optBoolean("night", nightMode)
                    applyNightMode()
                }
                if (j.has("brightness")) {
                    val b = j.optInt("brightness", 100).coerceIn(5, 100)
                    val lp = window.attributes
                    lp.screenBrightness = b / 100f
                    window.attributes = lp
                }
            }
            "alert" -> {
                val nextAlert = j.optBoolean("active", false)
                alertTitle = j.optString("title", if (nextAlert) "ПОВІТРЯНА ТРИВОГА" else "")
                tvAlert.text = "⚠ $alertTitle"
                tvAlert.visibility = if (nextAlert) View.VISIBLE else View.GONE
                orbView.alertActive = nextAlert
                orbView.invalidate()
                if (nextAlert != alertActive) {
                    alertActive = nextAlert
                    refreshAvatarVisual()
                }
            }
            "status" -> {
                if (j.has("pc_music")) {
                    val m = j.optBoolean("pc_music", false)
                    if (m != musicPlaying) {
                        musicPlaying = m
                        refreshAvatarVisual()
                    }
                }
            }
            "music" -> {
                val m = j.optBoolean("playing", j.optBoolean("active", false))
                val t = j.optString("title", "")
                if (t.isNotEmpty()) musicTitle = t
                if (m != musicPlaying) {
                    musicPlaying = m
                    refreshAvatarVisual()
                }
            }
            "weather" -> {
                val desc = j.optString("desc", j.optString("condition", ""))
                val temp = j.optString("temp", "")
                if (temp.isNotEmpty() || desc.isNotEmpty()) {
                    tvWeather.text = "$temp $desc".trim()
                }
            }
            "state" -> {
                val st = j.optString("state", "idle").lowercase(Locale.US)
                val changed = st != voiceState
                voiceState = st
                when (st) {
                    "listening", "speaking", "thinking" -> {
                        voiceSessionActive = true
                        startMicCapture()
                        btnVoice.text = "🔴 Стоп"
                        if (changed) refreshAvatarVisual()
                    }
                    "idle" -> {
                        voiceSessionActive = false
                        stopMicCapture()
                        btnVoice.text = "🎙 Голос"
                        if (changed) refreshAvatarVisual()
                    }
                }
            }
            "thought" -> {
                val t = j.optString("text", "").trim()
                if (t.isNotEmpty()) tvSubtitle.text = t
            }
            "subtitle", "text", "speech" -> {
                val t = j.optString("text", j.optString("value", "")).trim()
                if (t.isNotEmpty()) tvSubtitle.text = t
            }
        }
    }

    private fun effectiveActivityName(): String {
        val raw = currentActivity.trim().lowercase(Locale.US)
        if (raw.isNotEmpty() && raw != "auto" && raw != "off") return raw
        val hour = java.util.Calendar.getInstance().get(java.util.Calendar.HOUR_OF_DAY)
        return when (hour) {
            in 0..6 -> "sleeping"
            in 7..9 -> "coffee"
            in 10..12 -> "desk_work"
            in 13..14 -> "cooking"
            in 15..17 -> "tinkering"
            in 18..20 -> "gaming"
            else -> "relax_sofa"
        }
    }

    private fun refreshAvatarVisual() {
        val effAct = effectiveActivityName()
        val batTag = batteryStatusTag()
        tvBadge.text = when {
            musicPlaying -> "SOPHIA · 🎵 DANCE · $currentSkin$batTag"
            voiceState != "idle" -> "SOPHIA · 🎙 $voiceState · $currentEmotion$batTag"
            else -> "SOPHIA · $currentEmotion · $effAct · $currentSkin$batTag"
        }
        neonBorderView.musicActive = musicPlaying
        neonBorderView.invalidate()
        orbView.emotion = currentEmotion
        orbView.invalidate()

        val (poolKey, pool) = findMatchingMediaPool(effAct)
        if (pool.isEmpty()) {
            activePoolKey = ""
            activeClipPool = emptyList()
            currentMediaPath = null
            videoView.visibility = View.GONE
            imageView.visibility = View.GONE
            orbView.visibility = View.VISIBLE
            return
        }

        val poolChanged = poolKey != activePoolKey || pool.map { it.absolutePath } != activeClipPool.map { it.absolutePath }
        activePoolKey = poolKey
        activeClipPool = pool

        // Keep playing the current clip if it already belongs to the active pool
        if (!poolChanged && currentMediaPath != null && pool.any { it.absolutePath == currentMediaPath }) {
            return
        }
        playNextClipFromPool()
    }

    private fun playNextClipFromPool() {
        val pool = activeClipPool
        if (pool.isEmpty()) return
        val next = if (pool.size == 1) {
            pool[0]
        } else {
            val others = pool.filter { it.absolutePath != currentMediaPath }
            if (others.isNotEmpty()) others.random() else pool.random()
        }
        playMediaFile(next)
    }

    private fun playMediaFile(candidate: File) {
        currentMediaPath = candidate.absolutePath
        val ext = candidate.extension.lowercase(Locale.US)
        if (ext == "mp4" || ext == "webm") {
            orbView.visibility = View.GONE
            imageView.visibility = View.GONE
            videoView.visibility = View.VISIBLE
            videoView.setVideoPath(candidate.absolutePath)
            videoView.start()
        } else {
            val bmp = BitmapFactory.decodeFile(candidate.absolutePath)
            if (bmp != null) {
                orbView.visibility = View.GONE
                videoView.visibility = View.GONE
                imageView.visibility = View.VISIBLE
                imageView.setImageBitmap(bmp)
            }
        }
    }

    private fun isDanceFilename(baseLower: String): Boolean {
        return listOf("dance", "dancing", "music", "party", "vibe", "dj", "club").any { p ->
            matchesPrefix(baseLower, p)
        }
    }

    private fun matchesPrefix(baseLower: String, prefix: String): Boolean {
        if (baseLower == prefix) return true
        if (!baseLower.startsWith(prefix)) return false
        val next = baseLower[prefix.length]
        return next == '_' || next == '-' || next == ' ' || next.isDigit()
    }

    private fun collectMatchingFiles(
        dirs: List<File>,
        prefixes: List<String>,
        allowedExts: Set<String>,
    ): List<File> {
        val seenNames = LinkedHashSet<String>()
        val out = mutableListOf<File>()
        for (dir in dirs) {
            if (!dir.exists() || !dir.isDirectory) continue
            val files = dir.listFiles()?.sortedBy { it.name.lowercase(Locale.US) } ?: continue
            for (f in files) {
                if (!f.isFile || f.length() <= 1024L) continue
                val ext = f.extension.lowercase(Locale.US)
                if (ext !in allowedExts) continue
                val baseLower = f.nameWithoutExtension.lowercase(Locale.US)
                if (prefixes.any { p -> matchesPrefix(baseLower, p) }) {
                    val key = f.name.lowercase(Locale.US)
                    if (seenNames.add(key)) out.add(f)
                }
            }
        }
        return out
    }

    private fun findMatchingMediaPool(effAct: String): Pair<String, List<File>> {
        val base = File(HubProcessManager.dataDirPath)
        val skinsRoot = File(base, "skins")
        val skinDir = File(skinsRoot, currentSkin)
        val defaultSkinDir = File(skinsRoot, "default")
        val clipsDir = File(base, "clips")
        val animDir = File(base, "anim")

        val videoExts = setOf("mp4", "webm")
        val imageExts = setOf("jpg", "jpeg", "png", "webp")
        val isCustomSkin = currentSkin.isNotBlank() && !currentSkin.equals("default", ignoreCase = true)
        val customSkinHasVideos = isCustomSkin && skinDir.exists() && skinDir.isDirectory &&
            (skinDir.listFiles()?.any { it.isFile && it.length() > 1024L && it.extension.lowercase(Locale.US) in videoExts } == true)
        // Strict skin isolation: when a custom skin folder has its own videos, NEVER mix in default/clips/anim!
        val videoDirs = if (customSkinHasVideos) {
            listOf(skinDir)
        } else {
            listOf(skinDir, clipsDir, animDir, defaultSkinDir, skinsRoot)
        }

        // 1. Music playing -> ESP32-P4 dance clips mode!
        if (musicPlaying) {
            val dancePrefixes = listOf("dance", "dancing", "music", "party", "vibe", "dj", "club")
            val danceVideos = collectMatchingFiles(videoDirs, dancePrefixes, videoExts)
            if (danceVideos.isNotEmpty()) return "music_dance" to danceVideos
        }

        // 2. Active voice interaction (speaking / listening / thinking)
        if (voiceState != "idle") {
            val voicePrefixes = when (voiceState) {
                "speaking" -> listOf("speaking", "talk", "talking", "voice", "chat")
                "listening" -> listOf("listening", "listen")
                "thinking" -> listOf("thinking", "think", "ponder")
                else -> emptyList()
            }
            if (voicePrefixes.isNotEmpty()) {
                val voiceVideos = collectMatchingFiles(videoDirs, voicePrefixes, videoExts)
                if (voiceVideos.isNotEmpty()) return "voice_$voiceState" to voiceVideos
            }
        }

        // 3. Air-raid alert clips if present
        if (alertActive) {
            val alertVideos = collectMatchingFiles(
                videoDirs,
                listOf("alert", "alarm", "worried", "scared", "danger"),
                videoExts,
            )
            if (alertVideos.isNotEmpty()) return "alert" to alertVideos
        }

        // 4. Explicit non-neutral emotion clips
        val emoLower = currentEmotion.trim().lowercase(Locale.US)
        if (emoLower.isNotEmpty() && emoLower != "neutral") {
            val emoPrefixes = when (emoLower) {
                "loving" -> listOf("loving", "love", "heart", "kiss", "flirt", "blush")
                "happy" -> listOf("happy", "smile", "joy", "laugh", "cheer")
                "wink" -> listOf("wink", "flirt", "playful")
                "surprised" -> listOf("surprised", "surprise", "shock", "wow")
                "thinking" -> listOf("thinking", "think", "hmm", "ponder")
                "sleepy" -> listOf("sleepy", "tired", "yawn", "sleep", "sleeping", "cozy")
                "sad" -> listOf("sad", "cry", "upset")
                "angry" -> listOf("angry", "mad", "annoyed")
                else -> listOf(emoLower)
            }
            val emoVideos = collectMatchingFiles(videoDirs, emoPrefixes, videoExts)
            if (emoVideos.isNotEmpty()) return "emo_$emoLower" to emoVideos
        }

        // 5. Apartment activity clips (coffee, desk_work, balcony, cooking, gaming, etc.)
        val actPrefixes = when (effAct) {
            "desk_work" -> listOf("desk_work", "desk", "coding", "work", "pc", "computer", "typing")
            "coffee" -> listOf("coffee", "tea", "morning", "drink", "cafe")
            "cooking" -> listOf("cooking", "cook", "kitchen", "eat", "food")
            "reading" -> listOf("reading", "read", "book", "study", "cozy")
            "gaming" -> listOf("gaming", "game", "play", "controller")
            "relax_sofa" -> listOf("relax_sofa", "cozy", "sofa", "relax", "couch", "chill", "lounge")
            "balcony" -> listOf("balcony", "window", "rain", "city", "night", "cozy")
            "tinkering" -> listOf("tinkering", "solder", "drone", "workshop", "tech", "fix")
            "workout" -> listOf("workout", "yoga", "sport", "gym", "stretch", "fitness")
            "sleeping" -> listOf("sleeping", "sleep", "bed", "nap", "night", "cozy")
            else -> listOf(effAct)
        }
        val actVideos = collectMatchingFiles(videoDirs, actPrefixes, videoExts)
        if (actVideos.isNotEmpty()) return "act_$effAct" to actVideos

        // 6. Idle / neutral video clips
        val idleVideos = collectMatchingFiles(
            videoDirs,
            listOf("idle", "neutral", "default", "stand", "wait", "blink"),
            videoExts,
        )
        if (idleVideos.isNotEmpty()) return "idle" to idleVideos

        // 7. Any non-dance video clips in clips/anim/skins so we never fall back to orb smiley when clips exist
        val allVideos = mutableListOf<File>()
        val seen = LinkedHashSet<String>()
        for (dir in videoDirs) {
            if (!dir.exists() || !dir.isDirectory) continue
            dir.listFiles()?.sortedBy { it.name.lowercase(Locale.US) }?.forEach { f ->
                if (f.isFile && f.length() > 1024L && f.extension.lowercase(Locale.US) in videoExts) {
                    if (seen.add(f.name.lowercase(Locale.US))) allVideos.add(f)
                }
            }
        }
        if (allVideos.isNotEmpty()) {
            val nonDance = allVideos.filterNot { isDanceFilename(it.nameWithoutExtension.lowercase(Locale.US)) }
            val chosen = if (nonDance.isNotEmpty()) nonDance else allVideos
            return "any_video" to chosen
        }

        // 8. Static skin image fallback (supports both skins/<name>.jpg and skins/<name>/*.jpg)
        val imgDirs = if (isCustomSkin && skinDir.exists()) listOf(skinDir, skinsRoot) else listOf(skinsRoot, skinDir, defaultSkinDir)
        val skinImg = collectMatchingFiles(
            imgDirs,
            listOf(currentSkin.lowercase(Locale.US), effAct, emoLower, "idle", "neutral", "default"),
            imageExts,
        )
        if (skinImg.isNotEmpty()) return "skin_img" to listOf(skinImg[0])

        val anyImg = skinsRoot.listFiles()?.firstOrNull {
            it.isFile && it.length() > 1024L && it.extension.lowercase(Locale.US) in imageExts
        }
        if (anyImg != null) return "any_img" to listOf(anyImg)

        return "" to emptyList()
    }


    private fun hasMicPermission(): Boolean {
        return checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
    }

    private fun ensureMicPermission() {
        if (!hasMicPermission()) {
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 4001)
        }
    }

    private fun toggleVoiceSession() {
        if (!hasMicPermission()) {
            ensureMicPermission()
            return
        }
        if (voiceSessionActive) {
            voiceSessionActive = false
            stopMicCapture()
            SophiaDeviceBridge.sendText(JSONObject().put("type", "session_stop").toString())
            btnVoice.text = "🎙 Голос"
        } else {
            voiceSessionActive = true
            SophiaDeviceBridge.sendText(JSONObject().put("type", "wake").toString())
            startMicCapture()
            btnVoice.text = "🔴 Стоп"
        }
    }

    private fun startMicCapture() {
        if (!hasMicPermission()) return
        if (!micRunning.compareAndSet(false, true)) return
        micThread = Thread({
            val sampleRate = 16000
            val minBuf = AudioRecord.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            ).coerceAtLeast(3200)
            var rec: AudioRecord? = null
            try {
                rec = AudioRecord(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                    sampleRate,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    minBuf * 2,
                )
                if (rec.state != AudioRecord.STATE_INITIALIZED) {
                    Log.w("SophiaScreen", "AudioRecord failed to initialize")
                    return@Thread
                }
                rec.startRecording()
                val chunkBytes = 640 // 20ms @ 16kHz s16le mono
                val frame = ByteArray(1 + chunkBytes)
                frame[0] = 0x01
                while (micRunning.get()) {
                    val read = rec.read(frame, 1, chunkBytes)
                    if (read > 0) {
                        val out = if (read == chunkBytes) frame.copyOf() else frame.copyOf(1 + read)
                        SophiaDeviceBridge.sendBinary(out)
                    }
                }
            } catch (e: Exception) {
                Log.w("SophiaScreen", "AudioRecord error: ${e.message}")
            } finally {
                runCatching { rec?.stop() }
                runCatching { rec?.release() }
                micRunning.set(false)
            }
        }, "sophia-mic-pcm").apply {
            isDaemon = true
            start()
        }
    }

    private fun stopMicCapture() {
        micRunning.set(false)
        micThread = null
    }

    private fun updateClockAndBurnIn() {
        tvClock.text = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date())
        burnInTick++
        if (burnInTick % 15 == 0) {
            val dx = ((burnInTick / 15) % 5 - 2) * 4f
            val dy = (((burnInTick / 15) / 5) % 3 - 1) * 4f
            hudContainer.translationX = dx
            hudContainer.translationY = dy
        }
    }

    private fun pollHubStatus() {
        io.execute {
            try {
                val conn = (URL("http://127.0.0.1:8787/api/status").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 900
                    readTimeout = 900
                }
                val body = conn.inputStream.bufferedReader().readText()
                conn.disconnect()
                val j = JSONObject(body)
                val thought = j.optString("last_thought", "").trim()
                val mood = j.optString("living_mood", "").trim()
                val weatherObj = j.optJSONObject("weather")
                val wText = if (weatherObj != null) {
                    val c = weatherObj.optString("city", "")
                    val t = weatherObj.opt("temp_c")?.toString() ?: ""
                    val d = weatherObj.optString("condition", "")
                    listOf(c, if (t.isNotEmpty()) "${t}°C" else "", d).filter { it.isNotEmpty() }.joinToString(" · ")
                } else ""
                val alertObj = j.optJSONObject("alert")
                val isAl = alertObj?.optBoolean("active", false) ?: false
                val ltObj = j.optJSONObject("latest_threat")
                if (ltObj != null) {
                    val ltSum = ltObj.optString("summary", "").trim()
                    val ltZone = ltObj.optString("zone", "").trim()
                    if (ltSum.isNotEmpty()) {
                        latestThreatText = if (ltZone.isNotEmpty()) "$ltZone: $ltSum" else ltSum
                    }
                }
                val musicObj = j.optJSONObject("music")
                val isHubMusic = musicObj?.optBoolean("playing", false) ?: false
                val mTitle = musicObj?.optString("title", "")?.trim() ?: ""
                var devAct = ""
                var devEmo = ""
                var devSkin = ""
                val devs = j.optJSONArray("devices")
                if (devs != null && devs.length() > 0) {
                    val d0 = devs.optJSONObject(0)
                    if (d0 != null) {
                        devAct = d0.optString("activity", "").trim()
                        devEmo = d0.optString("emotion", "").trim()
                        devSkin = d0.optString("skin", "").trim()
                    }
                }

                handler.post {
                    if (wText.isNotEmpty()) tvWeather.text = wText
                    if (isHubMusic && mTitle.isNotEmpty()) {
                        tvSubtitle.text = "🎵 $mTitle"
                    } else if (thought.isNotEmpty()) {
                        tvSubtitle.text = thought
                    } else if (mood.isNotEmpty()) {
                        tvSubtitle.text = mood
                    }
                    var needVisualRefresh = false
                    if (isAl != alertActive) {
                        alertActive = isAl
                        tvAlert.text = "⚠ ПОВІТРЯНА ТРИВОГА"
                        tvAlert.visibility = if (alertActive) View.VISIBLE else View.GONE
                        orbView.alertActive = alertActive
                        needVisualRefresh = true
                    }
                    if (isHubMusic != musicPlaying) {
                        musicPlaying = isHubMusic
                        musicTitle = mTitle
                        needVisualRefresh = true
                    }
                    if (devAct.isNotEmpty() && devAct != currentActivity) {
                        currentActivity = devAct
                        needVisualRefresh = true
                    }
                    if (devEmo.isNotEmpty() && devEmo != currentEmotion) {
                        currentEmotion = devEmo
                        needVisualRefresh = true
                    }
                    if (devSkin.isNotEmpty() && devSkin != currentSkin) {
                        currentSkin = devSkin
                        needVisualRefresh = true
                    }
                    if (needVisualRefresh) {
                        refreshAvatarVisual()
                    }
                }
            } catch (_: Exception) {
                // Hub still starting or stopped
            }
        }
    }

    private fun batteryStatusTag(): String {
        val intent = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return ""
        val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
        val pct = (level * 100) / scale
        val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
        return when {
            charging -> " · ⚡$pct%"
            pct in 1..25 -> " · 🔋$pct%"
            else -> ""
        }
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) {}

    override fun onSensorChanged(event: SensorEvent?) {
        if (event == null) return
        when (event.sensor.type) {
            Sensor.TYPE_LIGHT -> {
                if (!manualNightOverride && !isFaceDownMuted) {
                    val lux = event.values[0]
                    if (lux < 8f && !nightMode) {
                        nightMode = true
                        applyNightMode()
                    } else if (lux > 25f && nightMode) {
                        nightMode = false
                        applyNightMode()
                    }
                }
            }
            Sensor.TYPE_ACCELEROMETER -> {
                val z = event.values[2]
                val now = System.currentTimeMillis()
                if (z < -8.0f) {
                    if (faceDownSinceMs == 0L) faceDownSinceMs = now
                    if (!isFaceDownMuted && now - faceDownSinceMs > 1200L) {
                        isFaceDownMuted = true
                        val lp = window.attributes
                        lp.screenBrightness = 0.01f
                        window.attributes = lp
                        if (musicPlaying) {
                            io.execute {
                                runCatching {
                                    val c = (URL("http://127.0.0.1:8770/v1/audio/music/pause").openConnection() as HttpURLConnection).apply {
                                        requestMethod = "POST"
                                        connectTimeout = 800
                                        readTimeout = 1500
                                    }
                                    c.responseCode
                                    c.disconnect()
                                }
                            }
                        }
                    }
                } else {
                    faceDownSinceMs = 0L
                    if (isFaceDownMuted && z > -4.0f) {
                        isFaceDownMuted = false
                        applyNightMode()
                    }
                }
            }
        }
    }

    private fun startFrontCameraWithPreview() {
        btnCam.text = "⏳ Кам"
        FrontCameraBridge.start(
            this,
            onFrame = { jpg, orientation ->
                val raw = runCatching { BitmapFactory.decodeByteArray(jpg, 0, jpg.size) }.getOrNull() ?: return@start
                val bmp = if (orientation != 0) {
                    val m = Matrix().apply { postRotate(orientation.toFloat()) }
                    runCatching { android.graphics.Bitmap.createBitmap(raw, 0, 0, raw.width, raw.height, m, true) }.getOrDefault(raw)
                } else {
                    raw
                }
                handler.post {
                    if (FrontCameraBridge.isRunning()) {
                        ivCamPip.setImageBitmap(bmp)
                        ivCamPip.visibility = View.VISIBLE
                    }
                }
            },
            onState = { active, err ->
                handler.post {
                    btnCam.text = if (active) "🟢 Кам" else "📷 Кам"
                    if (!active) {
                        ivCamPip.visibility = View.GONE
                        ivCamPip.setImageDrawable(null)
                    }
                    if (!err.isNullOrBlank()) {
                        Toast.makeText(this, err, Toast.LENGTH_SHORT).show()
                    }
                }
            },
        )
    }

    private fun toggleFrontCamera() {
        if (FrontCameraBridge.isRunning()) {
            FrontCameraBridge.stop()
            btnCam.text = "📷 Кам"
            ivCamPip.visibility = View.GONE
            return
        }
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.CAMERA), 4002)
            return
        }
        startFrontCameraWithPreview()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == 4002) {
            if (grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
                startFrontCameraWithPreview()
            } else {
                Toast.makeText(this, "Нужно разрешение на камеру", Toast.LENGTH_SHORT).show()
            }
        }
    }

    private fun toggleQuickPanel() {
        if (quickPanel.visibility == View.VISIBLE) {
            quickPanel.visibility = View.GONE
            return
        }
        quickPanel.visibility = View.VISIBLE
        tvPanelThreat.text = if (latestThreatText.isNotEmpty()) {
            "🛡️ @eyes_everywhere_ua: $latestThreatText"
        } else {
            "🛡️ @eyes_everywhere_ua: чисто / нет свежих сводок"
        }
        loadQuickPanelData()
    }

    private fun loadQuickPanelData() {
        io.execute {
            // 1. Fetch live ZOE today schedule from hub
            var zoeLine = "💡 График ЗОЭ: загрузка..."
            runCatching {
                val zc = (URL("http://127.0.0.1:8787/api/zoe/schedule").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 2500
                    readTimeout = 8000
                }
                val ztxt = zc.inputStream.bufferedReader().readText()
                zc.disconnect()
                val rep = JSONObject(ztxt).optString("report", "").trim()
                if (rep.isNotBlank()) zoeLine = rep
            }.onFailure {
                zoeLine = "💡 График ЗОЭ: нет связи с хабом"
            }

            handler.post {
                tvPanelZoe.text = zoeLine
                if (tuyaContainer.childCount == 0) {
                    tuyaContainer.addView(TextView(this).apply {
                        text = "⏳ Загружаю устройства Tuya..."
                        textSize = 13f
                        setTextColor(Color.parseColor("#94A3B8"))
                    })
                }
            }

            // 2. Fetch Tuya devices from local hub (LAN probe across 20+ devices can take 4-10s)
            data class PanelTuyaDev(
                val id: String,
                val name: String,
                val isOn: Boolean,
                val dpCode: String,
                val online: Boolean,
                val lanReady: Boolean,
            )
            val devices = mutableListOf<PanelTuyaDev>()
            var fetchErr: String? = null
            try {
                val conn = (URL("http://127.0.0.1:8787/api/tuya/devices").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 3000
                    readTimeout = 18000
                }
                val txt = conn.inputStream.bufferedReader().readText()
                conn.disconnect()
                val j = JSONObject(txt)
                val arr = j.optJSONArray("devices")
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        val d = arr.optJSONObject(i) ?: continue
                        val id = d.optString("id", "").trim()
                        val name = d.optString("name", id).trim()
                        val on = d.optBoolean("is_on", d.optBoolean("on", false))
                        val dp = d.optString("switch_code", "switch_1").ifBlank { "switch_1" }
                        val online = d.optBoolean("online", false)
                        val lanReady = d.optBoolean("lan_ready", false)
                        if (id.isNotEmpty()) {
                            devices.add(PanelTuyaDev(id, name, on, dp, online, lanReady))
                        }
                    }
                }
            } catch (e: Exception) {
                fetchErr = e.message ?: "timeout"
            }

            val sorted = devices.sortedWith(
                compareByDescending<PanelTuyaDev> { it.lanReady }
                    .thenByDescending { it.online }
                    .thenBy { it.name.lowercase() }
            ).take(20)

            handler.post {
                tvPanelZoe.text = zoeLine
                tuyaContainer.removeAllViews()
                if (sorted.isEmpty()) {
                    tuyaContainer.addView(TextView(this).apply {
                        text = if (fetchErr != null) {
                            "Ошибка загрузки Tuya: $fetchErr"
                        } else {
                            "Нет устройств Tuya (проверь локальный список в :8787)"
                        }
                        textSize = 13f
                        setTextColor(Color.parseColor("#94A3B8"))
                    })
                } else {
                    for (dev in sorted) {
                        var stateOn = dev.isOn
                        val dot = when {
                            stateOn -> "🟢"
                            dev.lanReady || dev.online -> "⚪"
                            else -> "🔴"
                        }
                        val suffix = when {
                            dev.lanReady -> " [LAN]"
                            dev.online -> ""
                            else -> " (офлайн)"
                        }
                        val btn = makeHudBtn("$dot ${dev.name}$suffix", if (stateOn) "#0F766E" else "#1E293B") {
                            val nextOn = !stateOn
                            stateOn = nextOn
                            io.execute {
                                runCatching {
                                    val c = (URL("http://127.0.0.1:8787/api/tuya/toggle").openConnection() as HttpURLConnection).apply {
                                        requestMethod = "POST"
                                        doOutput = true
                                        connectTimeout = 3000
                                        readTimeout = 8000
                                        setRequestProperty("Content-Type", "application/json")
                                    }
                                    val body = JSONObject()
                                        .put("device_id", dev.id)
                                        .put("dp_code", dev.dpCode)
                                        .put("on", nextOn)
                                        .toString()
                                    c.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
                                    c.responseCode
                                    c.disconnect()
                                }
                                handler.post { loadQuickPanelData() }
                            }
                        }
                        tuyaContainer.addView(btn, LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.MATCH_PARENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                        ).apply { bottomMargin = 10 })
                    }
                }
            }
        }
    }

    private fun makeHudBtn(label: String, colorHex: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            maxLines = 1
            textSize = 11.5f
            setPadding(8, 6, 8, 6)
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.parseColor(colorHex))
            setOnClickListener { onClick() }
        }
}

class SophiaOrbView(ctx: Context) : View(ctx) {
    var emotion: String = "neutral"
    var nightMode: Boolean = false
    var alertActive: Boolean = false
    private var phase: Float = 0f

    private val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 8f
    }
    private val eyePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    private val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 14f
        color = Color.parseColor("#EF4444")
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val cx = width / 2f
        val cy = height / 2f
        val baseR = (minOf(width, height) * 0.24f).coerceAtLeast(80f)
        val pulse = (sin(phase.toDouble()) * 8.0).toFloat()

        val primaryColor = when {
            alertActive -> Color.parseColor("#EF4444")
            emotion == "loving" -> Color.parseColor("#EC4899")
            emotion == "happy" || emotion == "wink" -> Color.parseColor("#22D3EE")
            emotion == "thinking" -> Color.parseColor("#A78BFA")
            emotion == "sleepy" -> Color.parseColor("#64748B")
            else -> Color.parseColor("#38BDF8")
        }

        val alphaMult = if (nightMode) 90 else 230
        ringPaint.color = primaryColor
        ringPaint.alpha = alphaMult
        canvas.drawCircle(cx, cy, baseR + pulse, ringPaint)

        ringPaint.alpha = alphaMult / 3
        canvas.drawCircle(cx, cy, baseR * 1.18f - pulse * 0.6f, ringPaint)

        // Expressive cyberpunk eyes
        eyePaint.color = primaryColor
        eyePaint.alpha = alphaMult
        val eyeOffsetX = baseR * 0.38f
        val eyeY = cy - baseR * 0.08f
        val eyeW = baseR * 0.22f
        val eyeH = when (emotion) {
            "sleepy" -> baseR * 0.06f
            "happy", "loving" -> baseR * 0.16f
            "surprised" -> baseR * 0.30f
            else -> baseR * 0.24f
        }
        val leftRect = RectF(cx - eyeOffsetX - eyeW / 2, eyeY - eyeH / 2, cx - eyeOffsetX + eyeW / 2, eyeY + eyeH / 2)
        val rightH = if (emotion == "wink") baseR * 0.05f else eyeH
        val rightRect = RectF(cx + eyeOffsetX - eyeW / 2, eyeY - rightH / 2, cx + eyeOffsetX + eyeW / 2, eyeY + rightH / 2)
        canvas.drawRoundRect(leftRect, 18f, 18f, eyePaint)
        canvas.drawRoundRect(rightRect, 18f, 18f, eyePaint)

        if (alertActive) {
            canvas.drawRect(8f, 8f, width - 8f, height - 8f, borderPaint)
        }

        phase += 0.06f
        postInvalidateDelayed(45L)
    }
}


class NeonBorderView(ctx: Context) : View(ctx) {
    @Volatile var musicActive: Boolean = false
    private var phase: Float = 0f
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 10f
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (!musicActive) return
        val beat = LanApiServer.musicBeatEnergy.coerceIn(0f, 1f)
        val pulse = 0.35f + 0.65f * ((sin(phase.toDouble()).toFloat() + 1f) * 0.5f)
        val energy = (beat * 1.4f).coerceIn(0.2f, 1f) * pulse
        paint.strokeWidth = 8f + energy * 14f
        paint.color = if (sin(phase.toDouble()) >= 0.0) Color.parseColor("#00F0FF") else Color.parseColor("#FF2AB8")
        paint.alpha = (60 + energy * 175).toInt().coerceIn(40, 235)
        canvas.drawRect(4f, 4f, width - 4f, height - 4f, paint)
        phase += 0.14f
        postInvalidateDelayed(40L)
    }
}
