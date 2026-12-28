package com.sanchos.sophiallmnode

import android.app.Activity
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

    @Volatile private var currentSkin = "default"
    @Volatile private var currentEmotion = "neutral"
    @Volatile private var currentActivity = "auto"
    @Volatile private var nightMode = false
    @Volatile private var alertActive = false
    @Volatile private var alertTitle = ""
    @Volatile private var currentMediaPath: String? = null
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

        // Layer 3: Hardware H.264/HEVC VideoView (60 fps local skins)
        videoView = VideoView(this).apply {
            visibility = View.GONE
            setOnPreparedListener { mp ->
                mp.isLooping = true
                mp.setVolume(0f, 0f)
                start()
            }
            setOnErrorListener { _, _, _ ->
                visibility = View.GONE
                orbView.visibility = View.VISIBLE
                true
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
        val bBack = makeHudBtn("← Node", "#334155") { finish() }
        val bWeb = makeHudBtn("Web :8787", "#0F766E") {
            runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:8787"))) }
        }
        val bNight = makeHudBtn("Night", "#1E293B") {
            nightMode = !nightMode
            applyNightMode()
        }
        val bEmo = makeHudBtn("Mood", "#7C3AED") {
            val nextIdx = (emotionsCycle.indexOf(currentEmotion) + 1) % emotionsCycle.size
            currentEmotion = emotionsCycle[nextIdx]
            refreshAvatarVisual()
        }
        listOf(bBack, bWeb, bNight, bEmo).forEach { b ->
            controlsBar.addView(b, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = 10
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
    }

    override fun onResume() {
        super.onResume()
        applyFullscreen()
        handler.post(pollTask)
    }

    override fun onPause() {
        super.onPause()
        handler.removeCallbacks(pollTask)
    }

    override fun onDestroy() {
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
        val dirs = base.listFiles()?.filter { it.isDirectory }?.map { it.name }?.sorted() ?: emptyList()
        return if (dirs.isEmpty()) listOf("default") else dirs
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
                alertActive = j.optBoolean("active", false)
                alertTitle = j.optString("title", if (alertActive) "ПОВІТРЯНА ТРИВОГА" else "")
                tvAlert.text = "⚠ $alertTitle"
                tvAlert.visibility = if (alertActive) View.VISIBLE else View.GONE
                orbView.alertActive = alertActive
                orbView.invalidate()
            }
            "weather" -> {
                val desc = j.optString("desc", j.optString("condition", ""))
                val temp = j.optString("temp", "")
                if (temp.isNotEmpty() || desc.isNotEmpty()) {
                    tvWeather.text = "$temp $desc".trim()
                }
            }
            "subtitle", "text", "speech" -> {
                val t = j.optString("text", j.optString("value", "")).trim()
                if (t.isNotEmpty()) tvSubtitle.text = t
            }
        }
    }

    private fun refreshAvatarVisual() {
        tvBadge.text = "SOPHIA · $currentEmotion · $currentSkin · $currentActivity"
        orbView.emotion = currentEmotion
        orbView.invalidate()

        val candidate = findBestMediaFile()
        if (candidate == null) {
            currentMediaPath = null
            videoView.visibility = View.GONE
            imageView.visibility = View.GONE
            orbView.visibility = View.VISIBLE
            return
        }
        if (candidate.absolutePath == currentMediaPath) return
        currentMediaPath = candidate.absolutePath

        val nameLower = candidate.name.lowercase(Locale.US)
        if (nameLower.endsWith(".mp4") || nameLower.endsWith(".webm")) {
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

    private fun findBestMediaFile(): File? {
        val base = File(HubProcessManager.dataDirPath)
        val skinDir = File(File(base, "skins"), currentSkin)
        val defaultSkinDir = File(File(base, "skins"), "default")
        val clipsDir = File(base, "clips")

        val names = listOfNotNull(
            currentActivity.takeIf { it.isNotEmpty() && it != "auto" },
            currentEmotion,
            "idle",
            "neutral",
        )
        val exts = listOf("mp4", "webm", "jpg", "png")
        for (dir in listOf(skinDir, defaultSkinDir, clipsDir)) {
            if (!dir.exists()) continue
            for (n in names) {
                for (e in exts) {
                    val f = File(dir, "$n.$e")
                    if (f.isFile && f.length() > 1024L) return f
                }
            }
        }
        return null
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

                handler.post {
                    if (wText.isNotEmpty()) tvWeather.text = wText
                    if (thought.isNotEmpty()) {
                        tvSubtitle.text = thought.take(180)
                    } else if (mood.isNotEmpty()) {
                        tvSubtitle.text = mood
                    }
                    if (isAl != alertActive) {
                        alertActive = isAl
                        tvAlert.text = "⚠ ПОВІТРЯНА ТРИВОГА"
                        tvAlert.visibility = if (alertActive) View.VISIBLE else View.GONE
                        orbView.alertActive = alertActive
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
