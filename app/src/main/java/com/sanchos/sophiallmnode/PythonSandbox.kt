package com.sanchos.sophiallmnode

import android.content.Context
import com.chaquo.python.Python
import com.chaquo.python.android.AndroidPlatform
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

object PythonSandbox {
    private val initLock = Any()
    private val executor = Executors.newCachedThreadPool()

    private fun ensurePython(context: Context): Python {
        synchronized(initLock) {
            if (!Python.isStarted()) {
                Python.start(AndroidPlatform(context.applicationContext))
            }
            return Python.getInstance()
        }
    }

    fun resolveYoutubeAudio(context: Context, query: String, timeoutSec: Long = 25L): String {
        val future = executor.submit<String> {
            val py = ensurePython(context)
            val mod = py.getModule("sophia_sandbox")
            mod.callAttr("resolve_youtube_audio", query).toString()
        }
        return try {
            future.get(timeoutSec, TimeUnit.SECONDS)
        } catch (e: Exception) {
            future.cancel(true)
            JSONObject()
                .put("ok", false)
                .put("error", "YouTube resolver timeout/error: ${e.message}")
                .toString()
        }
    }

    fun execCode(context: Context, code: String, timeoutSec: Long = 20L): String {
        val sandboxDir = File(HubProcessManager.dataDirPath, "sandbox").apply { mkdirs() }.absolutePath
        val clampedTimeout = timeoutSec.coerceIn(1L, 120L)
        val future = executor.submit<String> {
            val py = ensurePython(context)
            val mod = py.getModule("sophia_sandbox")
            mod.callAttr("exec_sandbox", code, sandboxDir).toString()
        }
        return try {
            future.get(clampedTimeout, TimeUnit.SECONDS)
        } catch (e: Exception) {
            future.cancel(true)
            JSONObject()
                .put("ok", false)
                .put("error", "Sandbox timeout/error (${clampedTimeout}s): ${e.message}")
                .put("sandbox_dir", sandboxDir)
                .toString()
        }
    }
}
