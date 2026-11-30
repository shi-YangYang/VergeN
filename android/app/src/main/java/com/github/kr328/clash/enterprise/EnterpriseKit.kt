package com.github.kr328.clash.enterprise

import android.content.Context
import android.content.SharedPreferences
import com.github.kr328.clash.common.util.intent
import com.github.kr328.clash.core.Clash
import com.github.kr328.clash.service.model.Profile
import com.github.kr328.clash.service.remote.IManagedProfileVerifier
import com.github.kr328.clash.service.remote.IProfileManager
import com.github.kr328.clash.util.withProfile
import com.github.kr328.clash.MainActivity
import io.github.vergen.android.enterprise.ApiError
import io.github.vergen.android.enterprise.EnterpriseApi
import io.github.vergen.android.enterprise.EnterpriseApiHolder
import io.github.vergen.android.enterprise.BootstrapSubscription
import io.github.vergen.android.enterprise.EnterpriseCoordinator
import io.github.vergen.android.enterprise.EnterpriseSession
import com.github.kr328.clash.common.log.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.io.File
import java.util.UUID

// 生产服务地址,烧进每个客户端构建;本地内网调试时手动改回局域网地址,勿提交。
const val VERGEN_SERVER_URL = "https://106.52.87.40"

/**
 * App-facing bridge to the enterprise layer: lazily wires the session, the
 * HTTP client and the coordinator, and reconciles managed subscriptions
 * against the local profile list — the same semantics the desktop client
 * uses for its bootstrap sync.
 */
object EnterpriseKit {
    private lateinit var apiHolder: EnterpriseApiHolder
    private lateinit var session: EnterpriseSession
    lateinit var announcementMigration: Deferred<Unit>
        private set
    private lateinit var managedProfiles: SharedPreferences
    private val backgroundScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val syncLock = Mutex()
    private data class Binding(val uuid: UUID, val source: String, val key: String?)
    private data class Catalog(val generation: Long, val bindings: List<Binding>)
    @Volatile private var catalog: Catalog? = null
    private var importGeneration = -1L
    private val newImports = mutableSetOf<UUID>()

    lateinit var coordinator: EnterpriseCoordinator
        private set

    /**
     * Profiles inserted by the sync are managed: the subscription source can
     * be any third-party URL the admin chose, so "managed" is tracked per
     * uuid (persisted) rather than guessed from the source. The UI must not
     * expose update/edit/duplicate/share for them — the server pushes new
     * content via config_version and the sync refetches.
     */
    fun isManaged(profile: Profile): Boolean =
        ::managedProfiles.isInitialized &&
            managedProfiles.getStringSet(KEY_MANAGED, emptySet())
                ?.contains(profile.uuid.toString()) == true

    private fun markManaged(uuid: UUID, key: String?) {
        val id = uuid.toString()
        val managed = managedProfiles.getStringSet(KEY_MANAGED, emptySet()).orEmpty()
        val bind = key != null && managedProfiles.getString(key, null) != id
        if (id in managed && !bind) return
        managedProfiles.edit().apply {
            if (id !in managed) putStringSet(KEY_MANAGED, managed + id)
            if (key != null && bind) putString(key, id)
        }.apply()
    }

    fun apiOrNull(): io.github.vergen.android.enterprise.EnterpriseApi? {
        if (!::session.isInitialized) return null
        return apiHolder.api
    }

    @Synchronized
    fun init(context: Context) {
        if (::session.isInitialized) return

        val appContext = context.applicationContext
        session = EnterpriseSession(appContext)
        val oldAccount = session.legacyAnnouncementAccount()
        announcementMigration = backgroundScope.async(Dispatchers.IO) {
            DeviceAnnouncementOutbox.bindUpgrade(appContext, VERGEN_SERVER_URL, oldAccount)
        }
        managedProfiles = appContext.getSharedPreferences(
            MANAGED_PREFS_NAME,
            Context.MODE_PRIVATE,
        )
        apiHolder = EnterpriseApiHolder(VERGEN_SERVER_URL)

        coordinator = EnterpriseCoordinator(
            apiHolder = apiHolder,
            session = session,
            appVersion = try {
                appContext.packageManager.getPackageInfo(appContext.packageName, 0)?.versionName ?: "?"
            } catch (_: Exception) {
                "?"
            },
            onSyncRequired = { owner, revision ->
                syncProfiles(owner, startupOnly = true, onlineCheck = true, heartbeatVersion = revision)
            },
            onSessionCleared = {
                catalog = null
                withContext(Dispatchers.Main.immediate) {
                    if (coordinator.announcementEmployeeId == null) EnterpriseAnnouncementDialog.endSession()
                }
            },
        )
        coordinator.start(backgroundScope)
    }

