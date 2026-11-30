package com.github.kr328.clash.core.bridge

import java.io.File
import java.util.Locale

// These are the data files resolved under mihomo's home (constant/path.go).
// The parser may remove or replace bad geodata, so even these must not be symlinked.
private val verifierAssetNames = setOf(
    "geosite.dat", "geoip.dat", "geoip.metadb", "geoip.db", "country.mmdb", "asn.mmdb", "bundlemrs.7z",
)

internal fun syncVerifierAssets(sourceHome: File, verifierHome: File) {
    check(verifierHome.isDirectory || verifierHome.mkdirs())
    fun assets(dir: File) = checkNotNull(dir.listFiles { _, name -> name.lowercase(Locale.ROOT) in verifierAssetNames })
    val source = if (sourceHome.exists()) assets(sourceHome).associateBy { it.name } else emptyMap()
    for ((name, file) in source) {
        check(file.isFile && file.canonicalFile == sourceHome.canonicalFile.resolve(name))
        val copy = verifierHome.resolve(name)
        val size = file.length()
        val modified = file.lastModified()
        if (copy.isFile && copy.length() == size && copy.lastModified() == modified) continue
        val staged = File.createTempFile("asset-", null, verifierHome)
        try {
            file.copyTo(staged, overwrite = true)
            check(staged.length() == size && file.lastModified() == modified)
            check(staged.setLastModified(modified) && staged.renameTo(copy))
        } finally {
            staged.delete()
        }
    }
    for (copy in assets(verifierHome)) {
        if (copy.name !in source) check(copy.delete())
    }
}
