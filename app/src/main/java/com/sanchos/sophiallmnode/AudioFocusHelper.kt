package com.sanchos.sophiallmnode

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build

/**
 * Requests transient ducking audio focus (AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
 * while Sophia speaks or announces an air-raid alert, smoothly lowering music/YouTube
 * and restoring volume immediately after playback ends.
 */
object AudioFocusHelper {
    private val lock = Any()
    private var activeReq: AudioFocusRequest? = null

    fun requestDuck(ctx: Context) {
        synchronized(lock) {
            runCatching {
                val am = ctx.applicationContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    val attrs = AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_ASSISTANT)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build()
                    val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
                        .setAudioAttributes(attrs)
                        .setAcceptsDelayedFocusGain(false)
                        .setWillPauseWhenDucked(false)
                        .build()
                    activeReq = req
                    am.requestAudioFocus(req)
                } else {
                    @Suppress("DEPRECATION")
                    am.requestAudioFocus(null, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
                }
            }
        }
    }

    fun abandon(ctx: Context) {
        synchronized(lock) {
            runCatching {
                val am = ctx.applicationContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    activeReq?.let { am.abandonAudioFocusRequest(it) }
                    activeReq = null
                } else {
                    @Suppress("DEPRECATION")
                    am.abandonAudioFocus(null)
                }
            }
        }
    }
}
