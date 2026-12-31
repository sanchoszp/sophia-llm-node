package com.sanchos.sophiallmnode

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedReader
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.io.InputStreamReader
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URL
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.zip.ZipInputStream

/**
 * Built-in Snapdragon Hexagon NPU (QNN) Stable Diffusion 1.5 (AbsoluteReality) + 4x Upscale engine.
 *
 * Mirrors upstream xororz/local-dream BackendService.kt:
 * - Extracts bundled `assets/qnnlibs/` into `filesDir/sd_qnn_runtime` with r+x permissions.
 * - Runs `libstable_diffusion_core.so` from `nativeLibraryDir` on 127.0.0.1:18081 with
 *   `--type sd15npu --model_dir <dir> --port 18081 --lib_dir <runtimeDir> --no_img2img`.
 * - Sets `LD_LIBRARY_PATH`, `DSP_LIBRARY_PATH`, and `ADSP_LIBRARY_PATH` pointing to `<runtimeDir>`.
 * - Serialized via [engineLock] and tears down immediately after generation (0 MB idle RAM).
 */
object SdImageEngine {
    private const val TAG = "SdImageEngine"
    private const val SD_PORT = 18081
    private const val BASE_DIR = "/sdcard/SophiaHub/sd_models"
    const val MODEL_ABSOLUTE_REALITY = "absolutereality"
    const val MODEL_HYPERSPIRE_V5 = "hyperspire_v5"
    private const val UPSCALER_SUBDIR = "upscaler"
    private const val QNN_RUNTIME_DIR = "sd_qnn_runtime"
    private const val QNN_RUNTIME_STAMP = ".qnn_runtime_v2413"
    private const val ABS_REALITY_URL =
        "https://huggingface.co/xororz/sd-qnn/resolve/main/AbsoluteReality_qnn2.28_8gen2.zip"
    private const val HYPERSPIRE_V5_URL =
        "https://huggingface.co/Mr-J-369/HyperSpire-V5-SD1.5-qnn2.28/resolve/main/hyperspire_v50_qnn2.28_8gen2.zip"

    private val engineLock = Any()
    private val dlExec = Executors.newSingleThreadExecutor()
    private val isDownloading = AtomicBoolean(false)

    @Volatile private var activeProcess: Process? = null
    @Volatile private var downloadProgress: Int = 0
    @Volatile private var downloadStatus: String = "idle"
    @Volatile private var downloadingModel: String = ""
    @Volatile private var lastError: String = ""
    @Volatile private var cachedHelpText: String? = null

    fun normalizeModelId(raw: String?): String {
        val k = raw.orEmpty().trim().lowercase()
        return when {
            k.contains("hyperspire") || k.contains("spire") -> MODEL_HYPERSPIRE_V5
            else -> MODEL_ABSOLUTE_REALITY
        }
    }

    fun modelDir(modelId: String = MODEL_ABSOLUTE_REALITY): File =
        File(BASE_DIR, normalizeModelId(modelId))

    fun upscalerDir(): File = File(BASE_DIR, UPSCALER_SUBDIR)

    fun engineBinary(context: Context): File =
        File(context.applicationInfo.nativeLibraryDir, "libstable_diffusion_core.so")

    fun isEnginePresent(context: Context): Boolean {
        val bin = engineBinary(context)
        return bin.exists() && bin.length() > 100_000L
    }

    fun isModelReady(modelId: String = MODEL_ABSOLUTE_REALITY): Boolean {
        val dir = modelDir(modelId)
        return File(dir, "unet.bin").exists() &&
            File(dir, "vae_decoder.bin").exists() &&
            (File(dir, "clip_v2.mnn").exists() || File(dir, "clip.mnn").exists()) &&
            File(dir, "tokenizer.json").exists()
    }

    fun listReadyModels(): List<String> =
        listOf(MODEL_ABSOLUTE_REALITY, MODEL_HYPERSPIRE_V5).filter { isModelReady(it) }

    fun findUpscalerBin(): File? {
        val dir = upscalerDir()
        if (!dir.isDirectory) return null
        return dir.listFiles()?.firstOrNull { it.isFile && it.name.endsWith(".bin") && it.length() > 100_000L }
    }

