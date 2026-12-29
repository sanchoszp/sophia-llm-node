package com.sanchos.sophiallmnode

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.util.LruCache
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewOutlineProvider
import android.view.Window
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

class SophiaChatActivity : Activity() {

    private data class ChatMsg(
        val id: Long,
        val role: String,
        val text: String,
        val timeStr: String,
        val dateStr: String,
        val imageFile: String?,
        val replyToId: Long?,
        val replyPreview: String?,
        val isVoice: Boolean,
        val source: String,
    )

    companion object {
        private const val HUB_BASE = "http://127.0.0.1:8787"
        private const val PREFS_NAME = "sophia_chat_prefs"
        private const val KEY_AUTO_VOICE = "auto_voice"
        private const val REQ_AUDIO = 4102

        // Telegram Dark palette
        private const val COL_BG = 0xFF0E1621.toInt()
        private const val COL_BAR = 0xFF17212B.toInt()
        private const val COL_DIVIDER = 0xFF0B121A.toInt()
        private const val COL_BUBBLE_OUT = 0xFF2B5278.toInt()
        private const val COL_BUBBLE_IN = 0xFF182533.toInt()
        private const val COL_TEXT_PRIMARY = 0xFFF5F7FA.toInt()
        private const val COL_TEXT_SECONDARY = 0xFF7E91A5.toInt()
        private const val COL_ACCENT = 0xFF5EB5F7.toInt()
        private const val COL_SEND_BG = 0xFF5288C1.toInt()
        private const val COL_TIME_OUT = 0xFF8ABAE4.toInt()
        private const val COL_TIME_IN = 0xFF6C7883.toInt()
        private const val COL_ONLINE = 0xFF4ADE80.toInt()
        private const val COL_RECORD_RED = 0xFFEF4444.toInt()
    }

    private val handler = Handler(Looper.getMainLooper())
    private val netPool = Executors.newFixedThreadPool(3)
    private val ttsPool = Executors.newSingleThreadExecutor()

    private val imgCache = object : LruCache<String, Bitmap>(24 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.byteCount
    }

    private val messages = mutableListOf<ChatMsg>()
    private var lastRenderedDate: String = ""
    private var baseStatusSubtitle: String = "онлайн · локально"

    // Reply state
    private var replyToId: Long? = null
    private var replyPreviewText: String? = null
    private var replySenderName: String? = null

    // Voice recording state (manual tap-to-record, never always-on)
    private val isRecording = AtomicBoolean(false)
    private var recordThread: Thread? = null
    private var recordStartMs = 0L
    private var isSending = false
    private var autoVoice = false

    // Active TTS playback
    @Volatile
    private var activeAudioTrack: AudioTrack? = null

    // UI references
    private lateinit var ivAvatar: ImageView
    private lateinit var tvSubtitle: TextView
    private lateinit var tvAutoVoiceBtn: TextView
    private lateinit var scrollView: ScrollView
    private lateinit var chatList: LinearLayout
    private lateinit var fabScrollDown: TextView
    private lateinit var typingRow: LinearLayout
    private lateinit var tvTypingText: TextView
    private lateinit var commandTray: LinearLayout
    private lateinit var replyBar: LinearLayout
    private lateinit var tvReplyAuthor: TextView
    private lateinit var tvReplySnippet: TextView
    private lateinit var etInput: EditText
    private lateinit var btnAction: TextView
    private lateinit var recordingBanner: LinearLayout
    private lateinit var tvRecordingTimer: TextView

    private var typingDotStep = 0
    private var typingBaseLabel = "София печатает"
    private val typingAnimTask = object : Runnable {
        override fun run() {
            if (typingRow.visibility != View.VISIBLE) return
            typingDotStep = (typingDotStep + 1) % 4
            val dots = ".".repeat(typingDotStep.coerceAtLeast(1))
            tvTypingText.text = "$typingBaseLabel$dots"
            tvSubtitle.text = "${typingBaseLabel.lowercase(Locale.getDefault())}$dots"
            handler.postDelayed(this, 420L)
        }
    }

    private val recordTimerTask = object : Runnable {
        override fun run() {
            if (!isRecording.get()) return
            val sec = ((System.currentTimeMillis() - recordStartMs) / 1000L).coerceAtLeast(0L)
            val m = sec / 60L
            val s = sec % 60L
            val t = String.format(Locale.US, "%d:%02d", m, s)
            tvRecordingTimer.text = "● Запись голоса $t — нажмите 🎙 чтобы отправить"
            tvSubtitle.text = "запись голоса $t..."
            handler.postDelayed(this, 250L)
        }
    }

