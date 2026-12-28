package com.sanchos.sophiallmnode

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.Locale

/**
 * Persistent 24/7 WebSocket device bridge + 24 kHz PCM AudioTrack player owned by LlmNodeService.
 * Ensures Gemini Live replies, air-raid alert sirens, and Telegram threat voice warnings ALWAYS
 * play through the Samsung S25 speaker — even when SophiaScreenActivity is closed, Chrome is open
 * on :8787, or the screen is locked.
 */
object SophiaDeviceBridge {
    private const val TAG = "SophiaDeviceBridge"

    private val lock = Any()
    private val trackLock = Any()

    private var wsClient: WsDeviceClient? = null
    private var voiceTrack: AudioTrack? = null

    @Volatile var isConnected: Boolean = false
        private set

    @Volatile private var uiMessageListener: ((String) -> Unit)? = null
    @Volatile private var uiStateListener: ((Boolean) -> Unit)? = null

    fun discoverSkinNames(): List<String> {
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

    fun start() {
        synchronized(lock) {
            if (wsClient != null) return
            val client = WsDeviceClient(
                host = "127.0.0.1",
                port = 8787,
                path = "/ws/device",
                helloJson = {
                    JSONObject().apply {
                        put("type", "hello")
                        put("device", "Sophia-S25")
                        put("sd_ok", true)
                        put("skins", JSONArray(discoverSkinNames()))
                        put("fw", "android-v2.2.1")
                    }.toString()
                },
                onMessage = { raw ->
                    uiMessageListener?.invoke(raw)
                },
                onBinary = { frame ->
                    playHubAudioFrame(frame)
                },
                onState = { connected ->
                    isConnected = connected
                    uiStateListener?.invoke(connected)
                },
            )
            wsClient = client
            client.start()
            Log.i(TAG, "Persistent Sophia-S25 WS audio bridge started")
        }
    }

    fun stop() {
        synchronized(lock) {
            runCatching { wsClient?.stop() }
            wsClient = null
            isConnected = false
        }
        synchronized(trackLock) {
            runCatching { voiceTrack?.stop() }
            runCatching { voiceTrack?.release() }
            voiceTrack = null
        }
    }

    fun attachUiListener(
        onMessage: (String) -> Unit,
        onState: (Boolean) -> Unit,
    ) {
        uiMessageListener = onMessage
        uiStateListener = onState
        start()
        onState(isConnected)
    }

    fun detachUiListener() {
        uiMessageListener = null
        uiStateListener = null
    }

    fun sendText(text: String) {
        wsClient?.sendText(text)
    }

    fun sendBinary(payload: ByteArray) {
        wsClient?.sendBinary(payload)
    }

    private fun playHubAudioFrame(frame: ByteArray) {
        if (frame.size <= 1) return
        val kind = frame[0].toInt() and 0xFF
        // 0x02 = Gemini Live / TTS voice (24kHz mono s16le), 0x03 = Alert siren / chime (24kHz mono s16le)
        if (kind != 0x02 && kind != 0x03) return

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
                        .setBufferSizeInBytes(minBuf * 4)
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .build()
                    tr.play()
                    voiceTrack = tr
                } else if (tr.playState != AudioTrack.PLAYSTATE_PLAYING) {
                    tr.play()
                }
                tr.write(frame, 1, frame.size - 1, AudioTrack.WRITE_BLOCKING)
            } catch (e: Exception) {
                Log.w(TAG, "AudioTrack playback error: ${e.message}")
            }
        }
    }
}
