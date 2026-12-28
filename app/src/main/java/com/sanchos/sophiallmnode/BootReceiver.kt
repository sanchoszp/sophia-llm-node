package com.sanchos.sophiallmnode

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        val prefs = context.getSharedPreferences(LlmNodeService.PREFS, Context.MODE_PRIVATE)
        if (prefs.getBoolean(LlmNodeService.KEY_AUTO_START, true)) {
            LlmNodeService.start(context)
        }
    }
}
