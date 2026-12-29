package com.sanchos.sophiallmnode

import android.util.Base64
import android.util.Log
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.security.SecureRandom
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

class WsDeviceClient(
    private val host: String = "127.0.0.1",
    private val port: Int = 8787,
    private val path: String = "/ws/device",
    private val helloJson: () -> String,
    private val onMessage: (String) -> Unit,
    private val onState: (Boolean) -> Unit,
    private val onBinary: (ByteArray) -> Unit = {},
) {
    private val running = AtomicBoolean(false)
    @Volatile private var socket: Socket? = null
    @Volatile private var outStream: OutputStream? = null
    private val writeLock = Any()
    private val rng = SecureRandom()
    private val sendExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "sophia-ws-writer").apply { isDaemon = true }
    }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        Thread({
            while (running.get()) {
                try {
                    connectOnce()
                } catch (e: Exception) {
                    Log.d(TAG, "WS reconnect after error: ${e.message}")
                } finally {
                    onState(false)
                    runCatching { socket?.close() }
                    socket = null
                    outStream = null
                }
                if (running.get()) {
                    try { Thread.sleep(3000L) } catch (_: InterruptedException) { break }
                }
            }
        }, "sophia-ws-client").apply {
            isDaemon = true
            start()
        }
    }

    fun stop() {
        running.set(false)
        runCatching { socket?.close() }
        socket = null
    }

    fun sendText(text: String) {
        val payload = text.toByteArray(Charsets.UTF_8)
        sendExecutor.execute {
            val out = outStream ?: return@execute
            synchronized(writeLock) {
                runCatching {
                    writeFrame(out, 0x1, payload)
                }.onFailure { e ->
                    Log.w(TAG, "WS sendText failed: ${e.message}")
                }
            }
        }
    }

    fun sendBinary(payload: ByteArray) {
        sendExecutor.execute {
            val out = outStream ?: return@execute
            synchronized(writeLock) {
                runCatching {
                    writeFrame(out, 0x2, payload)
                }.onFailure { e ->
                    Log.w(TAG, "WS sendBinary failed: ${e.message}")
                }
            }
        }
    }

    private fun connectOnce() {
        val s = Socket()
        s.connect(InetSocketAddress(host, port), 2500)
        s.soTimeout = 0
        socket = s
        val inp = BufferedInputStream(s.getInputStream())
        val out = s.getOutputStream()
        outStream = out

        val keyBytes = ByteArray(16)
        rng.nextBytes(keyBytes)
        val wsKey = Base64.encodeToString(keyBytes, Base64.NO_WRAP)

        val req = buildString {
            append("GET ").append(path).append(" HTTP/1.1\r\n")
            append("Host: ").append(host).append(":").append(port).append("\r\n")
            append("Upgrade: websocket\r\n")
            append("Connection: Upgrade\r\n")
            append("Sec-WebSocket-Key: ").append(wsKey).append("\r\n")
            append("Sec-WebSocket-Version: 13\r\n\r\n")
        }
        out.write(req.toByteArray(Charsets.US_ASCII))
        out.flush()

        // Read HTTP 101 response headers
        val statusLine = readHeaderLine(inp) ?: throw RuntimeException("EOF during handshake")
        if (!statusLine.contains("101")) throw RuntimeException("Bad WS status: $statusLine")
        while (true) {
            val line = readHeaderLine(inp) ?: break
            if (line.isEmpty()) break
        }

        onState(true)
        sendText(helloJson())

        // Read frames loop
        while (running.get()) {
            val b0 = inp.read()
            if (b0 < 0) break
            val b1 = inp.read()
            if (b1 < 0) break

            val opcode = b0 and 0x0F
            val masked = (b1 and 0x80) != 0
            var len = (b1 and 0x7F).toLong()
            if (len == 126L) {
                val hi = inp.read()
                val lo = inp.read()
                if (hi < 0 || lo < 0) break
                len = ((hi shl 8) or lo).toLong()
            } else if (len == 127L) {
                var v = 0L
                for (i in 0 until 8) {
                    val c = inp.read()
                    if (c < 0) return
                    v = (v shl 8) or (c.toLong() and 0xFF)
                }
                len = v
            }
            val maskKey = if (masked) ByteArray(4).also { readExact(inp, it) } else null
            if (len > 8 * 1024 * 1024) break
            val payload = ByteArray(len.toInt())
            readExact(inp, payload)
            if (maskKey != null) {
                for (i in payload.indices) {
                    payload[i] = (payload[i].toInt() xor maskKey[i % 4].toInt()).toByte()
                }
            }

            when (opcode) {
                0x1 -> onMessage(String(payload, Charsets.UTF_8))
                0x2 -> onBinary(payload)
                0x8 -> break // Close
                0x9 -> synchronized(writeLock) { runCatching { writeFrame(out, 0xA, payload) } } // Pong
            }
        }
    }

    private fun readHeaderLine(inp: BufferedInputStream): String? {
        val baos = ByteArrayOutputStream()
        while (true) {
            val b = inp.read()
            if (b < 0) return if (baos.size() == 0) null else baos.toString("UTF-8")
            if (b == '\n'.code) {
                val arr = baos.toByteArray()
                val end = if (arr.isNotEmpty() && arr[arr.size - 1] == '\r'.code.toByte()) arr.size - 1 else arr.size
                return String(arr, 0, end, Charsets.UTF_8)
            }
            baos.write(b)
        }
    }

    private fun readExact(inp: BufferedInputStream, dst: ByteArray) {
        var off = 0
        while (off < dst.size) {
            val n = inp.read(dst, off, dst.size - off)
            if (n < 0) throw RuntimeException("Unexpected EOF")
            off += n
        }
    }

    private fun writeFrame(out: OutputStream, opcode: Int, payload: ByteArray) {
        val mask = ByteArray(4)
        rng.nextBytes(mask)
        out.write(0x80 or (opcode and 0x0F))
        val len = payload.size
        when {
            len <= 125 -> out.write(0x80 or len)
            len <= 65535 -> {
                out.write(0x80 or 126)
                out.write((len shr 8) and 0xFF)
                out.write(len and 0xFF)
            }
            else -> {
                out.write(0x80 or 127)
                for (i in 7 downTo 0) {
                    out.write(((len.toLong() shr (i * 8)) and 0xFF).toInt())
                }
            }
        }
        out.write(mask)
        val masked = ByteArray(len)
        for (i in 0 until len) {
            masked[i] = (payload[i].toInt() xor mask[i % 4].toInt()).toByte()
        }
        out.write(masked)
        out.flush()
    }

    companion object {
        private const val TAG = "WsDeviceClient"
    }
}
