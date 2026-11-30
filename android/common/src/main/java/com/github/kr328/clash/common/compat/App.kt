package com.github.kr328.clash.common.compat

import android.app.ActivityThread
import android.app.Application
import android.graphics.drawable.AdaptiveIconDrawable
import android.graphics.drawable.Drawable
import android.os.Build
import com.github.kr328.clash.common.log.Log
import java.io.File

val Application.currentProcessName: String
    get() {
        if (Build.VERSION.SDK_INT >= 28)
            return Application.getProcessName()

        return try {
            ActivityThread.currentProcessName()
        } catch (throwable: Throwable) {
            Log.w("Resolve process name: $throwable")

            // Android before P exposes the process name in argv[0], even without hidden APIs.
            runCatching {
                File("/proc/self/cmdline").bufferedReader().use { it.readLine()?.substringBefore('\u0000') }
            }.getOrNull()?.takeIf { it.isNotEmpty() } ?: packageName
        }
    }

fun Drawable.foreground(): Drawable {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
        this is AdaptiveIconDrawable && this.background == null
    ) {
        return this.foreground
    }
    return this
}
