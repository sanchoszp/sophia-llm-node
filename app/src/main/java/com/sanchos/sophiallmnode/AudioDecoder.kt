package com.sanchos.sophiallmnode

import android.content.Context
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.util.Log
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Native Android MediaExtractor + MediaCodec decoder (API 29+) that converts
 * Telegram OGG/Opus (.oga/.ogg), M4A, MP3, or WAV bytes into 16kHz mono s16le WAV
 * with zero external binaries (no ffmpeg needed on Android).
 */
object AudioDecoder {
    private const val TAG = "AudioDecoder"
    private const val TARGET_RATE = 16000

    fun isWav(bytes: ByteArray): Boolean =
        bytes.size >= 44 &&
            bytes[0] == 'R'.code.toByte() &&
            bytes[1] == 'I'.code.toByte() &&
            bytes[2] == 'F'.code.toByte() &&
            bytes[3] == 'F'.code.toByte() &&
            bytes[8] == 'W'.code.toByte() &&
            bytes[9] == 'A'.code.toByte() &&
            bytes[10] == 'V'.code.toByte() &&
            bytes[11] == 'E'.code.toByte()

    fun decodeTo16kMonoWav(context: Context, rawBytes: ByteArray): ByteArray? {
        if (rawBytes.size < 16) return null
        if (isWav(rawBytes)) return rawBytes

        val ext = when {
            rawBytes.size >= 4 &&
                rawBytes[0] == 'O'.code.toByte() &&
                rawBytes[1] == 'g'.code.toByte() &&
                rawBytes[2] == 'g'.code.toByte() &&
                rawBytes[3] == 'S'.code.toByte() -> ".ogg"
            else -> ".bin"
        }
        val tmp = File.createTempFile("sophia_dec_", ext, context.cacheDir)
        var extractor: MediaExtractor? = null
        var codec: MediaCodec? = null
        return try {
            tmp.writeBytes(rawBytes)
            extractor = MediaExtractor().apply { setDataSource(tmp.absolutePath) }
            var trackIdx = -1
            var format: MediaFormat? = null
            for (i in 0 until extractor.trackCount) {
                val f = extractor.getTrackFormat(i)
                val mime = f.getString(MediaFormat.KEY_MIME) ?: continue
                if (mime.startsWith("audio/")) {
                    trackIdx = i
                    format = f
                    break
                }
            }
            if (trackIdx < 0 || format == null) {
                Log.w(TAG, "No audio track found in ${rawBytes.size} bytes")
                return null
            }
            extractor.selectTrack(trackIdx)
            val mime = format.getString(MediaFormat.KEY_MIME)!!
            var srcRate = if (format.containsKey(MediaFormat.KEY_SAMPLE_RATE)) {
                format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
            } else 48000
            var srcCh = if (format.containsKey(MediaFormat.KEY_CHANNEL_COUNT)) {
                format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
            } else 1

            codec = MediaCodec.createDecoderByType(mime)
            codec.configure(format, null, null, 0)
            codec.start()

            val pcmOut = ByteArrayOutputStream()
            val info = MediaCodec.BufferInfo()
            var inputDone = false
            var outputDone = false
            val maxIter = 20_000
            var iter = 0

            while (!outputDone && iter++ < maxIter) {
                if (!inputDone) {
                    val inIdx = codec.dequeueInputBuffer(10_000)
                    if (inIdx >= 0) {
                        val inBuf = codec.getInputBuffer(inIdx)!!
                        val sampleSize = extractor.readSampleData(inBuf, 0)
                        if (sampleSize < 0) {
                            codec.queueInputBuffer(inIdx, 0, 0, 0L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                            inputDone = true
                        } else {
                            codec.queueInputBuffer(inIdx, 0, sampleSize, extractor.sampleTime, 0)
                            extractor.advance()
                        }
                    }
                }
                val outIdx = codec.dequeueOutputBuffer(info, 10_000)
                when {
                    outIdx >= 0 -> {
                        if (info.size > 0) {
                            val outBuf = codec.getOutputBuffer(outIdx)!!
                            outBuf.position(info.offset)
                            outBuf.limit(info.offset + info.size)
                            val chunk = ByteArray(info.size)
                            outBuf.get(chunk)
                            pcmOut.write(chunk)
                        }
                        codec.releaseOutputBuffer(outIdx, false)
                        if ((info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                            outputDone = true
                        }
                    }
                    outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val of = codec.outputFormat
                        if (of.containsKey(MediaFormat.KEY_SAMPLE_RATE)) {
                            srcRate = of.getInteger(MediaFormat.KEY_SAMPLE_RATE)
                        }
                        if (of.containsKey(MediaFormat.KEY_CHANNEL_COUNT)) {
                            srcCh = of.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                        }
                    }
                }
            }

            val rawPcm = pcmOut.toByteArray()
            if (rawPcm.size < 4) return null

            val monoSrc = pcm16ToMonoShorts(rawPcm, srcCh.coerceAtLeast(1))
            val resampled = if (srcRate == TARGET_RATE) monoSrc else resampleLinear(monoSrc, srcRate, TARGET_RATE)
            buildWav16kMono(resampled)
        } catch (t: Throwable) {
            Log.e(TAG, "decodeTo16kMonoWav failed", t)
            null
        } finally {
            runCatching { codec?.stop() }
            runCatching { codec?.release() }
            runCatching { extractor?.release() }
            runCatching { tmp.delete() }
        }
    }

    private fun pcm16ToMonoShorts(bytes: ByteArray, channels: Int): ShortArray {
        val bb = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        val totalSamples = bytes.size / 2
        val frames = totalSamples / channels
        val mono = ShortArray(frames)
        if (channels == 1) {
            for (i in 0 until frames) mono[i] = bb.short
        } else {
            for (i in 0 until frames) {
                var sum = 0
                for (c in 0 until channels) sum += bb.short.toInt()
                mono[i] = (sum / channels).coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
            }
        }
        return mono
    }

    private fun resampleLinear(src: ShortArray, srcRate: Int, dstRate: Int): ShortArray {
        if (src.isEmpty() || srcRate <= 0) return src
        val ratio = srcRate.toDouble() / dstRate.toDouble()
        val dstLen = ((src.size / ratio).toInt()).coerceAtLeast(1)
        val dst = ShortArray(dstLen)
        for (i in 0 until dstLen) {
            val pos = i * ratio
            val idx = pos.toInt()
            val frac = pos - idx
            val s0 = src[idx.coerceAtMost(src.size - 1)].toDouble()
            val s1 = src[(idx + 1).coerceAtMost(src.size - 1)].toDouble()
            dst[i] = (s0 + (s1 - s0) * frac).toInt().coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        }
        return dst
    }

    private fun buildWav16kMono(samples: ShortArray): ByteArray {
        val dataSize = samples.size * 2
        val out = ByteBuffer.allocate(44 + dataSize).order(ByteOrder.LITTLE_ENDIAN)
        out.put("RIFF".toByteArray(Charsets.US_ASCII))
        out.putInt(36 + dataSize)
        out.put("WAVE".toByteArray(Charsets.US_ASCII))
        out.put("fmt ".toByteArray(Charsets.US_ASCII))
        out.putInt(16) // PCM chunk size
        out.putShort(1) // PCM format
        out.putShort(1) // Mono
        out.putInt(TARGET_RATE)
        out.putInt(TARGET_RATE * 2) // byte rate
        out.putShort(2) // block align
        out.putShort(16) // bits per sample
        out.put("data".toByteArray(Charsets.US_ASCII))
        out.putInt(dataSize)
        for (s in samples) out.putShort(s)
        return out.array()
    }

    /**
     * Native Android MediaCodec (audio/opus) + MediaMuxer (OGG) encoder (API 29+)
     * that converts 24kHz mono s16le PCM into Telegram-native 48kHz OGG/Opus bytes
     * with zero external binaries (no ffmpeg needed on Android).
     */
    fun encodePcm24kToOggOpus(context: Context, pcm24k: ByteArray): ByteArray? {
        if (pcm24k.size < 4) return null
        val tmpOut = File.createTempFile("sophia_enc_", ".ogg", context.cacheDir)
        var codec: MediaCodec? = null
        var muxer: MediaMuxer? = null
        var muxerStarted = false
        return try {
            val srcSamples = pcm16ToMonoShorts(pcm24k, 1)
            val samples48k = resampleLinear(srcSamples, 24000, 48000)
            val pcm48kBytes = ByteArray(samples48k.size * 2)
            val bb = ByteBuffer.wrap(pcm48kBytes).order(ByteOrder.LITTLE_ENDIAN)
            for (s in samples48k) bb.putShort(s)

            val fmt = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, 48000, 1).apply {
                setInteger(MediaFormat.KEY_BIT_RATE, 36_000)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16_384)
            }
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
            codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()

            muxer = MediaMuxer(tmpOut.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_OGG)
            var trackIndex = -1
            val info = MediaCodec.BufferInfo()
            var offset = 0
            var totalSamplesFed = 0L
            var inputDone = false
            var outputDone = false
            var iter = 0
            val maxIter = 30_000

            while (!outputDone && iter++ < maxIter) {
                if (!inputDone) {
                    val inIdx = codec.dequeueInputBuffer(10_000)
                    if (inIdx >= 0) {
                        val inBuf = codec.getInputBuffer(inIdx)!!
                        inBuf.clear()
                        if (offset >= pcm48kBytes.size) {
                            val ptsUs = (totalSamplesFed * 1_000_000L) / 48000L
                            codec.queueInputBuffer(inIdx, 0, 0, ptsUs, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                            inputDone = true
                        } else {
                            // Feed in even 2-byte aligned chunks (up to 3840 bytes = 40ms @ 48kHz mono)
                            val avail = (pcm48kBytes.size - offset).coerceAtMost(inBuf.capacity()).coerceAtMost(3840) and -2
                            inBuf.put(pcm48kBytes, offset, avail)
                            val ptsUs = (totalSamplesFed * 1_000_000L) / 48000L
                            codec.queueInputBuffer(inIdx, 0, avail, ptsUs, 0)
                            offset += avail
                            totalSamplesFed += (avail / 2).toLong()
                        }
                    }
                }
                val outIdx = codec.dequeueOutputBuffer(info, 10_000)
                when {
                    outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        if (!muxerStarted) {
                            trackIndex = muxer.addTrack(codec.outputFormat)
                            muxer.start()
                            muxerStarted = true
                        }
                    }
                    outIdx >= 0 -> {
                        val outBuf = codec.getOutputBuffer(outIdx)
                        val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                        if (!isConfig && info.size > 0 && outBuf != null && muxerStarted && trackIndex >= 0) {
                            outBuf.position(info.offset)
                            outBuf.limit(info.offset + info.size)
                            muxer.writeSampleData(trackIndex, outBuf, info)
                        }
                        codec.releaseOutputBuffer(outIdx, false)
                        if ((info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                            outputDone = true
                        }
                    }
                }
            }

            if (muxerStarted) {
                muxer.stop()
                muxerStarted = false
            }
            muxer.release()
            muxer = null

            val ogg = tmpOut.readBytes()
            if (ogg.size >= 32) ogg else null
        } catch (t: Throwable) {
            Log.e(TAG, "encodePcm24kToOggOpus failed", t)
            null
        } finally {
            runCatching { codec?.stop() }
            runCatching { codec?.release() }
            if (muxerStarted) runCatching { muxer?.stop() }
            runCatching { muxer?.release() }
            runCatching { tmpOut.delete() }
        }
    }
}