    /**
     * Mirrors the desktop client: pull bootstrap, reconcile the managed
     * profiles — insert missing ones, commit pending ones (the fetch
     * otherwise never starts), refetch stale ones so admin-driven content
     * updates arrive without manual interaction. Obsolete managed profiles
     * are removed only after the complete replacement set is ready.
     */
    suspend fun syncProfiles(startupOnly: Boolean = false): Boolean =
        syncProfiles(coordinator.sessionGeneration, startupOnly, onlineCheck = false, heartbeatVersion = null)

    private suspend fun syncProfiles(
        owner: Long, startupOnly: Boolean, onlineCheck: Boolean, heartbeatVersion: String?,
    ): Boolean = withContext(Dispatchers.IO) {
        syncLock.withLock {
            if (coordinator.sessionGeneration != owner) return@withContext false
            if (importGeneration != owner) {
                newImports.clear()
                importGeneration = owner
            }
            val previous = catalog
            if (startupOnly && previous?.generation == owner &&
                (!onlineCheck || (heartbeatVersion != null && !coordinator.needsProfileSync(heartbeatVersion)))
            ) {
                val ok = !onlineCheck || previous.bindings.isEmpty() || withProfile { repairProfiles(previous) }
                if (!ok) catalog = null
                return@withContext ok && coordinator.sessionGeneration == owner
            }
            catalog = null
            repeat(SYNC_ATTEMPTS) { attempt ->
                try {
                    val bootstrap = coordinator.profileBootstrap()
                    if (coordinator.sessionGeneration != owner) return@withContext false
                    val subscriptions = bootstrap.subscriptions
                    val version = bootstrap.configVersion?.takeIf { it.isNotEmpty() } ?: heartbeatVersion
                    val refreshStale = coordinator.needsProfileSync(version)
                    if (subscriptions.isEmpty()) {
                        catalog = Catalog(owner, emptyList())
                        newImports.clear()
                        return@withContext coordinator.profilesApplied(owner, version)
                    }

                    val synced = withProfile {
                        val claimed = mutableSetOf<UUID>()
                        val stale = mutableSetOf<UUID>()
                        val knownManaged = managedProfiles.getStringSet(KEY_MANAGED, emptySet()).orEmpty().toSet()
                        val bindings = subscriptions.mapNotNull { subscription ->
                            if (coordinator.sessionGeneration != owner) return@withProfile false
                            val uniqueName = subscription.name.isNotBlank() &&
                                subscriptions.count { it.name.trim() == subscription.name.trim() } == 1
                            try {
                                reconcileBinding(owner, subscription, uniqueName, claimed, if (refreshStale) stale else null)
                            } catch (e: Exception) {
                                if (e is kotlinx.coroutines.CancellationException) throw e
                                Log.w("Company subscription reconciliation deferred", e)
                                null
                            }
                        }
                        if (coordinator.sessionGeneration != owner) return@withProfile false
                        val confirmed = Catalog(owner, bindings)
                        catalog = confirmed
                        // A pending edit or bad first import must not block repairs on confirmed peers.
                        if (!repairProfiles(confirmed) || bindings.size != subscriptions.size ||
                            catalog !== confirmed || coordinator.sessionGeneration != owner
                        ) return@withProfile false

                        for (binding in bindings.filter { it.uuid in stale }) {
                            if (!isCurrent(confirmed, binding)) return@withProfile false
                            val profile = queryByUUID(binding.uuid)
                            if (profile?.imported != true || profile.pending || profile.source != binding.source) {
                                return@withProfile false
                            }
                            // A repair just installed new content; don't schedule a second fetch.
                            if (System.currentTimeMillis() - profile.updatedAt > REFETCH_MILLIS) update(binding.uuid)
                        }
                        val retained = bindings.map { it.uuid.toString() }.toSet()
                        val obsolete = queryAll().filter {
                            it.uuid.toString() in knownManaged && it.uuid.toString() !in retained
                        }
                        check(catalog === confirmed && coordinator.sessionGeneration == owner)
                        val active = queryActive()
                        if ((active == null && bindings.any { it.uuid in newImports }) || obsolete.any { it.uuid == active?.uuid }) {
                            val replacement = queryByUUID(bindings.first().uuid)
                            check(replacement?.imported == true) { "Replacement subscription is not ready" }
                            if (!selectIfCurrent(active?.uuid, replacement.uuid)) {
                                val selected = queryActive()
                                check(selected != null && selected.uuid != active?.uuid) { "Selection changed; cleanup deferred" }
                            }
                        }
                        for (profile in obsolete) {
                            check(catalog === confirmed && coordinator.sessionGeneration == owner)
                            check(deleteInactive(profile.uuid)) { "Subscription became active; cleanup deferred" }
                            val managed = managedProfiles.getStringSet(KEY_MANAGED, emptySet()).orEmpty().toMutableSet()
                            managed.remove(profile.uuid.toString())
                            val editor = managedProfiles.edit().putStringSet(KEY_MANAGED, managed)
                            managedProfiles.all.filter { (key, value) ->
                                key.startsWith("subscription:") && value == profile.uuid.toString()
                            }.keys.forEach { editor.remove(it) }
                            editor.apply()
                        }
                        true
                    }
                    if (synced && coordinator.profilesApplied(owner, version)) {
                        newImports.clear()
                        return@withContext true
                    }
                    catalog = null
                    return@withContext false
                } catch (e: Throwable) {
                    catalog = null
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    Log.w("sync attempt ${attempt + 1} failed", e)
                    if (!isTransient(e) || attempt == SYNC_ATTEMPTS - 1) return@withContext false
                    if (coordinator.sessionGeneration != owner) return@withContext false
                    delay(SYNC_RETRY_MILLIS)
                }
            }
            false
        }
    }

