package com.sanchos.sophiallmnode

import android.graphics.Bitmap
import android.os.Build
import java.nio.ByteBuffer
import java.nio.ByteOrder

object ImageUtils {
    /** Encodes the given bitmap into an uncompressed TGA byte array (32-bit BGRA, Top-Down). */
    fun encodeTga(bitmap: Bitmap): ByteArray {
        val width = bitmap.width
        val height = bitmap.height
        val pixels = IntArray(width * height)
        val isHardware = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            bitmap.config == Bitmap.Config.HARDWARE
        if (isHardware) {
            val copy = checkNotNull(bitmap.copy(Bitmap.Config.ARGB_8888, false))
            try {
                copy.getPixels(pixels, 0, width, 0, 0, width, height)
            } finally {
                copy.recycle()
            }
        } else {
            bitmap.getPixels(pixels, 0, width, 0, 0, width, height)
        }

        val tgaData = ByteArray(20 + width * height * 4)
        val buffer = ByteBuffer.wrap(tgaData)
        buffer.order(ByteOrder.LITTLE_ENDIAN)
        tgaData[0] = 2 // ID Length = 2 padding bytes
        tgaData[2] = 2 // Uncompressed True-color
        tgaData[12] = (width and 0xFF).toByte()
        tgaData[13] = ((width shr 8) and 0xFF).toByte()
        tgaData[14] = (height and 0xFF).toByte()
        tgaData[15] = ((height shr 8) and 0xFF).toByte()
        tgaData[16] = 32
        tgaData[17] = 0x28
        buffer.position(20)
        buffer.asIntBuffer().put(pixels)
        return tgaData
    }
}
