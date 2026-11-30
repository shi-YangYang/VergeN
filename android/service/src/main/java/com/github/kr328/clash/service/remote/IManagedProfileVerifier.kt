package com.github.kr328.clash.service.remote

import com.github.kr328.kaidl.BinderInterface

@BinderInterface
interface IManagedProfileVerifier {
    fun isCurrent(): Boolean
    suspend fun prepare(directory: String, ageSecretKey: String?, download: Boolean): Boolean
}
