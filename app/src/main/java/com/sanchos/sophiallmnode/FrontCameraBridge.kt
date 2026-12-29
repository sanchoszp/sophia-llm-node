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
 * Streams Samsung S25 front-camera 640x480 JPEG frames over SophiaDeviceBridge
 * using the exact ESP32-P4 camera protocol ([0x05][JPEG]) at ~0.5 fps when enabled.
 */
object FrontCameraBridge {
    private const val TAG = "FrontCameraBridge"
    private const val FRAME_INTERVAL_MS = 2200L

    private val running = AtomicBoolean(false)
    @Volatile private var lastSentMs = 0L

    private var camThread: HandlerThread? = null
    private var camHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null

    fun isRunning(): Boolean = running.get()

    @SuppressLint("MissingPermission")
    fun start(context: Context): Boolean {
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return false
        }
        if (!running.compareAndSet(false, true)) return true

        val cm = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val frontId = cm.cameraIdList.firstOrNull { id ->
            val chars = cm.getCameraCharacteristics(id)
            chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
        }
        if (frontId == null) {
            running.set(false)
            Log.w(TAG, "No front camera found")
            return false
        }

        val thread = HandlerThread("sophia-front-cam").apply { start() }
        val h = Handler(thread.looper)
        camThread = thread
        camHandler = h

        val reader = ImageReader.newInstance(640, 480, ImageFormat.JPEG, 2)
        reader.setOnImageAvailableListener({ r ->
            val img = runCatching { r.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
            try {
                val now = System.currentTimeMillis()
                if (running.get() && now - lastSentMs >= FRAME_INTERVAL_MS) {
                    val buf = img.planes[0].buffer
                    val jpg = ByteArray(buf.remaining())
                    buf.get(jpg)
                    if (jpg.size > 512 && jpg[0] == 0xFF.toByte() && jpg[1] == 0xD8.toByte()) {
                        val frame = ByteArray(1 + jpg.size)
                        frame[0] = 0x05
                        System.arraycopy(jpg, 0, frame, 1, jpg.size)
                        SophiaDeviceBridge.sendBinary(frame)
                        lastSentMs = now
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
                                    try {
                                        val req = cam.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                                            addTarget(reader.surface)
                                            set(CaptureRequest.JPEG_QUALITY, 72.toByte())
                                            set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                                        }.build()
                                        session.setRepeatingRequest(req, null, h)
                                        Log.i(TAG, "Front camera streaming active (640x480 -> [0x05] JPEG)")
                                    } catch (e: Exception) {
                                        Log.w(TAG, "Capture request failed: ${e.message}")
                                        stop()
                                    }
                                }

                                override fun onConfigureFailed(session: CameraCaptureSession) {
                                    Log.w(TAG, "Camera session configure failed")
                                    stop()
                                }
                            },
                            h,
                        )
                    } catch (e: Exception) {
                        Log.w(TAG, "createCaptureSession failed: ${e.message}")
                        stop()
                    }
                }

                override fun onDisconnected(cam: CameraDevice) {
                    stop()
                }

                override fun onError(cam: CameraDevice, error: Int) {
                    Log.w(TAG, "Camera error: $error")
                    stop()
                }
            }, h)
            return true
        } catch (e: Exception) {
            Log.w(TAG, "openCamera failed: ${e.message}")
            stop()
            return false
        }
    }

    fun stop() {
        running.set(false)
        runCatching { captureSession?.close() }
        captureSession = null
        runCatching { cameraDevice?.close() }
        cameraDevice = null
        runCatching { imageReader?.close() }
        imageReader = null
        runCatching { camThread?.quitSafely() }
        camThread = null
        camHandler = null
    }
}