    private suspend fun IProfileManager.reconcileBinding(
        owner: Long, subscription: BootstrapSubscription, uniqueName: Boolean, claimed: MutableSet<UUID>,
        stale: MutableSet<UUID>?,
    ): Binding? {
        val key = subscription.id?.takeIf { it > 0 }?.let { "subscription:$VERGEN_SERVER_URL:$it" }
        val bound = key?.let { managedProfiles.getString(it, null) }
        val allBound = managedProfiles.all.filterKeys { it.startsWith("subscription:") }.values.toSet()
        val matches = queryAll().filter {
            val id = it.uuid.toString()
            it.uuid !in claimed && (id == bound || (id !in allBound && isManaged(it) &&
                (it.source == subscription.url || (uniqueName && it.name.trim() == subscription.name.trim()))))
        }
        val active = queryActive()?.uuid
        val profile = matches.firstOrNull { it.uuid.toString() == bound }
            ?: matches.firstOrNull { it.uuid == active }
            ?: matches.firstOrNull()
        if (coordinator.sessionGeneration != owner) return null
        val uuid = profile?.uuid ?: create(Profile.Type.Url, subscription.name, subscription.url).also {
            markManaged(it, key)
        }
        claimed.add(uuid)
        if (profile?.imported == true && profile.pending) return null
        val changed = profile != null && (profile.name != subscription.name || profile.source != subscription.url)
        if (profile == null || profile.pending || changed) {
            try {
                if (profile != null && changed) {
                    patch(uuid, subscription.name, subscription.url, profile.interval, profile.ageSecretKey)
                }
                commit(uuid, null)
            } catch (e: Exception) {
                // Discard only the source-rotation edit we created; a first import remains pending for retry.
                if (profile?.imported == true && changed) release(uuid)
                throw e
            }
            if (profile?.imported != true) newImports.add(uuid)
        } else if (System.currentTimeMillis() - profile.updatedAt > REFETCH_MILLIS) {
            stale?.add(uuid)
        }
        if (coordinator.sessionGeneration != owner) return null
        markManaged(uuid, key)
        return Binding(uuid, subscription.url, key)
    }

    private fun isCurrent(confirmed: Catalog, binding: Binding): Boolean {
        val uuid = binding.uuid.toString()
        return catalog === confirmed && coordinator.sessionGeneration == confirmed.generation &&
            uuid in managedProfiles.getStringSet(KEY_MANAGED, emptySet()).orEmpty() &&
            (binding.key == null || managedProfiles.getString(binding.key, null) == uuid)
    }

    private suspend fun IProfileManager.repairProfiles(confirmed: Catalog): Boolean {
        var ready = true
        for (binding in confirmed.bindings) {
            val verifier = object : IManagedProfileVerifier {
                override fun isCurrent(): Boolean = EnterpriseKit.isCurrent(confirmed, binding)

                // The parser temporarily changes mihomo globals, even for a dry run.
                // Run it here, outside the service process hosting the employee's VPN.
                override suspend fun prepare(directory: String, ageSecretKey: String?, download: Boolean): Boolean =
                    withContext(Dispatchers.IO) {
                        isCurrent() && Clash.prepareManaged(File(directory), binding.source.takeIf { download }, ageSecretKey)
                    }
            }
            try {
                if (!repairManaged(binding.uuid, binding.source, verifier)) {
                    ready = false
                }
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
                Log.w("Company profile ${binding.uuid} repair deferred", e)
                ready = false
            }
        }
        return ready
    }
}

private const val SYNC_ATTEMPTS = 12
private const val SYNC_RETRY_MILLIS = 3000L
private const val REFETCH_MILLIS = 5L * 60 * 1000
private const val MANAGED_PREFS_NAME = "vergen_managed_profiles"
private const val KEY_MANAGED = "managed_uuids"

private fun isTransient(e: Throwable): Boolean =
    e is io.github.vergen.android.enterprise.ApiError &&
        (e.kind == io.github.vergen.android.enterprise.ErrorKind.NETWORK ||
            e.kind == io.github.vergen.android.enterprise.ErrorKind.HTTP)