    fun statusJson(context: Context): JSONObject {
        val up = findUpscalerBin()
        val qnnAssets = runCatching { context.assets.list("qnnlibs")?.size ?: 0 }.getOrDefault(0)
        val absReady = isModelReady(MODEL_ABSOLUTE_REALITY)
        val hyperReady = isModelReady(MODEL_HYPERSPIRE_V5)
        val readyArr = JSONArray().apply {
            if (absReady) put(MODEL_ABSOLUTE_REALITY)
            if (hyperReady) put(MODEL_HYPERSPIRE_V5)
        }
        return JSONObject().apply {
            put("engine_binary_present", isEnginePresent(context))
            put("qnn_runtime_assets", qnnAssets)
            put("model_ready", absReady || hyperReady)
            put("absolutereality_ready", absReady)
            put("hyperspire_v5_ready", hyperReady)
            put("ready_models", readyArr)
            put("model_name", if (absReady) MODEL_ABSOLUTE_REALITY else if (hyperReady) MODEL_HYPERSPIRE_V5 else MODEL_ABSOLUTE_REALITY)
            put("model_dir", modelDir(MODEL_ABSOLUTE_REALITY).absolutePath)
            put("upscaler_ready", up != null)
            put("upscaler_file", up?.name ?: "")
            put("downloading", isDownloading.get())
            put("downloading_model", downloadingModel)
            put("download_progress", downloadProgress)
            put("download_status", downloadStatus)
            put("busy", activeProcess != null)
            put("last_error", lastError)
        }
    }

    fun stopServer() {
        val p = activeProcess
        activeProcess = null
        if (p != null) {
            runCatching { p.destroy() }
            runCatching { p.destroyForcibly() }
        }
    }

    /**
     * Extracts Local Dream's bundled `assets/qnnlibs/` into `filesDir/sd_qnn_runtime` with
     * readable+executable flags, matching upstream BackendService.prepareRuntimeDir().
     * Falls back to `nativeLibraryDir` only if `assets/qnnlibs` was not bundled.
     */
    private fun prepareQnnRuntimeDir(context: Context): File {
        val assetList = runCatching { context.assets.list("qnnlibs") }.getOrNull()
        if (assetList.isNullOrEmpty()) {
            Log.w(TAG, "assets/qnnlibs not present in APK; falling back to nativeLibraryDir")
            return File(context.applicationInfo.nativeLibraryDir)
        }
        val runtimeDir = File(context.filesDir, QNN_RUNTIME_DIR)
        val stamp = File(runtimeDir, QNN_RUNTIME_STAMP)
        val hasCoreQnn = File(runtimeDir, "libQnnHtp.so").exists() && File(runtimeDir, "libQnnSystem.so").exists()
        if (stamp.exists() && hasCoreQnn) {
            return runtimeDir
        }
        if (runtimeDir.exists()) {
            runtimeDir.listFiles()?.forEach { runCatching { it.delete() } }
        }
        runtimeDir.mkdirs()
        for (fileName in assetList) {
            if (fileName.isBlank()) continue
            val target = File(runtimeDir, fileName)
            context.assets.open("qnnlibs/$fileName").use { input ->
                FileOutputStream(target).use { output ->
                    input.copyTo(output)
                }
            }
            target.setReadable(true, true)
            target.setExecutable(true, true)
        }
        runCatching { stamp.writeText("ok") }
        Log.i(TAG, "Extracted ${assetList.size} QNN runtime libs into ${runtimeDir.absolutePath}")
        return runtimeDir
    }

