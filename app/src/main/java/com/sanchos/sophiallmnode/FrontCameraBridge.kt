package com.sanchos.sophiallmnode

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Streams front-camera 640x480 JPEG frames over SophiaDeviceBridge using the exact
 * ESP32-P4 protocol ([0x05][JPEG]) at ~0.5 fps via periodic TEMPLATE_STILL_CAPTURE
 * (universally supported by Qualcomm/OnePlus/Samsung Camera2 HAL3).
 */
object FrontCameraBridge {
    private const val TAG = "FrontCameraBridge"
    private const val FRAME_INTERVAL_MS = 2200L

    private val running = AtomicBoolean(false)
    @Volatile private var sensorOrientation = 270
    @Volatile private var onFrameCallback: ((ByteArray, Int) -> Unit)? = null
    @Volatile private var onStateCallback: ((Boolean, String?) -> Unit)? = null

    private var camThread: HandlerThread? = null
    private var camHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null

    private val captureTick = object : Runnable {
        override fun run() {
            if (!running.get()) return
            val cam = cameraDevice
            val session = captureSession
            val reader = imageReader
            val h = camHandler
            if (cam != null && session != null && reader != null && h != null) {
                try {
                    val req = cam.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE).apply {
                        addTarget(reader.surface)
                        set(CaptureRequest.JPEG_QUALITY, 75.toByte())
                        set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                        set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                    }.build()
                    session.capture(req, null, h)
                } catch (e: Exception) {
                    Log.w(TAG, "Still capture failed: ${e.message}")
                }
                h.postDelayed(this, FRAME_INTERVAL_MS)
            }
        }
    }

    fun isRunning(): Boolean = running.get()

    @SuppressLint("MissingPermission")
    fun start(
        context: Context,
        onFrame: ((ByteArray, Int) -> Unit)? = null,
        onState: ((Boolean, String?) -> Unit)? = null,
    ): Boolean {
        onFrameCallback = onFrame
        onStateCallback = onState
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            onState?.invoke(false, "Нет разрешения на камеру")
            return false
        }
        if (!running.compareAndSet(false, true)) return true

        val cm = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val frontId = cm.cameraIdList.firstOrNull { id ->
            val chars = cm.getCameraCharacteristics(id)
            chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
        } ?: cm.cameraIdList.firstOrNull()
        if (frontId == null) {
            running.set(false)
            Log.w(TAG, "No camera found")
            onState?.invoke(false, "Камера не найдена")
            return false
        }

        val chars = runCatching { cm.getCameraCharacteristics(frontId) }.getOrNull()
        sensorOrientation = chars?.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 270
        val sizes = chars?.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            ?.getOutputSizes(ImageFormat.JPEG)
        val chosen = sizes
            ?.filter { it.width in 320..960 && it.height in 240..720 }
            ?.minByOrNull { kotlin.math.abs(it.width - 640) + kotlin.math.abs(it.height - 480) }
            ?: sizes?.minByOrNull { it.width * it.height }
        val w = chosen?.width ?: 640
        val hPx = chosen?.height ?: 480

        val thread = HandlerThread("sophia-front-cam").apply { start() }
        val h = Handler(thread.looper)
        camThread = thread
        camHandler = h

        val reader = ImageReader.newInstance(w, hPx, ImageFormat.JPEG, 2)
        reader.setOnImageAvailableListener({ r ->
            val img = runCatching { r.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
            try {
                if (running.get()) {
                    val buf = img.planes[0].buffer
                    val jpg = ByteArray(buf.remaining())
                    buf.get(jpg)
                    if (jpg.size > 512 && jpg[0] == 0xFF.toByte() && jpg[1] == 0xD8.toByte()) {
                        val frame = ByteArray(1 + jpg.size)
                        frame[0] = 0x05
                        System.arraycopy(jpg, 0, frame, 1, jpg.size)
                        SophiaDeviceBridge.sendBinary(frame)
                        onFrameCallback?.invoke(jpg, sensorOrientation)
                    }
                }
            } catch (e: Exception) {
                Log.w(TAG, "Frame read error: ${e.message}")
            } finally {
                runCatching { img.close() }
            }
        }, h)
        imageReader = reader

        try {
            cm.openCamera(frontId, object : CameraDevice.StateCallback() {
                override fun onOpened(cam: CameraDevice) {
                    if (!running.get()) {
                        runCatching { cam.close() }
                        return
                    }
                    cameraDevice = cam
                    try {
                        @Suppress("DEPRECATION")
                        cam.createCaptureSession(
                            listOf(reader.surface),
                            object : CameraCaptureSession.StateCallback() {
                                override fun onConfigured(session: CameraCaptureSession) {
                                    if (!running.get()) {
                                        runCatching { session.close() }
                                        return
                                    }
                                    captureSession = session
                                    Log.i(TAG, "Front camera active (${w}x${hPx} -> [0x05] JPEG)")
                                    onStateCallback?.invoke(true, null)
                                    h.post(captureTick)
                                }

                                override fun onConfigureFailed(session: CameraCaptureSession) {
                                    Log.w(TAG, "Camera session configure failed")
                                    stop("Ошибка сессии камеры (HAL3)")
                                }
                            },
                            h,
                        )
                    } catch (e: Exception) {
                        Log.w(TAG, "createCaptureSession failed: ${e.message}")
                        stop("Ошибка запуска камеры: ${e.message}")
                    }
                }

                override fun onDisconnected(cam: CameraDevice) {
                    stop("Камера отключена")
                }

                override fun onError(cam: CameraDevice, error: Int) {
                    Log.w(TAG, "Camera error: $error")
                    stop("Ошибка камеры #$error")
                }
            }, h)
            return true
        } catch (e: Exception) {
            Log.w(TAG, "openCamera failed: ${e.message}")
            stop("Не удалось открыть камеру: ${e.message}")
            return false
        }
    }

    fun stop(reason: String? = null) {
        val wasRunning = running.getAndSet(false)
        camHandler?.removeCallbacks(captureTick)
        runCatching { captureSession?.close() }
        captureSession = null
        runCatching { cameraDevice?.close() }
        cameraDevice = null
        runCatching { imageReader?.close() }
        imageReader = null
        runCatching { camThread?.quitSafely() }
        camThread = null
        camHandler = null
        if (wasRunning || reason != null) {
            onStateCallback?.invoke(false, reason)
        }
    }
}
