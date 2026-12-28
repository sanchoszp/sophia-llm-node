package com.sanchos.sophiallmnode

import android.app.Application
import android.system.Os
import android.util.Log

class SophiaApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // Configure Hexagon cDSP search path for Qualcomm QNN HTP skel libraries (V73/V75/V79/V81).
        runCatching {
            val nativeLibDir = applicationInfo.nativeLibraryDir
            val existing = Os.getenv("ADSP_LIBRARY_PATH") ?: ""
            val adspPath = listOf(
                nativeLibDir,
                "/vendor/dsp/cdsp",
                "/vendor/lib/rfsa/adsp",
                "/system/lib/rfsa/adsp",
                existing,
            )
                .filter { it.isNotBlank() }
                .distinct()
                .joinToString(";")
            Os.setenv("ADSP_LIBRARY_PATH", adspPath, true)
            Log.i("SophiaApp", "ADSP_LIBRARY_PATH=$adspPath")
        }.onFailure { e ->
            Log.w("SophiaApp", "Failed to set ADSP_LIBRARY_PATH: ${e.message}")
        }
    }
}