    private fun dp(v: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

    private fun dpF(v: Float): Float =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, resources.displayMetrics)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = COL_BAR
        window.navigationBarColor = COL_BAR
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)

        autoVoice = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).getBoolean(KEY_AUTO_VOICE, false)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(COL_BG)
        }

        // 1. Telegram-style Top Action Bar
        root.addView(buildTopBar())
        root.addView(makeDivider())

        // 2. Chat area with wallpaper + messages + floating scroll-down button
        val chatFrame = FrameLayout(this)
        chatFrame.addView(
            TelegramWallpaperView(this),
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        chatList = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(10), dp(10), dp(10), dp(12))
        }

        typingRow = buildTypingIndicatorRow()

        scrollView = ScrollView(this).apply {
            isFillViewport = false
            overScrollMode = View.OVER_SCROLL_ALWAYS
            addView(
                chatList,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.WRAP_CONTENT,
                ),
            )
            setOnScrollChangeListener { _, _, _, _, _ ->
                val child = getChildAt(0)
                if (child != null) {
                    val distFromBottom = child.bottom - (height + scrollY)
                    fabScrollDown.visibility = if (distFromBottom > dp(160)) View.VISIBLE else View.GONE
                }
            }
        }
        chatFrame.addView(
            scrollView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        fabScrollDown = TextView(this).apply {
            text = "↓"
            textSize = 18f
            gravity = Gravity.CENTER
            setTextColor(COL_TEXT_PRIMARY)
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(0xE617212B.toInt())
                setStroke(dp(1), 0xFF2B3B4E.toInt())
            }
            visibility = View.GONE
            setOnClickListener { scrollToBottom(true) }
        }
        chatFrame.addView(
            fabScrollDown,
            FrameLayout.LayoutParams(dp(42), dp(42), Gravity.BOTTOM or Gravity.END).apply {
                marginEnd = dp(14)
                bottomMargin = dp(14)
            },
        )

        root.addView(chatFrame, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))

        // 3. Slash command tray (collapsible)
        commandTray = buildCommandTray()
        root.addView(commandTray)

        // 4. Reply preview bar (collapsible)
        replyBar = buildReplyBar()
        root.addView(replyBar)

        // 5. Voice recording banner (collapsible)
        recordingBanner = buildRecordingBanner()
        root.addView(recordingBanner)

        // 6. Bottom input bar
        root.addView(makeDivider())
        root.addView(buildInputBar())

        setContentView(root)

        loadAvatarBitmap()
        loadInitialMessages()
    }

    private fun makeDivider(): View = View(this).apply {
        setBackgroundColor(COL_DIVIDER)
        layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(1))
    }

    private fun buildTopBar(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(COL_BAR)
            setPadding(dp(6), dp(8), dp(8), dp(8))
            minimumHeight = dp(58)
        }

        val btnBack = TextView(this).apply {
            text = "←"
            textSize = 22f
            gravity = Gravity.CENTER
            setTextColor(COL_TEXT_PRIMARY)
            setOnClickListener { finish() }
        }
        bar.addView(btnBack, LinearLayout.LayoutParams(dp(42), dp(42)))

        // Circular Avatar + online dot
        val avatarWrap = FrameLayout(this)
        ivAvatar = ImageView(this).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(0xFF2B5278.toInt())
            }
            outlineProvider = object : ViewOutlineProvider() {
                override fun getOutline(view: View, outline: Outline) {
                    outline.setOval(0, 0, view.width, view.height)
                }
            }
            clipToOutline = true
        }
        avatarWrap.addView(ivAvatar, FrameLayout.LayoutParams(dp(40), dp(40)))

        val onlineDot = View(this).apply {
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(COL_ONLINE)
                setStroke(dp(2), COL_BAR)
            }
        }
        avatarWrap.addView(
            onlineDot,
            FrameLayout.LayoutParams(dp(12), dp(12), Gravity.BOTTOM or Gravity.END),
        )
        bar.addView(avatarWrap, LinearLayout.LayoutParams(dp(42), dp(42)).apply {
            marginStart = dp(2)
            marginEnd = dp(10)
        })

        // Name + status subtitle
        val titleCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val tvName = TextView(this).apply {
            text = "София"
            textSize = 16.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(COL_TEXT_PRIMARY)
            maxLines = 1
        }
        tvSubtitle = TextView(this).apply {
            text = "подключение к локальному ядру..."
            textSize = 12.5f
            setTextColor(COL_TEXT_SECONDARY)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        titleCol.addView(tvName)
        titleCol.addView(tvSubtitle)
        bar.addView(titleCol, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))

        // Auto-voice toggle button
        tvAutoVoiceBtn = TextView(this).apply {
            text = if (autoVoice) "🔊" else "🔇"
            textSize = 18f
            gravity = Gravity.CENTER
            setOnClickListener {
                autoVoice = !autoVoice
                getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean(KEY_AUTO_VOICE, autoVoice)
                    .apply()
                text = if (autoVoice) "🔊" else "🔇"
                if (!autoVoice) stopTtsPlayback()
                Toast.makeText(
                    this@SophiaChatActivity,
                    if (autoVoice) "Автоозвучка Silero включена" else "Автоозвучка выключена",
                    Toast.LENGTH_SHORT,
                ).show()
            }
        }
        bar.addView(tvAutoVoiceBtn, LinearLayout.LayoutParams(dp(40), dp(40)))

        // Quick Selfie button (1 tap -> /selfie on local NPU)
        val btnSelfie = TextView(this).apply {
            text = "📸"
            textSize = 18f
            gravity = Gravity.CENTER
            setOnClickListener {
                if (!isSending) {
                    sendMessageText("/selfie", isVoice = false)
                }
            }
        }
        bar.addView(btnSelfie, LinearLayout.LayoutParams(dp(40), dp(40)))

        return bar
    }

    private fun buildTypingIndicatorRow(): LinearLayout {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.START
            setPadding(dp(2), dp(4), dp(48), dp(6))
            visibility = View.GONE
        }
        val bubble = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = makeBubbleDrawable(isOutgoing = false)
            setPadding(dp(14), dp(10), dp(14), dp(10))
        }
        tvTypingText = TextView(this).apply {
            text = "София печатает..."
            textSize = 14f
            setTextColor(COL_ACCENT)
        }
        bubble.addView(tvTypingText)
        row.addView(bubble)
        return row
    }

    private fun buildCommandTray(): LinearLayout {
        val tray = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(COL_BAR)
            setPadding(dp(12), dp(6), dp(12), dp(6))
            visibility = View.GONE
        }
        val cmds = listOf(
            Triple("/selfie", "📸 Селфи Софии (Hexagon NPU)", true),
            Triple("/img ", "🎨 Нарисовать картинку (NPU)", false),
            Triple("/status", "⚡ Статус локального ядра и моделей", true),
            Triple("/clear", "🧹 Очистить ленту чата", true),
        )
        for ((cmd, desc, immediate) in cmds) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(8), dp(9), dp(8), dp(9))
                setOnClickListener {
                    commandTray.visibility = View.GONE
                    if (immediate) {
                        sendMessageText(cmd, isVoice = false)
                    } else {
                        etInput.setText(cmd)
                        etInput.setSelection(cmd.length)
                        etInput.requestFocus()
                        showKeyboard()
                    }
                }
            }
            val tvCmd = TextView(this).apply {
                text = cmd.trim()
                textSize = 14f
                typeface = Typeface.MONOSPACE
                setTextColor(COL_ACCENT)
                setPadding(0, 0, dp(12), 0)
            }
            val tvDesc = TextView(this).apply {
                text = desc
                textSize = 13.5f
                setTextColor(COL_TEXT_SECONDARY)
            }
            row.addView(tvCmd)
            row.addView(tvDesc)
            tray.addView(row)
        }
        return tray
    }

    private fun buildReplyBar(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(COL_BAR)
            setPadding(dp(12), dp(8), dp(10), dp(8))
            visibility = View.GONE
        }
        val stripe = View(this).apply {
            setBackgroundColor(COL_ACCENT)
        }
        bar.addView(stripe, LinearLayout.LayoutParams(dp(3), dp(34)).apply { marginEnd = dp(10) })

        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        tvReplyAuthor = TextView(this).apply {
            textSize = 13f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(COL_ACCENT)
            maxLines = 1
        }
        tvReplySnippet = TextView(this).apply {
            textSize = 13f
            setTextColor(COL_TEXT_SECONDARY)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        col.addView(tvReplyAuthor)
        col.addView(tvReplySnippet)
        bar.addView(col, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))

        val btnCancel = TextView(this).apply {
            text = "✕"
            textSize = 16f
            gravity = Gravity.CENTER
            setTextColor(COL_TEXT_SECONDARY)
            setOnClickListener { clearReply() }
        }
        bar.addView(btnCancel, LinearLayout.LayoutParams(dp(36), dp(36)))
        return bar
    }

    private fun buildRecordingBanner(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(0xFF2B1419.toInt())
            setPadding(dp(14), dp(8), dp(12), dp(8))
            visibility = View.GONE
        }
        tvRecordingTimer = TextView(this).apply {
            text = "● Запись голоса 0:00..."
            textSize = 13.5f
            setTextColor(0xFFFCA5A5.toInt())
        }
        bar.addView(tvRecordingTimer, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        val btnCancelRec = TextView(this).apply {
            text = "Отмена"
            textSize = 13f
            setTextColor(COL_TEXT_SECONDARY)
            setPadding(dp(10), dp(4), dp(4), dp(4))
            setOnClickListener { cancelVoiceRecording() }
        }
        bar.addView(btnCancelRec)
        return bar
    }

    private fun buildInputBar(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.BOTTOM
            setBackgroundColor(COL_BAR)
            setPadding(dp(6), dp(6), dp(8), dp(8))
        }

        // Slash command button [/]
        val btnSlash = TextView(this).apply {
            text = "/"
            textSize = 17f
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
            setTextColor(COL_TEXT_SECONDARY)
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dpF(8f)
                setStroke(dp(1), 0xFF3A4B5C.toInt())
                setColor(Color.TRANSPARENT)
            }
            setOnClickListener {
                commandTray.visibility =
                    if (commandTray.visibility == View.VISIBLE) View.GONE else View.VISIBLE
            }
        }
        bar.addView(btnSlash, LinearLayout.LayoutParams(dp(34), dp(34)).apply {
            marginStart = dp(4)
            marginEnd = dp(6)
            bottomMargin = dp(4)
        })

        // Multi-line message input
        etInput = EditText(this).apply {
            hint = "Сообщение..."
            setHintTextColor(COL_TIME_IN)
            setTextColor(COL_TEXT_PRIMARY)
            textSize = 16f
            background = null
            maxLines = 4
            isVerticalScrollBarEnabled = true
            setPadding(dp(6), dp(8), dp(8), dp(8))
            imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    updateActionButtonState()
                }
            })
        }
        bar.addView(etInput, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))

        // Dynamic Send / Mic button
        btnAction = TextView(this).apply {
            text = "🎙"
            textSize = 18f
            gravity = Gravity.CENTER
            setTextColor(Color.WHITE)
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(0xFF22303F.toInt())
            }
            setOnClickListener {
                val txt = etInput.text.toString().trim()
                if (txt.isNotEmpty()) {
                    etInput.setText("")
                    commandTray.visibility = View.GONE
                    sendMessageText(txt, isVoice = false)
                } else {
                    toggleVoiceRecording()
                }
            }
        }
        bar.addView(btnAction, LinearLayout.LayoutParams(dp(42), dp(42)).apply {
            marginStart = dp(6)
        })

        return bar
    }

    private fun updateActionButtonState() {
        val hasText = etInput.text.toString().trim().isNotEmpty()
        val bg = btnAction.background as? GradientDrawable
        when {
            isRecording.get() -> {
                btnAction.text = "⏹"
                bg?.setColor(COL_RECORD_RED)
            }
            hasText -> {
                btnAction.text = "➤"
                bg?.setColor(COL_SEND_BG)
            }
            else -> {
                btnAction.text = "🎙"
                bg?.setColor(0xFF22303F.toInt())
            }
        }
    }

    private fun makeBubbleDrawable(isOutgoing: Boolean): GradientDrawable {
        val r = dpF(17f)
        val tail = dpF(4f)
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            setColor(if (isOutgoing) COL_BUBBLE_OUT else COL_BUBBLE_IN)
            cornerRadii = if (isOutgoing) {
                floatArrayOf(r, r, r, r, tail, tail, r, r)
            } else {
                floatArrayOf(r, r, r, r, r, r, tail, tail)
            }
        }
    }

    private fun formatDateDivider(dateStr: String): String {
        val sdf = SimpleDateFormat("yyyy-MM-dd", Locale.US)
        val today = sdf.format(Date())
        if (dateStr == today) return "Сегодня"
        val cal = Calendar.getInstance()
        cal.add(Calendar.DAY_OF_YEAR, -1)
        if (dateStr == sdf.format(cal.time)) return "Вчера"
        return runCatching {
            val d = sdf.parse(dateStr) ?: return dateStr
            SimpleDateFormat("d MMMM", Locale("ru")).format(d)
        }.getOrDefault(dateStr)
    }

    private fun renderAllMessages() {
        chatList.removeAllViews()
        lastRenderedDate = ""
        for (m in messages) {
            appendMessageView(m)
        }
        chatList.addView(typingRow)
        scrollToBottom(false)
    }

    private fun appendMessageAndRender(msg: ChatMsg) {
        if (messages.any { it.id == msg.id }) return
        messages.add(msg)
        chatList.removeView(typingRow)
        appendMessageView(msg)
        chatList.addView(typingRow)
        scrollToBottom(true)
    }

    private fun appendMessageView(msg: ChatMsg) {
        if (msg.dateStr.isNotEmpty() && msg.dateStr != lastRenderedDate) {
            lastRenderedDate = msg.dateStr
            val dividerWrap = LinearLayout(this).apply {
                gravity = Gravity.CENTER_HORIZONTAL
                setPadding(0, dp(8), 0, dp(8))
            }
            val pill = TextView(this).apply {
                text = formatDateDivider(msg.dateStr)
                textSize = 12f
                setTextColor(0xFFD0DCE8.toInt())
                background = GradientDrawable().apply {
                    shape = GradientDrawable.RECTANGLE
                    cornerRadius = dpF(14f)
                    setColor(0xAA182533.toInt())
                }
                setPadding(dp(12), dp(4), dp(12), dp(4))
            }
            dividerWrap.addView(pill)
            chatList.addView(dividerWrap)
        }

        if (msg.role == "system") {
            val sysWrap = LinearLayout(this).apply {
                gravity = Gravity.CENTER_HORIZONTAL
                setPadding(dp(18), dp(4), dp(18), dp(6))
                tag = msg.id
            }
            val tvSys = TextView(this).apply {
                text = msg.text
                textSize = 12.5f
                gravity = Gravity.CENTER
                setTextColor(0xFF94A3B8.toInt())
                background = GradientDrawable().apply {
                    shape = GradientDrawable.RECTANGLE
                    cornerRadius = dpF(12f)
                    setColor(0x99182533.toInt())
                }
                setPadding(dp(12), dp(6), dp(12), dp(6))
            }
            sysWrap.addView(tvSys)
            chatList.addView(sysWrap)
            return
        }

        val isOut = msg.role == "user"
        val maxBubbleW = (resources.displayMetrics.widthPixels * if (isOut) 0.80f else 0.83f).toInt()

        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = if (isOut) Gravity.END else Gravity.START
            setPadding(
                if (isOut) dp(42) else dp(2),
                dp(2),
                if (isOut) dp(2) else dp(38),
                dp(5),
            )
            tag = msg.id
        }

        val bubble = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = makeBubbleDrawable(isOut)
            val hasImg = !msg.imageFile.isNullOrBlank()
            setPadding(
                if (hasImg) dp(5) else dp(12),
                if (hasImg) dp(5) else dp(8),
                if (hasImg) dp(5) else dp(12),
                dp(7),
            )
            setOnLongClickListener {
                showMessageContextMenu(msg)
                true
            }
        }

        // Reply quote inside bubble
        if (!msg.replyPreview.isNullOrBlank()) {
            val qBox = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setBackgroundColor(if (isOut) 0x33102438 else 0x332B5278)
                setPadding(dp(6), dp(4), dp(8), dp(4))
            }
            val qStripe = View(this).apply {
                setBackgroundColor(COL_ACCENT)
            }
            qBox.addView(qStripe, LinearLayout.LayoutParams(dp(2), LinearLayout.LayoutParams.MATCH_PARENT).apply {
                marginEnd = dp(6)
            })
            val tvQ = TextView(this).apply {
                text = msg.replyPreview
                textSize = 12.5f
                setTextColor(0xFFC5D8EC.toInt())
                maxLines = 2
                ellipsize = TextUtils.TruncateAt.END
            }
            qBox.addView(tvQ)
            bubble.addView(
                qBox,
                LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                    bottomMargin = dp(5)
                },
            )
        }

        // Inline photo for /selfie and /img
        if (!msg.imageFile.isNullOrBlank()) {
            val imgW = (resources.displayMetrics.widthPixels * 0.68f).toInt()
            val imgH = (imgW * 1.25f).toInt()
            val iv = ImageView(this).apply {
                scaleType = ImageView.ScaleType.CENTER_CROP
                background = GradientDrawable().apply {
                    shape = GradientDrawable.RECTANGLE
                    cornerRadius = dpF(13f)
                    setColor(0xFF0E1621.toInt())
                }
                outlineProvider = object : ViewOutlineProvider() {
                    override fun getOutline(view: View, outline: Outline) {
                        outline.setRoundRect(0, 0, view.width, view.height, dpF(13f))
                    }
                }
                clipToOutline = true
                setOnClickListener { showFullscreenImage(msg.imageFile) }
            }
            bubble.addView(iv, LinearLayout.LayoutParams(imgW, imgH).apply {
                bottomMargin = dp(6)
            })
            loadMediaInto(msg.imageFile, iv)
        }

        // Voice badge
        if (msg.isVoice) {
            val tvV = TextView(this).apply {
                text = "🎙 Голосовое сообщение"
                textSize = 11.5f
                setTextColor(COL_ACCENT)
                setPadding(if (msg.imageFile != null) dp(6) else 0, 0, 0, dp(2))
            }
            bubble.addView(tvV)
        }

        // Main text
        if (msg.text.isNotBlank()) {
            val tvText = TextView(this).apply {
                text = msg.text
                textSize = 15.5f
                setLineSpacing(dpF(2f), 1.06f)
                setTextColor(COL_TEXT_PRIMARY)
                maxWidth = maxBubbleW - dp(24)
                if (!msg.imageFile.isNullOrBlank()) {
                    setPadding(dp(7), 0, dp(7), 0)
                }
            }
            bubble.addView(tvText)
        }

        // Bottom meta row: optional TTS speaker button (Sophia bubbles) + time + ticks
        val metaRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END or Gravity.CENTER_VERTICAL
            setPadding(
                if (!msg.imageFile.isNullOrBlank()) dp(7) else 0,
                dp(3),
                if (!msg.imageFile.isNullOrBlank()) dp(7) else 0,
                0,
            )
        }
        if (!isOut && msg.text.isNotBlank()) {
            val btnSpeak = TextView(this).apply {
                text = "🔊"
                textSize = 12f
                setPadding(0, 0, dp(8), 0)
                setOnClickListener { speakTextOffline(msg.text) }
            }
            metaRow.addView(btnSpeak)
        }
        val tvTime = TextView(this).apply {
            text = if (isOut) "${msg.timeStr} ✓✓" else msg.timeStr
            textSize = 11f
            setTextColor(if (isOut) COL_TIME_OUT else COL_TIME_IN)
        }
        metaRow.addView(tvTime)
        bubble.addView(metaRow)

        row.addView(bubble)
        chatList.addView(row)
    }

    private fun showMessageContextMenu(msg: ChatMsg) {
        val items = mutableListOf("↩ Ответить", "📋 Копировать текст")
        if (msg.text.isNotBlank()) items.add("🔊 Озвучить (Silero)")
        items.add("🗑 Удалить сообщение")

        AlertDialog.Builder(this)
            .setItems(items.toTypedArray()) { _, which ->
                when (items[which]) {
                    "↩ Ответить" -> {
                        replyToId = msg.id
                        replySenderName = if (msg.role == "user") "Вы" else "София"
                        replyPreviewText = msg.text.ifBlank { "📷 Фото" }.take(90)
                        tvReplyAuthor.text = replySenderName
                        tvReplySnippet.text = replyPreviewText
                        replyBar.visibility = View.VISIBLE
                        etInput.requestFocus()
                        showKeyboard()
                    }
                    "📋 Копировать текст" -> {
                        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                        cm.setPrimaryClip(ClipData.newPlainText("sophia_msg", msg.text))
                        Toast.makeText(this, "Скопировано", Toast.LENGTH_SHORT).show()
                    }
                    "🔊 Озвучить (Silero)" -> speakTextOffline(msg.text)
                    "🗑 Удалить сообщение" -> deleteMessageById(msg.id)
                }
            }
            .show()
    }

    private fun clearReply() {
        replyToId = null
        replyPreviewText = null
        replySenderName = null
        replyBar.visibility = View.GONE
    }

    private fun showFullscreenImage(imageFile: String) {
        val dlg = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        dlg.requestWindowFeature(Window.FEATURE_NO_TITLE)
        dlg.window?.setBackgroundDrawable(ColorDrawable(0xEE000000.toInt()))

        val frame = FrameLayout(this)
        val iv = ImageView(this).apply {
            scaleType = ImageView.ScaleType.FIT_CENTER
            setOnClickListener { dlg.dismiss() }
        }
        frame.addView(
            iv,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        val btnClose = TextView(this).apply {
            text = "✕"
            textSize = 22f
            gravity = Gravity.CENTER
            setTextColor(Color.WHITE)
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(0x99000000.toInt())
            }
            setOnClickListener { dlg.dismiss() }
        }
        frame.addView(
            btnClose,
            FrameLayout.LayoutParams(dp(44), dp(44), Gravity.TOP or Gravity.END).apply {
                topMargin = dp(24)
                marginEnd = dp(18)
            },
        )
        dlg.setContentView(frame)
        loadMediaInto(imageFile, iv)
        dlg.show()
    }

    private fun loadAvatarBitmap() {
        netPool.execute {
            runCatching {
                val conn = URL("$HUB_BASE/api/avatar/base.jpg").openConnection() as HttpURLConnection
                conn.connectTimeout = 3000
                conn.readTimeout = 4000
                if (conn.responseCode == 200) {
                    val bmp = BitmapFactory.decodeStream(conn.inputStream)
                    if (bmp != null) {
                        handler.post { ivAvatar.setImageBitmap(bmp) }
                    }
                }
                conn.disconnect()
            }
        }
    }

    private fun loadMediaInto(filename: String, target: ImageView) {
        imgCache.get(filename)?.let { cached ->
            target.setImageBitmap(cached)
            return
        }
        netPool.execute {
            runCatching {
                val conn = URL("$HUB_BASE/api/local_chat/media/$filename").openConnection() as HttpURLConnection
                conn.connectTimeout = 4000
                conn.readTimeout = 8000
                if (conn.responseCode == 200) {
                    val bytes = conn.inputStream.readBytes()
                    val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
                    if (bmp != null) {
                        imgCache.put(filename, bmp)
                        handler.post { target.setImageBitmap(bmp) }
                    }
                }
                conn.disconnect()
            }
        }
    }

    private fun loadInitialMessages() {
        netPool.execute {
            try {
                val conn = URL("$HUB_BASE/api/local_chat/messages?limit=120").openConnection() as HttpURLConnection
                conn.connectTimeout = 4000
                conn.readTimeout = 6000
                val body = conn.inputStream.bufferedReader().readText()
                conn.disconnect()

                val root = JSONObject(body)
                val arr = root.optJSONArray("messages")
                val loaded = mutableListOf<ChatMsg>()
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        loaded.add(parseMsg(arr.getJSONObject(i)))
                    }
                }
                val st = root.optJSONObject("sophia_status")
                val mood = st?.optString("mood", "")?.trim().orEmpty()
                val act = st?.optString("activity", "")?.trim().orEmpty()
                val subtitle = buildString {
                    append("онлайн · локально")
                    if (act.isNotEmpty()) append(" · ").append(act)
                    else if (mood.isNotEmpty()) append(" · ").append(mood)
                }

                handler.post {
                    baseStatusSubtitle = subtitle
                    tvSubtitle.text = subtitle
                    tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
                    messages.clear()
                    messages.addAll(loaded)
                    renderAllMessages()
                }
            } catch (e: Exception) {
                handler.post {
                    tvSubtitle.text = "ожидание ядра :8787..."
                    tvSubtitle.setTextColor(0xFFF59E0B.toInt())
                }
            }
        }
    }

    private fun parseMsg(o: JSONObject): ChatMsg = ChatMsg(
        id = o.optLong("id", System.currentTimeMillis()),
        role = o.optString("role", "assistant"),
        text = o.optString("text", ""),
        timeStr = o.optString("time_str", SimpleDateFormat("HH:mm", Locale.US).format(Date())),
        dateStr = o.optString("date_str", SimpleDateFormat("yyyy-MM-dd", Locale.US).format(Date())),
        imageFile = o.optString("image_file", "").ifBlank { null },
        replyToId = if (o.has("reply_to_id") && !o.isNull("reply_to_id")) o.optLong("reply_to_id") else null,
        replyPreview = o.optString("reply_preview", "").ifBlank { null },
        isVoice = o.optBoolean("is_voice", false),
        source = o.optString("source", "local"),
    )

    private fun sendMessageText(rawText: String, isVoice: Boolean) {
        val text = rawText.trim()
        if (text.isEmpty() || isSending) return

        val repId = replyToId
        val repPrev = replyPreviewText
        clearReply()

        val isSelfie = text == "/selfie" || text.startsWith("/selfie ")
        val isImg = text.startsWith("/img ") || text.startsWith("/draw ")
        val isClear = text.equals("/clear", ignoreCase = true)

        // Optimistic outgoing bubble (except /clear)
        val tempId = -System.currentTimeMillis()
        if (!isClear) {
            val nowDate = SimpleDateFormat("yyyy-MM-dd", Locale.US).format(Date())
            val nowTime = SimpleDateFormat("HH:mm", Locale.US).format(Date())
            appendMessageAndRender(
                ChatMsg(
                    id = tempId,
                    role = "user",
                    text = text,
                    timeStr = nowTime,
                    dateStr = nowDate,
                    imageFile = null,
                    replyToId = repId,
                    replyPreview = repPrev,
                    isVoice = isVoice,
                    source = "local",
                ),
            )
        }

        isSending = true
        showTypingIndicator(
            when {
                isSelfie -> "Делаю селфи на NPU"
                isImg -> "Генерирую картинку на NPU"
                else -> "София печатает"
            },
        )

        netPool.execute {
            try {
                val payload = JSONObject().apply {
                    put("text", text)
                    put("is_voice", isVoice)
                    if (repId != null) put("reply_to_id", repId)
                    if (!repPrev.isNullOrBlank()) put("reply_preview", repPrev)
                }
                val conn = URL("$HUB_BASE/api/local_chat/send").openConnection() as HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 5000
                conn.readTimeout = if (isSelfie || isImg) 180_000 else 130_000
                conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
                conn.doOutput = true
                conn.outputStream.use { it.write(payload.toString().toByteArray(Charsets.UTF_8)) }

                val stream = if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream
                val respText = stream?.bufferedReader()?.readText().orEmpty()
                conn.disconnect()

                val obj = JSONObject(respText)
                val cleared = obj.optBoolean("cleared", false)
                val realUser = obj.optJSONObject("user_message")?.let { parseMsg(it) }
                val assistant = obj.optJSONObject("assistant_message")?.let { parseMsg(it) }

                handler.post {
                    isSending = false
                    hideTypingIndicator()

                    if (cleared) {
                        messages.clear()
                        if (assistant != null) messages.add(assistant)
                        renderAllMessages()
                        return@post
                    }

                    // Replace optimistic tempId with persisted server ID
                    if (realUser != null) {
                        val idx = messages.indexOfFirst { it.id == tempId }
                        if (idx >= 0) {
                            messages[idx] = realUser
                            chatList.findViewWithTag<View>(tempId)?.tag = realUser.id
                        }
                    }

                    if (assistant != null) {
                        appendMessageAndRender(assistant)
                        if (autoVoice && assistant.role == "assistant" && assistant.imageFile == null) {
                            speakTextOffline(assistant.text)
                        }
                    }
                }
            } catch (e: Exception) {
                handler.post {
                    isSending = false
                    hideTypingIndicator()
                    appendMessageAndRender(
                        ChatMsg(
                            id = -System.currentTimeMillis() - 1,
                            role = "system",
                            text = "⚠️ Нет ответа от локального ядра: ${e.message}",
                            timeStr = SimpleDateFormat("HH:mm", Locale.US).format(Date()),
                            dateStr = SimpleDateFormat("yyyy-MM-dd", Locale.US).format(Date()),
                            imageFile = null,
                            replyToId = null,
                            replyPreview = null,
                            isVoice = false,
                            source = "local",
                        ),
                    )
                }
            }
        }
    }

    private fun deleteMessageById(id: Long) {
        messages.removeAll { it.id == id }
        renderAllMessages()
        if (id > 0) {
            netPool.execute {
                runCatching {
                    val conn = URL("$HUB_BASE/api/local_chat/messages/$id").openConnection() as HttpURLConnection
                    conn.requestMethod = "DELETE"
                    conn.connectTimeout = 3000
                    conn.readTimeout = 3000
                    conn.responseCode
                    conn.disconnect()
                }
            }
        }
    }

    private fun showTypingIndicator(label: String) {
        typingBaseLabel = label
        typingDotStep = 0
        typingRow.visibility = View.VISIBLE
        tvSubtitle.setTextColor(COL_ACCENT)
        handler.removeCallbacks(typingAnimTask)
        handler.post(typingAnimTask)
        scrollToBottom(true)
    }

    private fun hideTypingIndicator() {
        handler.removeCallbacks(typingAnimTask)
        typingRow.visibility = View.GONE
        tvSubtitle.text = baseStatusSubtitle
        tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
    }

    private fun toggleVoiceRecording() {
        if (isRecording.get()) {
            stopVoiceRecordingAndTranscribe()
            return
        }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQ_AUDIO)
            return
        }
        startVoiceRecording()
    }

    private fun startVoiceRecording() {
        if (!isRecording.compareAndSet(false, true)) return
        stopTtsPlayback()
        recordStartMs = System.currentTimeMillis()
        recordingBanner.visibility = View.VISIBLE
        tvSubtitle.setTextColor(COL_RECORD_RED)
        updateActionButtonState()
        handler.post(recordTimerTask)

        val pcmOut = ByteArrayOutputStream()
        recordThread = Thread {
            val sr = 16000
            val minBuf = AudioRecord.getMinBufferSize(
                sr,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            ).coerceAtLeast(3200)
            var rec: AudioRecord? = null
            try {
                rec = AudioRecord(
                    MediaRecorder.AudioSource.VOICE_RECOGNITION,
                    sr,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    minBuf * 2,
                )
                if (rec.state != AudioRecord.STATE_INITIALIZED) {
                    handler.post {
                        Toast.makeText(this, "Микрофон недоступен", Toast.LENGTH_SHORT).show()
                        cancelVoiceRecording()
                    }
                    return@Thread
                }
                rec.startRecording()
                val buf = ByteArray(3200)
                while (isRecording.get()) {
                    val n = rec.read(buf, 0, buf.size)
                    if (n > 0) pcmOut.write(buf, 0, n)
                }
                rec.stop()
            } catch (_: Exception) {
            } finally {
                runCatching { rec?.release() }
            }

            val bytes = pcmOut.toByteArray()
            if (bytes.size >= 3200 && recordStartMs > 0L) {
                transcribeAndSendPcm(bytes)
            }
        }.apply {
            name = "SophiaChatMic"
            start()
        }
    }

    private fun stopVoiceRecordingAndTranscribe() {
        isRecording.set(false)
        handler.removeCallbacks(recordTimerTask)
        recordingBanner.visibility = View.GONE
        tvSubtitle.text = baseStatusSubtitle
        tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
        updateActionButtonState()
    }

    private fun cancelVoiceRecording() {
        recordStartMs = 0L
        isRecording.set(false)
        handler.removeCallbacks(recordTimerTask)
        recordingBanner.visibility = View.GONE
        tvSubtitle.text = baseStatusSubtitle
        tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
        updateActionButtonState()
    }

    private fun transcribeAndSendPcm(pcm16k: ByteArray) {
        handler.post { showTypingIndicator("Распознаю речь (GigaAM)") }
        netPool.execute {
            try {
                val conn = URL("$HUB_BASE/api/local_chat/voice").openConnection() as HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 5000
                conn.readTimeout = 60_000
                conn.setRequestProperty("Content-Type", "application/octet-stream")
                conn.doOutput = true
                conn.outputStream.use { it.write(pcm16k) }

                val resp = (if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream)
                    ?.bufferedReader()?.readText().orEmpty()
                conn.disconnect()

                val obj = JSONObject(resp)
                val ok = obj.optBoolean("ok", false)
                val transcript = obj.optString("transcript", "").trim()
                val err = obj.optString("error", "Не удалось распознать речь")

                handler.post {
                    hideTypingIndicator()
                    if (ok && transcript.isNotEmpty()) {
                        sendMessageText(transcript, isVoice = true)
                    } else {
                        Toast.makeText(this, err, Toast.LENGTH_SHORT).show()
                    }
                }
            } catch (e: Exception) {
                handler.post {
                    hideTypingIndicator()
                    Toast.makeText(this, "Ошибка STT: ${e.message}", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }

    private fun speakTextOffline(text: String) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        stopTtsPlayback()
        handler.post {
            tvSubtitle.text = "озвучивает (Silero)..."
            tvSubtitle.setTextColor(COL_ACCENT)
        }
        ttsPool.execute {
            try {
                val payload = JSONObject().apply { put("text", clean) }
                val conn = URL("$HUB_BASE/api/local_chat/tts").openConnection() as HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 4000
                conn.readTimeout = 45_000
                conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
                conn.doOutput = true
                conn.outputStream.use { it.write(payload.toString().toByteArray(Charsets.UTF_8)) }

                if (conn.responseCode != 200) {
                    val err = conn.errorStream?.bufferedReader()?.readText().orEmpty()
                    conn.disconnect()
                    handler.post {
                        tvSubtitle.text = baseStatusSubtitle
                        tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
                        Toast.makeText(this, "Silero TTS недоступен: ${err.take(60)}", Toast.LENGTH_SHORT).show()
                    }
                    return@execute
                }
                val pcm24k = conn.inputStream.readBytes()
                conn.disconnect()
                if (pcm24k.isEmpty()) return@execute

                val minBuf = AudioTrack.getMinBufferSize(
                    24000,
                    AudioFormat.CHANNEL_OUT_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                ).coerceAtLeast(4800)

                val track = AudioTrack.Builder()
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                            .build(),
                    )
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(24000)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                            .build(),
                    )
                    .setBufferSizeInBytes(minBuf * 2)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .build()

                activeAudioTrack = track
                track.play()
                var off = 0
                while (off < pcm24k.size && activeAudioTrack === track) {
                    val chunk = (pcm24k.size - off).coerceAtMost(4800)
                    val written = track.write(pcm24k, off, chunk)
                    if (written <= 0) break
                    off += written
                }
                runCatching {
                    track.stop()
                    track.release()
                }
                if (activeAudioTrack === track) activeAudioTrack = null
            } catch (_: Exception) {
            } finally {
                handler.post {
                    if (!isSending && !isRecording.get()) {
                        tvSubtitle.text = baseStatusSubtitle
                        tvSubtitle.setTextColor(COL_TEXT_SECONDARY)
                    }
                }
            }
        }
    }

    private fun stopTtsPlayback() {
        val t = activeAudioTrack
        activeAudioTrack = null
        if (t != null) {
            runCatching {
                t.pause()
                t.flush()
                t.stop()
                t.release()
            }
        }
    }

    private fun scrollToBottom(smooth: Boolean) {
        scrollView.post {
            if (smooth) {
                scrollView.smoothScrollTo(0, chatList.bottom)
            } else {
                scrollView.fullScroll(View.FOCUS_DOWN)
            }
        }
    }

    private fun showKeyboard() {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        imm?.showSoftInput(etInput, InputMethodManager.SHOW_IMPLICIT)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_AUDIO && grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
            startVoiceRecording()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        cancelVoiceRecording()
        stopTtsPlayback()
        handler.removeCallbacksAndMessages(null)
        netPool.shutdownNow()
        ttsPool.shutdownNow()
    }

    private class TelegramWallpaperView(ctx: Context) : View(ctx) {
        private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0x105EB5F7
            style = Paint.Style.STROKE
            strokeWidth = 2.2f
        }
        private val accentPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0x0B93C5FD
            style = Paint.Style.FILL
        }

        override fun onDraw(canvas: Canvas) {
            canvas.drawColor(COL_BG)
            val step = 110f
            var row = 0
            var y = 40f
            while (y < height + step) {
                val offset = if (row % 2 == 0) 0f else step * 0.5f
                var x = offset + 30f
                while (x < width + step) {
                    when ((row + (x / step).toInt()) % 3) {
                        0 -> canvas.drawCircle(x, y, 10f, dotPaint)
                        1 -> {
                            canvas.drawLine(x - 10f, y, x + 10f, y, dotPaint)
                            canvas.drawLine(x, y - 10f, x, y + 10f, dotPaint)
                        }
                        else -> canvas.drawCircle(x, y, 3.5f, accentPaint)
                    }
                    x += step
                }
                y += step
                row++
            }
        }
    }
}
