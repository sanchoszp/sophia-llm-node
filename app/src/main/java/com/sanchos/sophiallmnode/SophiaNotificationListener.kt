package com.sanchos.sophiallmnode

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/**
 * Optional voice-secretary NotificationListenerService.
 * Forwards important whitelisted notifications (couriers, banks, smart home, calls)
 * to CyberGirl Hub (:8787/api/phone/notification) with rate-limiting.
 */
class SophiaNotificationListener : NotificationListenerService() {
    private val io = Executors.newSingleThreadExecutor()
    @Volatile private var lastKey = ""
    @Volatile private var lastSentMs = 0L

    private val allowedPackages = setOf(
        "ua.novaposhta.android",
        "ua.ukrposhta.app",
        "ua.gov.diia.app",
        "com.ukrainealarm",
        "com.tuya.smart",
        "com.tuya.smartlife",
        "ua.privatbank.ap24",
        "com.ftband.mono",
        "com.samsung.android.incallui",
        "com.google.android.dialer",
    )

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        if (sbn == null) return
        val pkg = sbn.packageName ?: return
        if (pkg == packageName) return
        if (sbn.isOngoing) return
        if (pkg !in allowedPackages) return

        val extras = sbn.notification?.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        val text = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()?.trim().orEmpty()
        if (title.isEmpty() && text.isEmpty()) return

        val key = "$pkg|$title|$text"
        val now = System.currentTimeMillis()
        if (key == lastKey && now - lastSentMs < 30_000L) return
        if (now - lastSentMs < 12_000L) return
        lastKey = key
        lastSentMs = now

        io.execute {
            runCatching {
                val payload = JSONObject()
                    .put("pkg", pkg)
                    .put("title", title.take(120))
                    .put("text", text.take(260))
                    .toString()
                val conn = (URL("http://127.0.0.1:8787/api/phone/notification").openConnection() as HttpURLConnection).apply {
                    requestMethod = "POST"
                    connectTimeout = 1500
                    readTimeout = 2000
                    doOutput = true
                    setRequestProperty("Content-Type", "application/json")
                }
                conn.outputStream.use { it.write(payload.toByteArray(Charsets.UTF_8)) }
                conn.responseCode
                conn.disconnect()
            }
        }
    }

    override fun onDestroy() {
        io.shutdownNow()
        super.onDestroy()
    }
}