    fun startDownloadAsync(
        includeUpscaler: Boolean = true,
        modelId: String = MODEL_ABSOLUTE_REALITY,
    ): Boolean {
        if (!isDownloading.compareAndSet(false, true)) return false
        val targetId = normalizeModelId(modelId)
        downloadingModel = targetId
        downloadProgress = 0
        downloadStatus = "Starting $targetId download..."
        dlExec.execute {
            try {
                if (!isModelReady(targetId)) {
                    val (url, label) = when (targetId) {
                        MODEL_HYPERSPIRE_V5 -> HYPERSPIRE_V5_URL to "HyperSpire V5 (1.24 GB)"
                        else -> ABS_REALITY_URL to "AbsoluteReality (1.05 GB)"
                    }
                    downloadAndUnzip(
                        url = url,
                        destDir = modelDir(targetId),
                        label = label,
                        pctStart = 0,
                        pctSpan = if (includeUpscaler) 88 else 100,
                    )
                }
                if (includeUpscaler && findUpscalerBin() == null) {
                    downloadStatus = "Looking up 4x upscaler (8gen2)..."
                    val upUrl = resolveUpscaler8Gen2Url()
                    if (upUrl != null) {
                        downloadAndUnzip(
                            url = upUrl,
                            destDir = upscalerDir(),
                            label = "4x Upscaler (8gen2)",
                            pctStart = 88,
                            pctSpan = 12,
                        )
                    } else {
                        Log.w(TAG, "Could not resolve 8gen2 upscaler URL; using high-quality 2x fallback")
                    }
                }
                downloadProgress = 100
                downloadStatus = "Ready"
            } catch (t: Throwable) {
                Log.e(TAG, "SD model download failed", t)
                downloadStatus = "Error: ${t.message}"
            } finally {
                downloadingModel = ""
                isDownloading.set(false)
            }
        }
        return true
    }

    private fun resolveUpscaler8Gen2Url(): String? {
        val repos = listOf("Mr-J-369/4x-UltraSharp", "Mr-J-369/RealESRGAN_x4plus-Upscale")
        for (repo in repos) {
            runCatching {
                val conn = (URL("https://huggingface.co/api/models/$repo/tree/main").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 12_000
                    readTimeout = 12_000
                    setRequestProperty("User-Agent", "SophiaOS/2.4")
                }
                if (conn.responseCode == 200) {
                    val body = conn.inputStream.bufferedReader().readText()
                    val arr = JSONArray(body)
                    for (i in 0 until arr.length()) {
                        val path = arr.optJSONObject(i)?.optString("path", "") ?: continue
                        val low = path.lowercase()
                        if (low.endsWith(".zip") && low.contains("8gen2")) {
                            return "https://huggingface.co/$repo/resolve/main/$path"
                        }
                    }
                    for (i in 0 until arr.length()) {
                        val path = arr.optJSONObject(i)?.optString("path", "") ?: continue
                        if (path.lowercase().endsWith(".zip")) {
                            return "https://huggingface.co/$repo/resolve/main/$path"
                        }
                    }
                }
                conn.disconnect()
            }
        }
        return null
    }

    private fun downloadAndUnzip(url: String, destDir: File, label: String, pctStart: Int, pctSpan: Int) {
        destDir.mkdirs()
        val tmpZip = File(destDir, "_download.zip.tmp")
        if (tmpZip.exists()) tmpZip.delete()
        downloadStatus = "Downloading $label..."

        var currentUrl = url
        var redirects = 0
        var conn: HttpURLConnection
        while (true) {
            conn = (URL(currentUrl).openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 20_000
                readTimeout = 60_000
                setRequestProperty("User-Agent", "SophiaOS/2.4")
            }
            val code = conn.responseCode
            if (code in 301..308 && redirects < 6) {
                val loc = conn.getHeaderField("Location") ?: break
                conn.disconnect()
                currentUrl = if (loc.startsWith("http")) loc else URL(URL(currentUrl), loc).toString()
                redirects++
            } else {
                break
            }
        }

        if (conn.responseCode !in 200..299) {
            val code = conn.responseCode
            conn.disconnect()
            throw RuntimeException("HTTP $code downloading $label")
        }

        val total = conn.contentLengthLong.coerceAtLeast(1L)
        var done = 0L
        BufferedInputStream(conn.inputStream, 64 * 1024).use { input ->
            FileOutputStream(tmpZip).use { out ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    out.write(buf, 0, n)
                    done += n
                    val frac = (done.toDouble() / total.toDouble()).coerceIn(0.0, 1.0)
                    downloadProgress = (pctStart + (frac * pctSpan * 0.85)).toInt().coerceIn(0, 99)
                    val mbDone = done / (1024 * 1024)
                    val mbTot = total / (1024 * 1024)
                    downloadStatus = "$label: $mbDone / $mbTot MB"
                }
            }
        }
        conn.disconnect()

