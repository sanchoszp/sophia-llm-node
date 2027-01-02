package com.sanchos.sophiallmnode

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

class LlmNodeService : Service() {

    private var server: LanApiServer? = null
    private var hubManager: HubProcessManager? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    @Volatile private var watchdogThread: Thread? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_UNLOAD -> {
                unloadAllEngines()
                updateNotification("LLM unloaded · ${HubProcessManager.lastStatus}")
                return START_STICKY
            }
            ACTION_RESTART_HUB -> {
                hubManager?.restart()
                return START_STICKY
            }
        }

        if (server == null) {
            acquireWakeLock()
            val s = LanApiServer(applicationContext) { status ->
                lastStatus = status
                updateNotification("$status · ${HubProcessManager.lastStatus}")
            }
            server = s
            startForegroundWithNotification("Starting LLM :8770 + Hub :8787...")
            s.start()
            isRunning = true
            lastUrl = s.lanUrl()
            lastStatus = "Running at $lastUrl"

            val hub = HubProcessManager(applicationContext) { hubSt ->
                updateNotification("$lastStatus · $hubSt")
            }
            hubManager = hub
            hub.start()
            SophiaDeviceBridge.start()
            startWatchdog()

            updateNotification("$lastStatus · ${HubProcessManager.lastStatus}")
            Log.i(TAG, "Sophia All-in-One started at $lastUrl + :8787")
        }
        return START_STICKY
    }

    override fun onDestroy() {
        isRunning = false
        runCatching { watchdogThread?.interrupt() }
        watchdogThread = null
        runCatching { SophiaDeviceBridge.stop() }
        runCatching { hubManager?.stop() }
        hubManager = null
        runCatching { server?.stop() }
        server = null
        releaseWakeLock()
        lastStatus = "Stopped"
        super.onDestroy()
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld != true) {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "SophiaLlmNode::ServerLock").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
        if (wifiLock?.isHeld != true) {
            runCatching {
                val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
                val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                } else {
                    @Suppress("DEPRECATION")
                    WifiManager.WIFI_MODE_FULL_HIGH_PERF
                }
                wifiLock = wm.createWifiLock(mode, "SophiaLlmNode::WifiLock").apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }.onFailure {
                Log.w(TAG, "WifiLock acquire failed: ${it.message}")
            }
        }
    }

    private fun releaseWakeLock() {
        runCatching {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        }
        wakeLock = null
        runCatching {
            if (wifiLock?.isHeld == true) wifiLock?.release()
        }
        wifiLock = null
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        Log.w(TAG, "Foreground service timeout callback (fgsType=$fgsType), refreshing locks")
        acquireWakeLock()
    }

    @Suppress("DEPRECATION")
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // Note: TRIM_MEMORY_RUNNING_CRITICAL = 15, while TRIM_MEMORY_UI_HIDDEN = 20,
        // TRIM_MEMORY_BACKGROUND = 40, TRIM_MEMORY_MODERATE = 60, TRIM_MEMORY_COMPLETE = 80.
        // Only unload on genuine critical memory pressure (15 or >= 80), never on UI_HIDDEN/BACKGROUND/MODERATE.
        if (level == TRIM_MEMORY_RUNNING_CRITICAL || level >= TRIM_MEMORY_COMPLETE) {
            Log.w(TAG, "onTrimMemory(level=$level): unloading Gemma LLM engine to protect Hub :8787 from OOM")
            runCatching { unloadAllEngines() }
            updateNotification("LLM unloaded (low RAM) · ${HubProcessManager.lastStatus}")
        }
    }

    override fun onLowMemory() {
        super.onLowMemory()
        Log.w(TAG, "onLowMemory(): unloading Gemma LLM engine to keep Hub :8787 alive")
        runCatching { unloadAllEngines() }
        updateNotification("LLM unloaded (low RAM) · ${HubProcessManager.lastStatus}")
    }

    private fun unloadAllEngines() {
        runCatching { server?.unloadEngine() }
        Thread {
            runCatching {
                val conn = java.net.URL("http://127.0.0.1:8787/v1/unload").openConnection() as java.net.HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 3000
                conn.readTimeout = 5000
                conn.responseCode
                conn.disconnect()
            }
        }.start()
    }

    private fun logWatchdog(msg: String) {
        Log.w(TAG, "[Watchdog] $msg")
        runCatching {
            val dir = java.io.File(HubProcessManager.dataDirPath)
            if (dir.exists()) {
                val ts = java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss", java.util.Locale.US).format(java.util.Date())
                java.io.File(dir, "watchdog.log").appendText("[$ts] [Android] $msg\n")
            }
        }
    }

    private fun startWatchdog() {
        if (watchdogThread?.isAlive == true) return
        val t = Thread({
            var healthFailStreak = 0
            var hubOfflineStreak = 0
            while (isRunning) {
                try {
                    Thread.sleep(30_000L)
                } catch (_: InterruptedException) {
                    break
                }
                if (!isRunning) break

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    val pm = getSystemService(PowerManager::class.java)
                    val th = pm?.currentThermalStatus ?: PowerManager.THERMAL_STATUS_NONE
                    if (th >= PowerManager.THERMAL_STATUS_SEVERE && (server?.isEngineLoaded() == true || server?.isRustNativeLlmActive() == true)) {
                        logWatchdog("Thermal status=$th (>= SEVERE) -> unloading Gemma engine to cool down")
                        runCatching { unloadAllEngines() }
                        updateNotification("Thermal guard (LLM paused) · ${HubProcessManager.lastStatus}")
                    }
                }

                val healthOk = runCatching {
                    val conn = java.net.URL("http://127.0.0.1:8770/health").openConnection() as java.net.HttpURLConnection
                    conn.connectTimeout = 8000
                    conn.readTimeout = 8000
                    val code = conn.responseCode
                    conn.disconnect()
                    code == 200
                }.getOrDefault(false)

                if (healthOk) {
                    healthFailStreak = 0
                } else {
                    healthFailStreak++
                    if (healthFailStreak >= 4) {
                        healthFailStreak = 0
                        if (server?.isEngineLoaded() == true) {
                            logWatchdog(":8770/health failed 4x -> self-heal unloadEngine + refresh WakeLock/WifiLock")
                            runCatching { unloadAllEngines() }
                        }
                        runCatching { acquireWakeLock() }
                    }
                }

                if (!HubProcessManager.isHubRunning && hubManager != null) {
                    hubOfflineStreak++
                    if (hubOfflineStreak >= 2) {
                        hubOfflineStreak = 0
                        logWatchdog("Hub :8787 offline for 60s -> triggering hubManager.restart()")
                        runCatching { hubManager?.restart() }
                    }
                } else {
                    hubOfflineStreak = 0
                }
            }
        }, "sophia-node-watchdog")
        t.isDaemon = true
        watchdogThread = t
        t.start()
    }

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            val ch = NotificationChannel(
                CHANNEL_ID,
                "Sophia OS (LLM + Hub)",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = "Keeps LiteRT-LM (:8770) and CyberGirl Hub (:8787) running"
            }
            nm.createNotificationChannel(ch)
        }
    }

    private fun buildNotification(text: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, LlmNodeService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setContentTitle("Sophia OS (LLM + Hub)")
            .setContentText(text)
            .setSmallIcon(android.R.drawable.stat_sys_upload_done)
            .setContentIntent(openIntent)
            .setOngoing(true)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
            .build()
    }

    private fun startForegroundWithNotification(text: String) {
        val n = buildNotification(text)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                NOTIF_ID,
                n,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK,
            )
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIF_ID,
                n,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK,
            )
        } else {
            startForeground(NOTIF_ID, n)
        }
    }

    private fun updateNotification(text: String) {
        val nm = getSystemService(NotificationManager::class.java)
        nm.notify(NOTIF_ID, buildNotification(text))
    }

    companion object {
        private const val TAG = "LlmNodeService"
        private const val CHANNEL_ID = "sophia_llm_node"
        private const val NOTIF_ID = 8770
        const val ACTION_STOP = "com.sanchos.sophiallmnode.ACTION_STOP"
        const val ACTION_UNLOAD = "com.sanchos.sophiallmnode.ACTION_UNLOAD"
        const val ACTION_RESTART_HUB = "com.sanchos.sophiallmnode.ACTION_RESTART_HUB"
        const val PREFS = "sophia_node_prefs"
        const val KEY_AUTO_START = "auto_start"

        @Volatile var isRunning: Boolean = false
        @Volatile var lastStatus: String = "Stopped"
        @Volatile var lastUrl: String = "http://127.0.0.1:8770"

        fun start(ctx: Context) {
            val intent = Intent(ctx, LlmNodeService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                ctx.startForegroundService(intent)
            } else {
                ctx.startService(intent)
            }
        }

        fun stop(ctx: Context) {
            ctx.startService(Intent(ctx, LlmNodeService::class.java).setAction(ACTION_STOP))
        }

        fun unload(ctx: Context) {
            ctx.startService(Intent(ctx, LlmNodeService::class.java).setAction(ACTION_UNLOAD))
        }

        fun restartHub(ctx: Context) {
            ctx.startService(Intent(ctx, LlmNodeService::class.java).setAction(ACTION_RESTART_HUB))
        }
    }
}
