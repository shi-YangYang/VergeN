package io.github.vergen.android.enterprise

import java.util.concurrent.atomic.AtomicReference
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * Orchestrates bootstrap + heartbeat against the vergen-server:
 *
 *  - [start]: background loop drives `POST /client/heartbeat` every five
 *    minutes while the app process lives; whenever the server bumps its
 *    config_version (subscriptions/announcements changed), the callback
 *    re-syncs profiles.
 *  - [syncNow]: foreground fetch of `GET /client/bootstrap`, used by the UI
 *    after login.
 *
 * Authorization calls wrap [author]: on 401 the refresh token buys a fresh
 * pair once; only a definitive authorization rejection clears the session.
 */
class EnterpriseCoordinator(
    private val apiHolder: EnterpriseApiHolder,
    private val session: EnterpriseSession,
    private val appVersion: String,
    private val onSyncRequired: suspend (generation: Long, heartbeatVersion: String?) -> Boolean,
    private val onSessionCleared: suspend () -> Unit = {},
) {
    private val running = AtomicReference<CoroutineScope?>(null)
    private val authorLock = Mutex()
    private val generation = AtomicLong()
    val sessionGeneration: Long get() = generation.get()
    fun needsProfileSync(version: String?): Boolean =
        !version.isNullOrEmpty() && version != session.load().configVersion

    suspend fun profilesApplied(owner: Long, version: String?): Boolean = authorLock.withLock {
        if (sessionGeneration != owner) return@withLock false
        if (needsProfileSync(version)) session.update(configVersion = version)
        true
    }

    fun start(scope: CoroutineScope) {
        if (!running.compareAndSet(null, scope)) return
        scope.launch(Dispatchers.IO) {
            while (true) {
                runCatching { tick() }
                delay(HEARTBEAT_MILLIS)
            }
        }
    }

    /** Returns true when local state matched the server (nothing to re-sync). */
    suspend fun tick(): Boolean {
        val api = apiHolder.api ?: return false
        val owner = sessionGeneration
        return try {
            val serverVersion = author { token ->
                val stored = session.load()
                val response = api.heartbeat(token, appVersion, stored.configVersion.orEmpty())
                response.configVersion
            }
            if (sessionGeneration != owner) return false
            // Reconciliation can request another authorized bootstrap; don't hold authorLock here.
            onSyncRequired(owner, serverVersion?.takeIf { it.isNotEmpty() })
        } catch (e: ApiError) {
            when (e.kind) {
                ErrorKind.BAD_CREDENTIALS, ErrorKind.FORBIDDEN -> false
                else -> false
            }
        }
    }

    /** Login with password → tokens stored → immediate bootstrap. */
    suspend fun signIn(username: String, password: String): List<BootstrapSubscription> {
        val api = apiHolder.api
            ?: throw ApiError(ErrorKind.NETWORK)
        val login = withContext(Dispatchers.IO) { api.login(username, password) }
        signInWithTokens(login.accessToken, login.refreshToken, login.user ?: EnterpriseUser(username = username))
        return syncNow()
    }

    /** Accepts a token pair minted by the DingTalk QR flow. */
    suspend fun signInWithTokens(
        accessToken: String,
        refreshToken: String,
        user: EnterpriseUser? = null,
    ) = authorLock.withLock {
        generation.incrementAndGet()
        session.updateUser(user)
        session.update(
            accessToken = accessToken,
            refreshToken = refreshToken,
        )
    }

    suspend fun signOut() {
        val token = authorLock.withLock {
            val refresh = session.load().refreshToken
            clearSession()
            refresh
        }
        if (token != null) withContext(Dispatchers.IO) {
            try { apiHolder.api?.logout(token) } catch (_: ApiError) { /* Already signed out locally. */ }
        }
    }

    private suspend fun clearSession() {
        generation.incrementAndGet()
        session.clear()
        onSessionCleared()
    }

    /** Pull bootstrap only (offline-safe); used after app start with a session. */
    suspend fun syncNow(): List<BootstrapSubscription> = profileBootstrap().subscriptions

    suspend fun profileBootstrap(): BootstrapResponse {
        val api = apiHolder.api ?: throw ApiError(ErrorKind.NETWORK)
        return withContext(Dispatchers.IO) {
            author { token ->
                val bootstrap = api.bootstrap(token)
                session.updateUser(bootstrap.user)
                bootstrap
            }
        }
    }

    val isSignedIn: Boolean
        get() = !session.load().accessToken.isNullOrEmpty()

    val announcementEmployeeId: String?
        get() = session.announcementEmployeeId

    val loginUsername: String?
        get() = session.loginUsername

    // This optional UI poll must not hold the heartbeat's authorization lock or
    // clear/rotate credentials on a stale response. The normal heartbeat refreshes them.
    suspend fun currentAnnouncement(employeeId: String): EmployeeAnnouncement? =
        withAnnouncementSession(employeeId) { api, token -> api.currentAnnouncement(token) }

    suspend fun acknowledgeAnnouncement(employeeId: String, id: Long, revision: String) =
        withAnnouncementSession(employeeId) { api, token -> api.acknowledgeAnnouncement(token, id, revision) }

    private suspend fun <T> withAnnouncementSession(
        employeeId: String,
        action: suspend (EnterpriseApi, String) -> T,
    ): T = withContext(Dispatchers.IO) {
        val api = apiHolder.api ?: throw ApiError(ErrorKind.NETWORK)
        val token = session.accessFor(employeeId) ?: throw ApiError(ErrorKind.BAD_CREDENTIALS)
        action(api, token)
    }

    val accountName: String?
        get() = session.load().let { it.displayName ?: it.username }

    /**
     * Authorization wrapper. All authorized calls funnel through a single
     * mutex: the server rotates refresh tokens one-time, so two concurrent
     * 401 retries would race — the loser's refresh is already consumed and
     * the session gets wiped. Serializing makes the second caller reuse the
     * freshly stored pair.
     */
    private suspend fun <T> author(block: suspend (String) -> T): T =
        authorLock.withLock {
            val api = apiHolder.api ?: throw ApiError(ErrorKind.NETWORK)
            val stored = session.load()
            val token = stored.accessToken ?: throw ApiError(ErrorKind.BAD_CREDENTIALS)
            try {
                block(token)
            } catch (e: ApiError) {
                if (e.kind == ErrorKind.FORBIDDEN) {
                    clearSession()
                    throw e
                }
                if (e.kind != ErrorKind.BAD_CREDENTIALS) throw e

                val refreshToken = session.load().refreshToken
                    ?: run {
                        clearSession()
                        throw e
                    }
                try {
                    val refreshed = withContext(Dispatchers.IO) { api.refresh(refreshToken) }
                    session.updateUser(refreshed.user)
                    session.update(
                        accessToken = refreshed.accessToken,
                        refreshToken = refreshed.refreshToken,
                    )
                    block(refreshed.accessToken)
                } catch (refreshError: ApiError) {
                    if (refreshError.kind == ErrorKind.BAD_CREDENTIALS ||
                        refreshError.kind == ErrorKind.FORBIDDEN
                    ) {
                        clearSession()
                    }
                    throw refreshError
                }
            }
        }

    private companion object {
        const val HEARTBEAT_MILLIS = 5L * 60 * 1000
    }
}