        downloadStatus = "Extracting $label..."
        val destCanon = destDir.canonicalPath
        ZipInputStream(BufferedInputStream(tmpZip.inputStream(), 64 * 1024)).use { zis ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val entry = zis.nextEntry ?: break
                val name = File(entry.name).name
                if (!entry.isDirectory && name.isNotBlank() && !name.startsWith(".")) {
                    val outFile = File(destDir, name)
                    if (outFile.canonicalPath.startsWith(destCanon)) {
                        FileOutputStream(outFile).use { fos ->
                            while (true) {
                                val n = zis.read(buf)
                                if (n <= 0) break
                                fos.write(buf, 0, n)
                            }
                        }
                    }
                }
                zis.closeEntry()
            }
        }
        tmpZip.delete()
        downloadProgress = (pctStart + pctSpan).coerceIn(0, 100)
    }

    /**
     * Generates an image using AbsoluteReality on Snapdragon Hexagon NPU (QNN) and returns PNG Base64.
     * Serialized via [engineLock] and tears down the native worker right after completion.
     */
    fun generatePngBase64(
        context: Context,
        prompt: String,
        negativePrompt: String = "",
        steps: Int = 20,
        cfg: Double = 7.0,
        width: Int = 512,
        height: Int = 512,
        upscale: Boolean = true,
        seed: Long = -1L,
        model: String = MODEL_ABSOLUTE_REALITY,
    ): Result<String> = synchronized(engineLock) {
        val bin = engineBinary(context)
        if (!bin.exists()) {
            return Result.failure(IllegalStateException("libstable_diffusion_core.so not bundled in APK"))
        }
        val requestedId = normalizeModelId(model)
        val activeModelId = when {
            isModelReady(requestedId) -> requestedId
            isModelReady(MODEL_ABSOLUTE_REALITY) -> {
                Log.w(TAG, "Requested SD model '$requestedId' not downloaded; falling back to $MODEL_ABSOLUTE_REALITY")
                MODEL_ABSOLUTE_REALITY
            }
            isModelReady(MODEL_HYPERSPIRE_V5) -> {
                Log.w(TAG, "Requested SD model '$requestedId' not downloaded; falling back to $MODEL_HYPERSPIRE_V5")
                MODEL_HYPERSPIRE_V5
            }
            else -> return Result.failure(
                IllegalStateException("SD model '$requestedId' not downloaded yet (tap Download SD in Sophia OS)")
            )
        }

        val dir = modelDir(activeModelId)
        val nativeLibDir = context.applicationInfo.nativeLibraryDir
        val runtimeDir = prepareQnnRuntimeDir(context)
        val runtimePath = runtimeDir.absolutePath
        val helpText = probeHelpText(context, bin, nativeLibDir)

        // Resolve SD 1.5 NPU dimensions + matching .patch file (exact BackendService.kt behavior)
        var genW = ((width / 64) * 64).coerceIn(512, 768)
        var genH = ((height / 64) * 64).coerceIn(512, 768)
        var patchFile: File? = null
        if (genW != 512 || genH != 512) {
            val cand = if (genW == genH) {
                File(dir, "$genW.patch").takeIf { it.exists() } ?: File(dir, "${genW}x${genH}.patch")
            } else {
                File(dir, "${genW}x${genH}.patch")
            }
            if (cand.exists()) {
                patchFile = cand
            } else {
                Log.w(TAG, "Patch ${cand.name} not found in ${dir.absolutePath}; falling back to 512x512")
                genW = 512
                genH = 512
            }
        }
        // HyperSpire V5 is a fast Hyper SD 1.5 model (optimal ~10 steps, cfg 4.0); AbsoluteReality needs 12..35 steps, cfg 4..12
        val isHyper = activeModelId == MODEL_HYPERSPIRE_V5
        val sdSteps = if (isHyper) {
            if (steps < 6) 10 else steps.coerceIn(8, 25)
        } else {
            if (steps < 12) 20 else steps.coerceIn(12, 35)
        }
        val sdCfg = if (isHyper) {
            if (cfg < 2.0) 4.0 else cfg.coerceIn(3.0, 8.0)
        } else {
            if (cfg < 3.0) 7.0 else cfg.coerceIn(4.0, 12.0)
        }
        val sdSeed = if (seed >= 0L) seed else kotlin.random.Random.nextLong(1L, 2_147_483_647L)

        val cmd = buildStartCommand(bin, dir, runtimePath, helpText, patchFile)
        Log.i(TAG, "Launching sd_core [$activeModelId] (${genW}x${genH}, steps=$sdSteps, cfg=$sdCfg, seed=$sdSeed): ${cmd.joinToString(" ")}")

        val dspPath = listOf(
            runtimePath,
            nativeLibDir,
            "/vendor/lib/rfsa/adsp",
            "/vendor/dsp/cdsp",
            "/system/lib/rfsa/adsp",
            "/dsp",
        ).distinct().joinToString(";")

        val ldPath = listOf(
            runtimePath,
            nativeLibDir,
            "/system/lib64",
            "/vendor/lib64",
            "/vendor/lib64/egl",
        ).distinct().joinToString(":")

        val pb = ProcessBuilder(cmd).apply {
            directory(File(nativeLibDir))
            redirectErrorStream(true)
            val env = environment()
            env["LD_LIBRARY_PATH"] = ldPath
            env["DSP_LIBRARY_PATH"] = dspPath
            env["ADSP_LIBRARY_PATH"] = dspPath
            env["TMPDIR"] = context.cacheDir.absolutePath
        }

        val logLines = java.util.Collections.synchronizedList(ArrayList<String>())
        val proc: Process
        try {
            stopServer()
            proc = pb.start()
            activeProcess = proc
            val logThread = Thread({
                runCatching {
                    BufferedReader(InputStreamReader(proc.inputStream)).use { br ->
                        var line = br.readLine()
                        while (line != null) {
                            Log.d(TAG, "[sd_core] $line")
                            synchronized(logLines) {
                                if (logLines.size >= 120) logLines.removeAt(0)
                                logLines.add(line)
                            }
                            line = br.readLine()
                        }
                    }
                }
            }, "sd-core-log").apply { isDaemon = true }
            logThread.start()

            if (!waitPortReady(SD_PORT, 45_000L, proc)) {
                runCatching { logThread.join(600L) }
                val exitInfo = if (!proc.isAlive) "exit=${runCatching { proc.exitValue() }.getOrDefault(-1)}" else "timeout"
                val tail = synchronized(logLines) {
                    val errs = logLines.filter {
                        it.contains("ERROR", ignoreCase = true) ||
                            it.contains("FAIL", ignoreCase = true) ||
                            it.contains("WARNING", ignoreCase = true) ||
                            it.contains("dlopen", ignoreCase = true) ||
                            it.contains("cannot", ignoreCase = true) ||
                            it.contains("not found", ignoreCase = true) ||
                            it.contains("missing", ignoreCase = true) ||
                            it.contains("unsupported", ignoreCase = true)
                    }
                    val picked = if (errs.isNotEmpty()) errs.take(10) else logLines.takeLast(10)
                    picked.joinToString(" | ")
                }.take(750)
                val msg = if (tail.isNotBlank()) {
                    "libstable_diffusion_core.so failed ($exitInfo): $tail"
                } else {
                    "libstable_diffusion_core.so failed to start on :$SD_PORT ($exitInfo)"
                }
                lastError = msg
                return Result.failure(IllegalStateException(msg))
            }
            lastError = ""

            val reqJson = JSONObject().apply {
                put("prompt", prompt)
                put("negative_prompt", negativePrompt)
                put("steps", sdSteps)
                put("cfg", sdCfg)
                put("width", genW)
                put("height", genH)
                put("scheduler", "dpm")
                put("seed", sdSeed)
                put("show_diffusion_process", false)
            }

            val rawImage = postGenerateSse(reqJson)
                ?: return Result.failure(IllegalStateException("SD server returned no image payload"))

            var bmp = decodeImageOrRawRgb(rawImage.bytes, rawImage.width, rawImage.height)
                ?: return Result.failure(IllegalStateException("Failed to decode SD output (${rawImage.bytes.size} bytes)"))

            if (upscale) {
                val upBytes = tryNativeUpscale(rawImage.bytes, bmp.width, bmp.height)
                if (upBytes != null) {
                    val upBmp = decodeImageOrRawRgb(upBytes, bmp.width * 4, bmp.height * 4)
                        ?: decodeImageOrRawRgb(upBytes, bmp.width * 2, bmp.height * 2)
                    if (upBmp != null) {
                        bmp.recycle()
                        bmp = upBmp
                    }
                } else {
                    val targetW = (bmp.width * 2).coerceAtMost(1536)
                    val targetH = (bmp.height * 2).coerceAtMost(1536)
                    val scaled = Bitmap.createScaledBitmap(bmp, targetW, targetH, true)
                    if (scaled !== bmp) {
                        bmp.recycle()
                        bmp = scaled
                    }
                }
            }

            val baos = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.PNG, 100, baos)
            bmp.recycle()
            val b64 = Base64.encodeToString(baos.toByteArray(), Base64.NO_WRAP)
            Result.success(b64)
        } catch (t: Throwable) {
            Log.e(TAG, "SD generation error", t)
            Result.failure(t)
        } finally {
            stopServer()
        }
    }

    private fun probeHelpText(context: Context, bin: File, nativeLibDir: String): String {
        cachedHelpText?.let { return it }
        val text = runCatching {
            val pb = ProcessBuilder(bin.absolutePath, "--help").apply {
                redirectErrorStream(true)
                val env = environment()
                env["LD_LIBRARY_PATH"] = nativeLibDir
                env["TMPDIR"] = context.cacheDir.absolutePath
            }
            val p = pb.start()
            val out = BufferedReader(InputStreamReader(p.inputStream)).readText()
            p.waitFor()
            out
        }.getOrDefault("")
        if (text.isNotBlank()) {
            Log.d(TAG, "[sd_core --help] ${text.take(600)}")
            cachedHelpText = text
        }
        return text
    }

    private fun buildStartCommand(
        bin: File,
        dir: File,
        runtimePath: String,
        helpText: String,
        patchFile: File? = null,
    ): List<String> {
        val hasModelDirCli = helpText.contains("--model_dir") || helpText.contains("--anima_seq_dit")
        val cmd = mutableListOf(bin.absolutePath)
        if (hasModelDirCli) {
            cmd += listOf(
                "--type", "sd15npu",
                "--model_dir", dir.absolutePath,
                "--port", SD_PORT.toString(),
                "--lib_dir", runtimePath,
            )
            if (helpText.contains("--no_img2img")) {
                cmd += "--no_img2img"
            }
            if (patchFile != null && patchFile.exists()) {
                cmd += listOf("--patch", patchFile.absolutePath)
            }
            if (File(dir, "V_PRED").exists() && helpText.contains("--use_v_pred")) {
                cmd += "--use_v_pred"
            }
            return cmd
        }
        // Classic Local Dream SD 1.5 CLI fallback
        cmd += listOf(
            "--clip", File(dir, "clip.mnn").absolutePath,
            "--unet", File(dir, "unet.bin").absolutePath,
            "--vae_decoder", File(dir, "vae_decoder.bin").absolutePath,
            "--tokenizer", File(dir, "tokenizer.json").absolutePath,
            "--port", SD_PORT.toString(),
            "--lib_dir", runtimePath,
        )
        if (helpText.contains("--use_cpu_clip")) {
            cmd += "--use_cpu_clip"
        }
        return cmd
    }

    private data class RawGenResult(val bytes: ByteArray, val width: Int, val height: Int)

    private fun waitPortReady(port: Int, timeoutMs: Long, proc: Process): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (!proc.isAlive) return false
            try {
                Socket().use { s ->
                    s.connect(InetSocketAddress("127.0.0.1", port), 350)
                    return true
                }
            } catch (_: Throwable) {
                Thread.sleep(250L)
            }
        }
        return false
    }

    private fun postGenerateSse(payload: JSONObject): RawGenResult? {
        val conn = (URL("http://127.0.0.1:$SD_PORT/generate").openConnection() as HttpURLConnection).apply {
            requestMethod = "POST"
            doOutput = true
            connectTimeout = 10_000
            readTimeout = 240_000
            setRequestProperty("Content-Type", "application/json")
            setRequestProperty("Accept", "text/event-stream, application/json")
        }
        conn.outputStream.use { it.write(payload.toString().toByteArray(Charsets.UTF_8)) }
        if (conn.responseCode !in 200..299) {
            val err = runCatching { conn.errorStream?.bufferedReader()?.readText() }.getOrNull().orEmpty()
            conn.disconnect()
            throw RuntimeException("SD /generate HTTP ${conn.responseCode}: ${err.take(200)}")
        }

        val reqW = payload.optInt("width", 512)
        val reqH = payload.optInt("height", 512)
        var lastResult: RawGenResult? = null

        BufferedReader(InputStreamReader(conn.inputStream, Charsets.UTF_8)).use { br ->
            var line = br.readLine()
            while (line != null) {
                val trimmed = line.trim()
                val jsonStr = when {
                    trimmed.startsWith("data:") -> trimmed.removePrefix("data:").trim()
                    trimmed.startsWith("{") -> trimmed
                    else -> null
                }
                if (jsonStr != null && jsonStr.startsWith("{")) {
                    runCatching {
                        val obj = JSONObject(jsonStr)
                        val imgB64 = obj.optString("image", "").ifBlank {
                            obj.optJSONArray("images")?.optString(0, "") ?: ""
                        }
                        if (imgB64.length > 100) {
                            val clean = imgB64.substringAfterLast(',')
                            val decoded = Base64.decode(clean, Base64.DEFAULT)
                            val w = obj.optInt("width", reqW)
                            val h = obj.optInt("height", reqH)
                            lastResult = RawGenResult(decoded, w, h)
                        }
                    }
                }
                line = br.readLine()
            }
        }
        conn.disconnect()
        return lastResult
    }

    private fun tryNativeUpscale(rawBytes: ByteArray, w: Int, h: Int): ByteArray? {
        val upBin = findUpscalerBin() ?: return null
        return runCatching {
            val conn = (URL("http://127.0.0.1:$SD_PORT/upscale").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                connectTimeout = 5_000
                readTimeout = 45_000
                setRequestProperty("Content-Type", "application/octet-stream")
                setRequestProperty("X-Image-Width", w.toString())
                setRequestProperty("X-Image-Height", h.toString())
                setRequestProperty("X-Upscaler-Path", upBin.absolutePath)
            }
            conn.outputStream.use { it.write(rawBytes) }
            if (conn.responseCode in 200..299) {
                val out = conn.inputStream.readBytes()
                conn.disconnect()
                if (out.size > 1024) out else null
            } else {
                conn.disconnect()
                null
            }
        }.getOrNull()
    }

    /**
     * Decodes either standard PNG/JPEG bytes or Local Dream's fixed 3-byte RGB888 buffer (stride = i * 3).
     */
    private fun decodeImageOrRawRgb(bytes: ByteArray, width: Int, height: Int): Bitmap? {
        if (bytes.size >= 4) {
            val isPng = bytes[0] == 0x89.toByte() && bytes[1] == 0x50.toByte()
            val isJpg = bytes[0] == 0xFF.toByte() && bytes[1] == 0xD8.toByte()
            if (isPng || isJpg) {
                return BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            }
        }
        val expectedRgb = width * height * 3
        if (width > 0 && height > 0 && bytes.size >= expectedRgb) {
            val pixels = IntArray(width * height)
            var idx = 0
            for (i in pixels.indices) {
                val r = bytes[idx].toInt() and 0xFF
                val g = bytes[idx + 1].toInt() and 0xFF
                val b = bytes[idx + 2].toInt() and 0xFF
                pixels[i] = (0xFF shl 24) or (r shl 16) or (g shl 8) or b
                idx += 3
            }
            return Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888)
        }
        return null
    }
}
