package com.sanchos.sophiallmnode

import android.content.Context
import android.os.Build
import android.os.Environment
import android.util.Log
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.util.ArrayDeque
import java.util.concurrent.atomic.AtomicBoolean

class HubProcessManager(
    private val context: Context,
    private val onStatusChange: (String) -> Unit,
) {
    private val running = AtomicBoolean(false)
    @Volatile private var proc: Process? = null
    @Volatile private var runnerThread: Thread? = null

    fun resolveDataDir(): File {
        val useShared = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            true
        }
        val dir = if (useShared) {
            File("/sdcard/SophiaHub")
        } else {
            File(context.getExternalFilesDir(null) ?: context.filesDir, "hub")
        }
        dir.mkdirs()
        File(dir, "skins").mkdirs()
        File(dir, "clips").mkdirs()
        File(dir, "anim").mkdirs()
        File(dir, "sophia_modules").mkdirs()
        File(dir, "sophia_notes").mkdirs()
        File(dir, "sandbox").mkdirs()
        return dir
    }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val bin = File(context.applicationInfo.nativeLibraryDir, "libcybergirl_hub.so")
        if (!bin.exists()) {
            running.set(false)
            lastStatus = "Binary missing (libcybergirl_hub.so)"
            appendLog("ERROR: ${bin.absolutePath} not found")
            onStatusChange(lastStatus)
            return
        }

        val dataDir = resolveDataDir()
        dataDirPath = dataDir.absolutePath

        val t = Thread({
            var restartCount = 0
            while (running.get()) {
                try {
                    val pb = ProcessBuilder(bin.absolutePath).apply {
                        directory(dataDir)
                        redirectErrorStream(true)
                        context.cacheDir.mkdirs()
                        environment()["CYBERGIRL_DATA_DIR"] = dataDir.absolutePath
                        environment()["TMPDIR"] = context.cacheDir.absolutePath
                        environment()["RUST_LOG"] = "cybergirl_hub=info,warn"
                        environment()["HOME"] = dataDir.absolutePath
                        val nativeDir = context.applicationInfo.nativeLibraryDir
                        environment()["SOPHIA_NATIVE_LIB_DIR"] = nativeDir
                        val ldParts = mutableListOf(
                            nativeDir,
                            "/system/lib64",
                            "/vendor/lib64",
                            "/vendor/lib64/egl",
                        )
                        val prevLd = environment()["LD_LIBRARY_PATH"]
                        if (!prevLd.isNullOrBlank()) ldParts.add(prevLd)
                        environment()["LD_LIBRARY_PATH"] = ldParts.distinct().joinToString(":")
                        val dspPath = listOf(
                            nativeDir,
                            "/vendor/lib/rfsa/adsp",
                            "/vendor/dsp/cdsp",
                            "/system/lib/rfsa/adsp",
                            "/system/vendor/lib/rfsa/adsp",
                            "/dsp",
                        ).distinct().joinToString(";")
                        environment()["DSP_LIBRARY_PATH"] = dspPath
                        environment()["ADSP_LIBRARY_PATH"] = dspPath
                        environment()["SOPHIA_CACHE_DIR"] = context.cacheDir.absolutePath
                        environment()["SOPHIA_LITERT_NATIVE"] = if (File(nativeDir, "liblitert-lm.so").exists()) "1" else "0"
                    }
                    appendLog("Starting cybergirl-hub in ${dataDir.absolutePath} ...")
                    val p = pb.start()
                    proc = p
                    isHubRunning = true
                    lastStatus = "Hub :8787 RUNNING"
                    onStatusChange(lastStatus)

                    val reader = BufferedReader(InputStreamReader(p.inputStream))
                    while (true) {
                        val line = reader.readLine() ?: break
                        appendLog(line)
                    }
                    val code = p.waitFor()
                    isHubRunning = false
                    appendLog("cybergirl-hub exited with code=$code")
                    if (!running.get()) break
                    restartCount++
                    lastStatus = "Hub exited ($code), restarting #$restartCount..."
                    onStatusChange(lastStatus)
                    Thread.sleep(3000L)
                } catch (e: InterruptedException) {
                    break
                } catch (e: Exception) {
                    isHubRunning = false
                    val msg = e.message ?: e.javaClass.simpleName
                    appendLog("Hub launch error: $msg")
                    lastStatus = "Hub error: $msg"
                    onStatusChange(lastStatus)
                    if (!running.get()) break
                    try { Thread.sleep(4000L) } catch (_: InterruptedException) { break }
                }
            }
            isHubRunning = false
            lastStatus = "Hub stopped"
            onStatusChange(lastStatus)
        }, "cybergirl-hub-supervisor")
        t.isDaemon = true
        runnerThread = t
        t.start()
    }

    fun stop() {
        running.set(false)
        runCatching { proc?.destroy() }
        runCatching { proc?.destroyForcibly() }
        proc = null
        runnerThread?.interrupt()
        runnerThread = null
        isHubRunning = false
        lastStatus = "Hub stopped"
    }

    fun restart() {
        stop()
        try { Thread.sleep(400L) } catch (_: InterruptedException) {}
        start()
    }

    companion object {
        private const val TAG = "HubProcessManager"
        private const val MAX_LINES = 60
        private val logLock = Any()
        private val logRing = ArrayDeque<String>(MAX_LINES)

        @Volatile var isHubRunning: Boolean = false
        @Volatile var lastStatus: String = "Hub stopped"
        @Volatile var dataDirPath: String = "/sdcard/SophiaHub"

        fun appendLog(line: String) {
            Log.i(TAG, line)
            synchronized(logLock) {
                if (logRing.size >= MAX_LINES) logRing.removeFirst()
                logRing.addLast(line)
            }
        }

        fun tailLogs(count: Int = 8): String {
            synchronized(logLock) {
                if (logRing.isEmpty()) return "(no hub logs yet)"
                return logRing.toList().takeLast(count).joinToString("\n")
            }
        }
    }
}
