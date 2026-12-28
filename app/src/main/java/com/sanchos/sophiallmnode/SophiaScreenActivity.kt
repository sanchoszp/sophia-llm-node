package com.sanchos.sophiallmnode

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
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

class SophiaScreenActivity : Activity() {

    private val handler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private lateinit var rootFrame: FrameLayout
    private lateinit var videoView: VideoView
    private lateinit var imageView: ImageView
    private lateinit var orbView: SophiaOrbView
    private lateinit var hudContainer: LinearLayout
    private lateinit var tvClock: TextView
    private lateinit var tvWeather: TextView
    private lateinit var tvBadge: TextView
    private lateinit var tvAlert: TextView
    private lateinit var tvSubtitle: TextView
    private lateinit var controlsBar: LinearLayout

    private var wsClient: WsDeviceClient? = null

    // Native Gemini Live & Air-Raid Alert Audio (24kHz PCM out, 16kHz PCM mic in) + Wake Word
    private var voiceTrack: AudioTrack? = null
    private val trackLock = Any()
    private val micRunning = AtomicBoolean(false)
    private var micThread: Thread? = null
    @Volatile private var voiceSessionActive = false
    @Volatile private var wakeWordEnabled = true
    @Volatile private var lastVoiceRxMs = 0L
    private var speechRecognizer: SpeechRecognizer? = null
    private var wakeListening = false
    private lateinit var btnVoice: Button
    private lateinit var btnWake: Button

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
            textSize = 15f
            setTextColor(Color.parseColor("#F1F5F9"))
            setBackgroundColor(Color.parseColor("#880B1220"))
            setPadding(24, 16, 24, 16)
        }
        hudContainer.addView(tvSubtitle, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ))

        // Quick tap-to-toggle control bar
        controlsBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            visibility = View.GONE
            setPadding(0, 16, 0, 0)
        }
        btnVoice = makeHudBtn("🎙 Голос", "#0284C7") {
            toggleVoiceSession()
        }
        btnWake = makeHudBtn("👂 Авто", "#059669") {
            wakeWordEnabled = !wakeWordEnabled
            btnWake.text = if (wakeWordEnabled) "👂 Авто" else "🔇 Авто"
            if (wakeWordEnabled) scheduleWakeListen(400L) else stopWakeListen()
        }
        val bNight = makeHudBtn("Night", "#1E293B") {
            nightMode = !nightMode
            applyNightMode()
        }
        val bWeb = makeHudBtn(":8787", "#0F766E") {
            runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:8787"))) }
        }
        val bBack = makeHudBtn("← Node", "#334155") { finish() }
        listOf(btnVoice, btnWake, bNight, bWeb, bBack).forEach { b ->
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
        handler.post(pollTask)
        if (wakeWordEnabled && !voiceSessionActive) {
            scheduleWakeListen(1200L)
        }
    }

    override fun onPause() {
        super.onPause()
        handler.removeCallbacks(pollTask)
        stopWakeListen()
    }

    override fun onDestroy() {
        stopWakeListen()
        stopMicCapture()
        synchronized(trackLock) {
            runCatching { voiceTrack?.stop() }
            runCatching { voiceTrack?.release() }
            voiceTrack = null
        }
        wsClient?.stop()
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
        wsClient = WsDeviceClient(
            host = "127.0.0.1",
            port = 8787,
            path = "/ws/device",
            helloJson = {
                JSONObject().apply {
                    put("type", "hello")
                    put("device", "Sophia-S25")
                    put("sd_ok", true)
                    put("skins", JSONArray(discoverSkinNames()))
                    put("fw", "android-v2.0")
                }.toString()
            },
            onMessage = { raw ->
                handler.post { handleHubCommand(raw) }
            },
            onBinary = { frame ->
                handleHubAudioFrame(frame)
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
        wsClient?.start()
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
                        stopWakeListen()
                        startMicCapture()
                        btnVoice.text = "🔴 Стоп"
                        if (changed) refreshAvatarVisual()
                    }
                    "idle" -> {
                        voiceSessionActive = false
                        stopMicCapture()
                        btnVoice.text = "🎙 Голос"
                        if (changed) refreshAvatarVisual()
                        if (wakeWordEnabled) scheduleWakeListen(1200L)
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
        tvBadge.text = when {
            musicPlaying -> "SOPHIA · 🎵 DANCE · $currentSkin"
            voiceState != "idle" -> "SOPHIA · 🎙 $voiceState · $currentEmotion"
            else -> "SOPHIA · $currentEmotion · $effAct · $currentSkin"
        }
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

        val videoDirs = listOf(skinDir, clipsDir, animDir, defaultSkinDir, skinsRoot)
        val videoExts = setOf("mp4", "webm")
        val imageExts = setOf("jpg", "jpeg", "png", "webp")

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
        val skinImg = collectMatchingFiles(
            listOf(skinsRoot, skinDir, defaultSkinDir),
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

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == 4001 && grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
            if (wakeWordEnabled && !voiceSessionActive) scheduleWakeListen(800L)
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
            wsClient?.sendText(JSONObject().put("type", "session_stop").toString())
            btnVoice.text = "🎙 Голос"
            if (wakeWordEnabled) scheduleWakeListen(1200L)
        } else {
            stopWakeListen()
            voiceSessionActive = true
            wsClient?.sendText(JSONObject().put("type", "wake").toString())
            startMicCapture()
            btnVoice.text = "🔴 Стоп"
        }
    }

    private fun handleHubAudioFrame(frame: ByteArray) {
        if (frame.size <= 1) return
        val kind = frame[0].toInt() and 0xFF
        if (kind != 0x02 && kind != 0x03) return
        lastVoiceRxMs = System.currentTimeMillis()
        if (wakeListening) {
            handler.post { stopWakeListen() }
        }
        synchronized(trackLock) {
            try {
                var tr = voiceTrack
                if (tr == null || tr.state != AudioTrack.STATE_INITIALIZED) {
                    val sampleRate = 24000
                    val minBuf = AudioTrack.getMinBufferSize(
                        sampleRate,
                        AudioFormat.CHANNEL_OUT_MONO,
                        AudioFormat.ENCODING_PCM_16BIT,
                    ).coerceAtLeast(8192)
                    tr = AudioTrack.Builder()
                        .setAudioAttributes(
                            AudioAttributes.Builder()
                                .setUsage(AudioAttributes.USAGE_MEDIA)
                                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                                .build()
                        )
                        .setAudioFormat(
                            AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(sampleRate)
                                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                                .build()
                        )
                        .setBufferSizeInBytes(minBuf * 2)
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .build()
                    tr.play()
                    voiceTrack = tr
                } else if (tr.playState != AudioTrack.PLAYSTATE_PLAYING) {
                    tr.play()
                }
                tr.write(frame, 1, frame.size - 1)
            } catch (e: Exception) {
                Log.w("SophiaScreen", "AudioTrack write error: ${e.message}")
            }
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
                        wsClient?.sendBinary(out)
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

    private val wakeRestartRunnable = Runnable { startWakeListenNow() }

    private fun scheduleWakeListen(delayMs: Long) {
        handler.removeCallbacks(wakeRestartRunnable)
        if (!wakeWordEnabled || voiceSessionActive) return
        handler.postDelayed(wakeRestartRunnable, delayMs)
    }

    private fun stopWakeListen() {
        handler.removeCallbacks(wakeRestartRunnable)
        wakeListening = false
        runCatching { speechRecognizer?.cancel() }
        runCatching { speechRecognizer?.destroy() }
        speechRecognizer = null
    }

    private fun startWakeListenNow() {
        if (!wakeWordEnabled || voiceSessionActive || !hasMicPermission()) return
        // Avoid triggering wake word while Sophia or an air-raid alert is speaking
        if (System.currentTimeMillis() - lastVoiceRxMs < 3500L) {
            scheduleWakeListen(2000L)
            return
        }
        if (!SpeechRecognizer.isRecognitionAvailable(this)) return
        stopWakeListen()
        try {
            val sr = SpeechRecognizer.createSpeechRecognizer(this)
            speechRecognizer = sr
            wakeListening = true
            sr.setRecognitionListener(object : RecognitionListener {
                override fun onReadyForSpeech(params: Bundle?) {}
                override fun onBeginningOfSpeech() {}
                override fun onRmsChanged(rmsdB: Float) {}
                override fun onBufferReceived(buffer: ByteArray?) {}
                override fun onEndOfSpeech() {}
                override fun onError(error: Int) {
                    wakeListening = false
                    if (wakeWordEnabled && !voiceSessionActive) scheduleWakeListen(1500L)
                }
                override fun onResults(results: Bundle?) {
                    wakeListening = false
                    if (checkWakeBundle(results)) return
                    if (wakeWordEnabled && !voiceSessionActive) scheduleWakeListen(600L)
                }
                override fun onPartialResults(partialResults: Bundle?) {
                    checkWakeBundle(partialResults)
                }
                override fun onEvent(eventType: Int, params: Bundle?) {}
            })
            val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                putExtra(RecognizerIntent.EXTRA_LANGUAGE, "ru-RU")
                putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 3)
            }
            sr.startListening(intent)
        } catch (e: Exception) {
            wakeListening = false
            scheduleWakeListen(3000L)
        }
    }

    private fun checkWakeBundle(b: Bundle?): Boolean {
        val list = b?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION) ?: return false
        for (raw in list) {
            val low = raw.lowercase(Locale.US)
            if (low.contains("софи") || low.contains("софі") || low.contains("sophia") || low.contains("софья") || low.contains("соня")) {
                stopWakeListen()
                voiceSessionActive = true
                tvSubtitle.text = "🎙 Слушаю тебя..."
                wsClient?.sendText(JSONObject().put("type", "wake").toString())
                startMicCapture()
                btnVoice.text = "🔴 Стоп"
                return true
            }
        }
        return false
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
                        tvSubtitle.text = thought.take(180)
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

    private fun makeHudBtn(label: String, colorHex: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 12f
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
