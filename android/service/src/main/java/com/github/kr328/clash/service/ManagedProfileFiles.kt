package com.github.kr328.clash.service

import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import java.io.File
import java.security.MessageDigest

internal object ManagedProfileFiles {
    private const val CONFIG = "config.yaml"

    private fun File.requireNoLink() {
        check(canonicalFile == parentFile!!.canonicalFile.resolve(name)) { "Unexpected profile link" }
    }

    fun digest(directory: File): List<Byte>? {
        directory.requireNoLink()
        val file = directory.resolve(CONFIG)
        file.requireNoLink()
        if (!file.exists()) return null
        check(file.isFile) { "Invalid profile file" }
        val hash = MessageDigest.getInstance("SHA-256")
        file.inputStream().buffered().use { stream ->
            val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
            while (true) {
                val size = stream.read(buffer)
                if (size == -1) break
                hash.update(buffer, 0, size)
            }
        }
        return hash.digest().toList()
    }

    fun stage(directory: File, staging: File) {
        check(staging.deleteRecursively() && staging.mkdirs()) { "Could not create profile staging directory" }
        val providers = directory.resolve("providers")
        if (!providers.exists()) return
        for (file in providers.walkTopDown().onFail { _, error -> throw error }) {
            file.requireNoLink()
            val copy = staging.resolve(file.relativeTo(directory))
            if (file.isDirectory) check(copy.mkdir()) else file.copyTo(copy)
        }
    }

    fun install(staging: File, directory: File) {
        if (!directory.exists()) {
            val parent = directory.parentFile!!
            check(parent.isDirectory || parent.mkdirs())
            check(staging.renameTo(directory)) { "Could not install profile directory" }
            return
        }

        // Keep live provider caches and unrelated files. Link new provider bytes before
        // exposing the config that refers to them; link(2) never overwrites a concurrent writer.
        val created = mutableListOf<File>()
        try {
            val providers = staging.resolve("providers")
            if (providers.isDirectory) {
                for (file in providers.walkTopDown().onFail { _, error -> throw error }) {
                    val target = directory.resolve(file.relativeTo(staging))
                    target.requireNoLink()
                    if (file.isDirectory) {
                        if (target.mkdir()) created.add(target) else check(target.isDirectory)
                    } else if (!target.exists()) {
                        try {
                            Os.link(file.path, target.path)
                            created.add(target)
                        } catch (e: ErrnoException) {
                            if (e.errno != OsConstants.EEXIST) throw e
                        }
                    } else {
                        check(target.isFile && (target.length() > 0 || file.length() == 0L))
                    }
                }
            }
            check(staging.resolve(CONFIG).renameTo(directory.resolve(CONFIG))) { "Could not replace profile file" }
        } catch (e: Exception) {
            created.asReversed().forEach { it.delete() }
            throw e
        }
    }
}
