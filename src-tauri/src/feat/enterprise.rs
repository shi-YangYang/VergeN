pub(crate) mod notices;

use crate::config::{
    Config, IProfiles, IVerge, PrfItem, PrfOption, RemoteProfileUsage, managed_profile, profiles::PROFILE_WRITE_LOCK,
    profiles::profiles_save_file_safe, profiles_append_item_safe,
};
use crate::core::notify::{Refresh, announce};
use anyhow::{Context as _, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clash_verge_draft::DraftTransaction;
use clash_verge_logging::{Type, logging};
use serde::{Deserialize, Serialize};
use smartstring::alias::String as SmartString;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{Manager as _, WebviewUrl, WebviewWindowBuilder};

static MANAGED_SYNC_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static INITIAL_MANAGED_SYNC_COMPLETE: AtomicBool = AtomicBool::new(false);

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Refresh the access token this long before its recorded expiry.
const ACCESS_REFRESH_MARGIN_SECS: i64 = 60;
/// Managed subscription auto refresh cadence (minutes).
const MANAGED_UPDATE_INTERVAL_MINUTES: u64 = 1440;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManagedFlags {
    #[serde(default)]
    pub allow_edit_profiles: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Announcement {
    pub title: String,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubscriptionOption {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: std::string::String,
    #[serde(default)]
    pub url: std::string::String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveredAnnouncement {
    pub id: i64,
    pub revision: String,
    pub title: String,
    pub content: String,
}

#[derive(Deserialize)]
struct AnnouncementResponse {
    announcement: Option<DeliveredAnnouncement>,
}

/// Mirrors EnterpriseSession; options lists every enabled subscription.
#[derive(Debug, Clone, Default, Serialize)]
pub struct EnterpriseSession {
    pub enabled: bool,
    pub authenticated: bool,
    pub announcement_epoch: u32,
    pub announcement_account: Option<String>,
    pub server_url: Option<String>,
    pub username: Option<std::string::String>,
    pub display_name: Option<std::string::String>,
    pub managed: ManagedFlags,
    pub announcement: Option<Announcement>,
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionOption>,
    pub subscription_url: Option<std::string::String>,
    pub profile_uid: Option<std::string::String>,
}

#[derive(Debug, Deserialize, Default)]
struct LoginResponse {
    #[serde(default)]
    access_token: std::string::String,
    #[serde(default)]
    refresh_token: std::string::String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    user: Option<EnterpriseUser>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EnterpriseUser {
    #[serde(default)]
    display_name: Option<std::string::String>,
}

#[derive(Debug, Deserialize, Default)]
struct ServerError {
    #[serde(default)]
    error: ServerErrorInner,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DingtalkQrStart {
    #[serde(default)]
    session_id: std::string::String,
    #[serde(default)]
    qr_url: std::string::String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DingtalkQrPoll {
    #[serde(default)]
    status: std::string::String, // pending | ok | fail | expired
    #[serde(default)]
    username: std::string::String,
    #[serde(default)]
    user: Option<EnterpriseUser>,
    #[serde(default)]
    access_token: std::string::String,
    #[serde(default)]
    refresh_token: std::string::String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    message: std::string::String,
}

/// Mirrors store.Release on the wire; the ops panel publishes one manifest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompanyRelease {
    #[serde(default)]
    pub version: std::string::String,
    #[serde(default)]
    pub notes: std::string::String,
    #[serde(default)]
    pub url: std::string::String,
    #[serde(default)]
    pub pub_date: i64,
    #[serde(default)]
    pub updater_available: bool,
}

#[derive(Debug, Deserialize, Default)]
struct ServerErrorInner {
    code: Option<std::string::String>,
    message: Option<std::string::String>,
}

#[derive(Debug, Deserialize, Default)]
struct BootstrapResponse {
    #[serde(default)]
    user: Option<EnterpriseUser>,
    #[serde(default)]
    subscription_url: std::string::String,
    #[serde(default)]
    subscriptions: Vec<SubscriptionOption>,
    #[serde(default)]
    managed: ManagedFlags,
    announcement: Option<Announcement>,
}

enum AccessOutcome {
    Access(std::string::String),
    NeedsLogin,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

fn normalize_server(server_url: &str) -> Result<std::string::String> {
    let server = server_url.trim().trim_end_matches('/').to_string();
    if !is_http_url(server.trim()) {
        return Err(anyhow!("服务器地址需为 http(s) 链接"));
    }
    if server == "http://" || server == "https://" {
        return Err(anyhow!("服务器地址无效"));
    }
    Ok(server)
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .use_rustls_tls()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent(format!("vergen-enterprise/{APP_VERSION} ({})", std::env::consts::OS))
        .build()?)
}

fn enabled_field(url: &Option<SmartString>) -> bool {
    url.as_ref().is_some_and(|u| !u.trim().is_empty())
}

fn present(token: &Option<SmartString>) -> bool {
    token.as_ref().is_some_and(|t| !t.trim().is_empty())
}

/// The core must not start on a managed device until the employee has logged in.
pub async fn core_start_allowed() -> bool {
    let data = Config::verge().await.data_arc();
    if !enabled_field(&data.enterprise_server_url) {
        return true;
    }
    present(&data.enterprise_refresh_token)
}

fn session_from(data: &IVerge, authenticated: bool) -> EnterpriseSession {
    // Outside the managed device the flags mean "no restrictions".
    let managed = if !enabled_field(&data.enterprise_server_url) {
        ManagedFlags {
            allow_edit_profiles: true,
        }
    } else {
        data.enterprise_managed_flags
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    };
    let announcement = data
        .enterprise_announcement
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let subscriptions = data
        .enterprise_subscriptions
        .as_ref()
        .and_then(|v| serde_json::from_str::<Vec<SubscriptionOption>>(v).ok())
        .unwrap_or_default();
    EnterpriseSession {
        enabled: enabled_field(&data.enterprise_server_url),
        authenticated,
        announcement_epoch: notices::session_epoch(),
        announcement_account: data.enterprise_access_token.as_deref().and_then(notices::account_key),
        server_url: data.enterprise_server_url.as_ref().map(ToString::to_string),
        username: data
            .enterprise_username
            .clone()
            .filter(|u| !u.trim().is_empty())
            .map(|u| u.to_string()),
        display_name: data
            .enterprise_display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .map(|name| name.to_string()),
        managed,
        announcement,
        subscriptions,
        subscription_url: data
            .enterprise_subscription_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .map(|u| u.to_string()),
        profile_uid: data
            .enterprise_profile_uid
            .clone()
            .filter(|u| !u.is_empty())
            .map(|u| u.to_string()),
    }
}

pub async fn session() -> EnterpriseSession {
    let data = Config::verge().await.data_arc();
    let authenticated = enabled_field(&data.enterprise_server_url) && present(&data.enterprise_access_token);
    session_from(&data, authenticated)
}

/// Apply a config mutation with write serialization, persist and commit it.
async fn persist_verge_edit(f: impl FnOnce(&mut IVerge)) -> Result<()> {
    persist_verge_change(f, false).await
}

async fn persist_verge_change(f: impl FnOnce(&mut IVerge), new_session: bool) -> Result<()> {
    let _config_write = Config::lock_config_write().await;
    let verge = Config::verge().await;
    let transaction = DraftTransaction::begin(vec![&verge])?;
    verge.edit_draft(f);
    let result: Result<()> = async {
        verge.latest_arc().save_file().await?;
        verge.apply();
        Ok(())
    }
    .await;
    if let Err(error) = result {
        transaction.rollback();
        return Err(error);
    }
    transaction.commit();
    if new_session {
        notices::reset();
    }
    drop(_config_write);
    announce(Refresh::Verge);
    Ok(())
}

async fn clear_tokens() -> Result<()> {
    INITIAL_MANAGED_SYNC_COMPLETE.store(false, Ordering::Release);
    managed_profile::clear_pending_activation();
    persist_verge_change(
        |d| {
            d.enterprise_display_name = None;
            d.enterprise_access_token = None;
            d.enterprise_refresh_token = None;
            d.enterprise_access_expires_at = None;
        },
        true,
    )
    .await
}

fn set_display_name(data: &mut IVerge, user: Option<&EnterpriseUser>) {
    data.enterprise_display_name = user
        .and_then(|user| user.display_name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(Into::into);
}

async fn store_login(
    server: &str,
    username: &str,
    access: &str,
    refresh: &str,
    expires_in: i64,
    user: Option<&EnterpriseUser>,
) -> Result<()> {
    let expires_at = unix_now() + expires_in.max(30);
    persist_verge_change(
        |d| {
            d.enterprise_server_url = Some(server.into());
            d.enterprise_username = Some(username.into());
            set_display_name(d, user);
            d.enterprise_access_token = Some(access.into());
            d.enterprise_refresh_token = Some(refresh.into());
            d.enterprise_access_expires_at = Some(expires_at);
        },
        true,
    )
    .await
}

async fn store_tokens_after_refresh(
    access: &str,
    refresh: &str,
    expires_in: i64,
    user: Option<&EnterpriseUser>,
) -> Result<()> {
    let expires_at = unix_now() + expires_in.max(30);
    persist_verge_edit(|d| {
        set_display_name(d, user);
        d.enterprise_access_token = Some(access.into());
        d.enterprise_refresh_token = Some(refresh.into());
        d.enterprise_access_expires_at = Some(expires_at);
    })
    .await
}

async fn store_bootstrap(server: &str, bootstrap: &BootstrapResponse) -> Result<()> {
    let flags = serde_json::to_value(&bootstrap.managed)?;
    let announcement = match &bootstrap.announcement {
        Some(a) => serde_json::to_value(a)?,
        None => serde_json::Value::Null,
    };
    // Only http(s) candidates reach employee hands; enabled entries act as
    // choices, first serves as the fallback.
    let mut options: Vec<SubscriptionOption> = bootstrap
        .subscriptions
        .iter()
        .filter(|s| is_http_url(&s.url))
        .cloned()
        .collect();
    if options.is_empty() {
        let url = bootstrap.subscription_url.trim();
        if is_http_url(url) {
            options.push(SubscriptionOption {
                id: None,
                name: std::string::String::new(),
                url: url.to_string(),
            });
        }
    }
    for option in &mut options {
        option.url = option.url.trim().to_string();
    }
    let list = serde_json::to_string(&options)?;
    let subscription = (!options.is_empty()).then(|| {
        let url: SmartString = options[0].url.trim().into();
        url
    });
    persist_verge_edit(|d| {
        if enabled_field(&d.enterprise_server_url) {
            d.enterprise_server_url = Some(server.into());
        }
        set_display_name(d, bootstrap.user.as_ref());
        d.enterprise_managed_flags = Some(flags);
        d.enterprise_announcement = Some(announcement);
        let previous_options = configured_subscriptions(d);
        let previous = previous_options.iter().find(|option| {
            d.enterprise_subscription_url
                .as_deref()
                .map(normalize_subscription_url)
                .as_deref()
                == Some(normalize_subscription_url(&option.url).as_str())
        });
        let replacement = previous.and_then(|previous| {
            options.iter().find(|option| {
                if let Some(id) = previous.id {
                    option.id == Some(id)
                } else {
                    !previous.name.trim().is_empty()
                        && option.name.trim() == previous.name.trim()
                        && options
                            .iter()
                            .filter(|item| item.name.trim() == previous.name.trim())
                            .count()
                            == 1
                }
            })
        });
        d.enterprise_subscriptions = Some(list.into());
        if let Some(replacement) = replacement {
            d.enterprise_subscription_url = Some(normalize_subscription_url(&replacement.url).into());
        } else if d.enterprise_subscription_url.is_none() {
            d.enterprise_subscription_url = subscription;
        }
        // A disabled selection keeps its old URL until the replacement is applied to the core.
    })
    .await
}

fn server_error_message(status: reqwest::StatusCode, body: &str) -> std::string::String {
    let parsed: ServerError = serde_json::from_str(body).unwrap_or_default();
    match (status.as_u16(), parsed.error.code.as_deref()) {
        (401, _) => "用户名或密码错误".to_string(),
        (403, _) => "账号已被停用，请联系管理员".to_string(),
        (429, _) => "尝试次数过多，请稍后再试".to_string(),
        _ => parsed
            .error
            .message
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| format!("服务器错误 ({status})")),
    }
}

async fn ensure_access(client: &reqwest::Client, server: &str) -> Result<AccessOutcome> {
    let data = Config::verge().await.data_arc();
    let access = data.enterprise_access_token.clone();
    let expires_at = data.enterprise_access_expires_at;
    let now = unix_now();
    let fresh = present(&access) && expires_at.is_none_or(|t| t > now + ACCESS_REFRESH_MARGIN_SECS);
    if fresh {
        return Ok(AccessOutcome::Access(access.unwrap_or_default().to_string()));
    }
    let Some(refresh) = data.enterprise_refresh_token.clone().filter(|t| !t.trim().is_empty()) else {
        return Ok(AccessOutcome::NeedsLogin);
    };
    let response = client
        .post(format!("{server}/api/v1/auth/refresh"))
        .json(&serde_json::json!({ "refresh_token": refresh.trim() }))
        .send()
        .await
        .map_err(|e| anyhow!("无法连接服务器 {server}: {e}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        logging!(info, Type::Cmd, "enterprise refresh rejected; clearing tokens");
        clear_tokens().await?;
        return Ok(AccessOutcome::NeedsLogin);
    }
    if !status.is_success() {
        // Transient server issues keep the refresh token so devices behind a
        // flaky network recover without a manual re-login.
        return Err(anyhow!("刷新登录失败: {}", server_error_message(status, &body)));
    }
    let parsed: LoginResponse = serde_json::from_str(&body)?;
    if parsed.access_token.is_empty() || parsed.refresh_token.is_empty() {
        return Err(anyhow!("刷新登录失败: 服务器响应无效"));
    }
    store_tokens_after_refresh(
        &parsed.access_token,
        &parsed.refresh_token,
        parsed.expires_in,
        parsed.user.as_ref(),
    )
    .await?;
    Ok(AccessOutcome::Access(parsed.access_token))
}

async fn bootstrap_fetch(client: &reqwest::Client, server: &str, access: &str) -> Result<BootstrapResponse> {
    let response = client
        .get(format!("{server}/api/v1/client/bootstrap"))
        .bearer_auth(access)
        .send()
        .await
        .map_err(|e| anyhow!("无法连接服务器 {server}: {e}"))?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow!("获取下发配置失败: {}", server_error_message(status, &body)));
    }
    Ok(response.json::<BootstrapResponse>().await?)
}

/// Canonical form for comparing subscription urls: trailing slash variations
/// must not spawn a second managed profile.
fn normalize_subscription_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

fn is_managed_subscription_item(item: &PrfItem, subscription_url: &str) -> bool {
    item.itype.as_deref() == Some("remote")
        && item
            .url
            .as_deref()
            .map(|u| normalize_subscription_url(u) == subscription_url)
            .unwrap_or(false)
}

fn configured_subscriptions(data: &IVerge) -> Vec<SubscriptionOption> {
    data.enterprise_subscriptions
        .as_ref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default()
}

pub(crate) async fn is_managed_profile(index: &str) -> bool {
    let data = Config::verge().await.data_arc();
    let profiles = Config::profiles().await.data_arc();
    let Some(server) = data.enterprise_server_url.as_deref() else {
        return false;
    };
    let options = configured_subscriptions(&data);
    profiles.get_item(index).is_ok_and(|item| {
        owned_by_server(item, server)
            || managed_option_for_item(&profiles, item, &options, server).is_some()
            || retired_legacy_selection(item, &data, &options)
    })
}

/// Keep card and tray selections aligned with the company subscription picker.
pub(crate) async fn record_managed_profile_selection() -> Result<()> {
    let profiles = Config::profiles().await.data_arc();
    let Some(uid) = profiles.current.as_ref() else {
        return Ok(());
    };
    let Ok(item) = profiles.get_item(uid) else {
        return Ok(());
    };
    let data = Config::verge().await.data_arc();
    let Some(server) = data.enterprise_server_url.as_deref() else {
        return Ok(());
    };
    let options = configured_subscriptions(&data);
    let Some(option) = managed_option_for_item(&profiles, item, &options, server) else {
        // Older clients recorded ordinary imports of the same URL as the company selection.
        if data.enterprise_profile_uid.as_ref() == Some(uid)
            && !owned_by_server(item, server)
            && !retired_legacy_selection(item, &data, &options)
        {
            persist_verge_edit(|data| {
                if data.enterprise_profile_uid.as_ref() == Some(uid) {
                    data.enterprise_profile_uid = None;
                }
            })
            .await?;
        }
        return Ok(());
    };
    let url = normalize_subscription_url(&option.url);
    if data.enterprise_profile_uid.as_ref() == Some(uid)
        && data.enterprise_subscription_url.as_deref() == Some(url.as_str())
    {
        return Ok(());
    }
    persist_verge_edit(|data| {
        data.enterprise_profile_uid = Some(uid.clone());
        data.enterprise_subscription_url = Some(url.into());
    })
    .await
}

fn managed_subscription_key(server: &str, subscription: &SubscriptionOption) -> Option<SmartString> {
    subscription
        .id
        .filter(|id| *id > 0)
        .map(|id| format!("{}/{id}", server.trim_end_matches('/')).into())
}

fn owned_by_server(item: &PrfItem, server: &str) -> bool {
    let prefix = format!("{}/", server.trim_end_matches('/'));
    item.managed_subscription_id
        .as_deref()
        .and_then(|key| key.strip_prefix(prefix.as_str()))
        .is_some_and(|suffix| suffix.parse::<i64>().is_ok() || suffix.starts_with("legacy/"))
}

fn legacy_company_card(item: &PrfItem) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| name == "公司订阅" || name.starts_with("公司订阅·"))
}

fn retired_legacy_selection(item: &PrfItem, data: &IVerge, options: &[SubscriptionOption]) -> bool {
    item.itype.as_deref() == Some("remote")
        && item.managed_subscription_id.is_none()
        && legacy_company_card(item)
        && item
            .uid
            .as_ref()
            .is_some_and(|uid| data.enterprise_profile_uid.as_ref() == Some(uid))
        && !options
            .iter()
            .any(|option| is_managed_subscription_item(item, &normalize_subscription_url(&option.url)))
}

pub(super) async fn managed_download_usage(item: &PrfItem) -> RemoteProfileUsage {
    if item.managed_subscription_id.is_some() {
        return RemoteProfileUsage::ManagedRefresh;
    }
    if legacy_company_card(item)
        && let Some(uid) = &item.uid
        && is_managed_profile(uid).await
    {
        return RemoteProfileUsage::ManagedRefresh;
    }
    RemoteProfileUsage::Personal
}

async fn remember_legacy_managed_profiles(previous: &IVerge, server: &str) -> Result<()> {
    if previous
        .enterprise_server_url
        .as_deref()
        .map(|url| url.trim_end_matches('/'))
        != Some(server.trim_end_matches('/'))
    {
        return Ok(());
    }
    let options = configured_subscriptions(previous);
    let _write_guard = PROFILE_WRITE_LOCK.lock().await;
    Config::profiles()
        .await
        .with_data_modify(|mut profiles| async move {
            let bindings: Vec<_> = profiles
                .items
                .iter()
                .flatten()
                .enumerate()
                .filter_map(|(index, item)| {
                    let uid = item.uid.as_ref()?;
                    if item.managed_subscription_id.is_some() || !legacy_company_card(item) {
                        return None;
                    }
                    let option = managed_option_for_item(&profiles, item, &options, server);
                    if option.is_none() && !retired_legacy_selection(item, previous, &options) {
                        return None;
                    }
                    let key = option
                        .and_then(|option| managed_subscription_key(server, option))
                        .unwrap_or_else(|| format!("{}/legacy/{uid}", server.trim_end_matches('/')).into());
                    Some((index, key))
                })
                .collect();
            if !bindings.is_empty()
                && let Some(items) = profiles.items.as_mut()
            {
                for (index, key) in bindings {
                    items[index].managed_subscription_id = Some(key);
                }
                profiles.save_file().await?;
            }
            Ok((profiles, ()))
        })
        .await
}

fn obsolete_managed_profiles(known: &HashSet<SmartString>, retained: &[SmartString]) -> Vec<SmartString> {
    if retained.is_empty() {
        return Vec::new();
    }
    known.iter().filter(|uid| !retained.contains(uid)).cloned().collect()
}

fn plan_managed_cleanup(
    candidate: &mut IProfiles,
    obsolete: &[SmartString],
) -> Result<Vec<crate::config::profiles::ProfileDeletePlan>> {
    anyhow::ensure!(
        !candidate.current.as_ref().is_some_and(|uid| obsolete.contains(uid)),
        "The obsolete subscription became active; cleanup deferred"
    );
    let mut cleanup = Vec::new();
    for uid in obsolete {
        if candidate.get_item(uid).is_ok() {
            let (_, plan) = candidate.plan_delete_item(uid)?;
            cleanup.push(plan);
        }
    }
    Ok(cleanup)
}

async fn cleanup_managed_profiles(obsolete: &[SmartString]) -> Result<()> {
    if obsolete.is_empty() {
        return Ok(());
    }
    let _write_guard = PROFILE_WRITE_LOCK.lock().await;
    Config::profiles()
        .await
        .with_data_modify(|mut candidate| async move {
            let cleanup = plan_managed_cleanup(&mut candidate, obsolete)?;
            candidate.save_file().await?;
            for plan in cleanup {
                plan.cleanup().await;
            }
            Ok((candidate, ()))
        })
        .await?;
    announce(Refresh::Profiles);
    Ok(())
}

fn matches_managed_profile(
    item: &PrfItem,
    subscription: &SubscriptionOption,
    key: Option<&SmartString>,
    server: &str,
    unique_name: bool,
) -> bool {
    if item.itype.as_deref() != Some("remote") {
        return false;
    }
    if let Some(bound) = item.managed_subscription_id.as_ref() {
        if key == Some(bound) {
            return true;
        }
        let legacy = item
            .uid
            .as_ref()
            .map(|uid| format!("{}/legacy/{uid}", server.trim_end_matches('/')));
        if legacy.as_deref() != Some(bound.as_str()) {
            return false;
        }
    }
    (legacy_company_card(item) && is_managed_subscription_item(item, &normalize_subscription_url(&subscription.url)))
        || (unique_name
            && !subscription.name.trim().is_empty()
            && item.name.as_deref() == Some(format!("公司订阅·{}", subscription.name.trim()).as_str()))
}

fn matching_managed_uids(
    profiles: &IProfiles,
    subscription: &SubscriptionOption,
    options: &[SubscriptionOption],
    server: &str,
) -> (Option<SmartString>, Vec<SmartString>) {
    let key = managed_subscription_key(server, subscription);
    // Legacy cards have no ID. Adopt their company name only when it is unambiguous.
    let unique_name = options
        .iter()
        .filter(|option| option.name.trim() == subscription.name.trim())
        .count()
        == 1;
    let items = profiles.items.as_deref().unwrap_or_default();
    let already_bound = key.as_ref().is_some_and(|key| {
        items
            .iter()
            .any(|item| item.itype.as_deref() == Some("remote") && item.managed_subscription_id.as_ref() == Some(key))
    });
    let mut matches: Vec<SmartString> = items
        .iter()
        .filter(|item| !already_bound || item.managed_subscription_id == key)
        .filter(|item| matches_managed_profile(item, subscription, key.as_ref(), server, unique_name))
        .filter_map(|item| item.uid.clone())
        .collect();
    let uid = (!matches.is_empty()).then(|| {
        let active = matches
            .iter()
            .position(|uid| profiles.current.as_ref() == Some(uid))
            .unwrap_or(0);
        matches.remove(active)
    });
    (uid, matches)
}

fn managed_option_for_item<'a>(
    profiles: &IProfiles,
    item: &PrfItem,
    options: &'a [SubscriptionOption],
    server: &str,
) -> Option<&'a SubscriptionOption> {
    let uid = item.uid.as_ref()?;
    if item.itype.as_deref() != Some("remote") || (item.managed_subscription_id.is_none() && !legacy_company_card(item))
    {
        return None;
    }
    options.iter().find(|option| {
        let (primary, duplicates) = matching_managed_uids(profiles, option, options, server);
        primary.as_ref() == Some(uid) || duplicates.contains(uid)
    })
}

async fn import_managed_profile(subscription: &SubscriptionOption) -> Result<(SmartString, Vec<SmartString>)> {
    import_managed_profile_for(subscription, None).await
}

async fn import_managed_profile_for(
    subscription: &SubscriptionOption,
    requested: Option<&SmartString>,
) -> Result<(SmartString, Vec<SmartString>)> {
    let subscription_url = normalize_subscription_url(&subscription.url);
    let name: SmartString = if subscription.name.trim().is_empty() {
        "公司订阅".into()
    } else {
        format!("公司订阅·{}", subscription.name.trim()).into()
    };
    let data = Config::verge().await.data_arc();
    let server = data.enterprise_server_url.as_deref().unwrap_or_default();
    let key = managed_subscription_key(server, subscription);
    let _write_guard = PROFILE_WRITE_LOCK.lock().await;
    let profiles = Config::profiles().await;
    let snapshot = profiles.data_arc();
    let (uid, duplicates) = matching_managed_uids(&snapshot, subscription, &configured_subscriptions(&data), server);
    let uid = match requested {
        Some(requested) => {
            anyhow::ensure!(
                uid.as_ref() == Some(requested) || duplicates.contains(requested),
                "Managed profile selection changed"
            );
            Some(requested.clone())
        }
        None => uid,
    };
    let uid = if let Some(uid) = uid {
        let previous = snapshot.get_item(&uid)?;
        let source_changed =
            previous.url.as_deref().map(normalize_subscription_url).as_deref() != Some(subscription_url.as_str());
        let needs_download = source_changed || !managed_profile::is_healthy(previous.file.as_deref()).await?;
        let mut downloaded = if needs_download {
            Some(
                PrfItem::from_url_as(
                    &subscription_url,
                    Some(&name),
                    None,
                    previous.option.as_ref(),
                    RemoteProfileUsage::ManagedRefresh,
                )
                .await?,
            )
        } else {
            None
        };
        if needs_download || previous.name.as_ref() != Some(&name) || previous.managed_subscription_id != key {
            profiles
                .with_data_modify(|mut candidate| async {
                    let item = candidate
                        .items
                        .as_mut()
                        .and_then(|items| items.iter_mut().find(|item| item.uid.as_ref() == Some(&uid)))
                        .ok_or_else(|| anyhow!("Managed profile disappeared during synchronization"))?;
                    item.name = Some(name);
                    item.managed_subscription_id = key;
                    if let Some(ref mut downloaded) = downloaded {
                        if source_changed {
                            item.url = downloaded.url.clone();
                        } else {
                            downloaded.url = item.url.clone();
                        }
                        candidate
                            .update_item(&uid, downloaded, RemoteProfileUsage::ManagedRefresh)
                            .await?;
                    } else {
                        candidate.save_file().await?;
                    }
                    Ok((candidate, ()))
                })
                .await?;
        }
        uid
    } else {
        let option = PrfOption {
            update_interval: Some(MANAGED_UPDATE_INTERVAL_MINUTES),
            allow_auto_update: Some(true),
            with_proxy: Some(false),
            timeout_seconds: Some(30),
            ..PrfOption::default()
        };
        let mut item = PrfItem::from_url_as(
            &subscription_url,
            Some(&name),
            None,
            Some(&option),
            RemoteProfileUsage::ManagedImport,
        )
        .await?;
        item.managed_subscription_id = key;
        profiles_append_item_safe(&mut item).await?;
        profiles_save_file_safe().await?;
        let uid = item.uid.ok_or_else(|| anyhow!("导入公司订阅失败: 未生成配置 ID"))?;
        if snapshot.current.is_none() {
            managed_profile::source_committed(profiles.data_arc().current.as_ref(), &uid);
        }
        uid
    };
    drop(_write_guard);
    announce(Refresh::Profiles);
    Ok((uid, duplicates))
}

/// The card list and tray address a UID, not a URL. Repair precisely that card before switching.
pub(crate) async fn repair_managed_selection(uid: &SmartString) -> Result<()> {
    let profiles = Config::profiles().await;
    let snapshot = profiles.data_arc();
    let selected = snapshot.get_item(uid)?;
    if selected.itype.as_deref() != Some("remote")
        || (selected.managed_subscription_id.is_none() && !legacy_company_card(selected))
    {
        return Ok(());
    }
    let _sync_guard = MANAGED_SYNC_LOCK.lock().await;
    let data = Config::verge().await.data_arc();
    let Some(server) = data.enterprise_server_url.as_deref() else {
        return Ok(());
    };
    let subscriptions = configured_subscriptions(&data);
    let snapshot = profiles.data_arc();
    let item = snapshot.get_item(uid)?;
    if let Some(subscription) = managed_option_for_item(&snapshot, item, &subscriptions, server) {
        import_managed_profile_for(subscription, Some(uid)).await?;
        return Ok(());
    }
    if owned_by_server(item, server) || retired_legacy_selection(item, &data, &subscriptions) {
        anyhow::ensure!(
            managed_profile::is_healthy(item.file.as_deref()).await?,
            "No enabled company source for the selected card"
        );
    }
    Ok(())
}

async fn managed_profiles_need_sync(server: &str, subscriptions: &[SubscriptionOption], profiles: &IProfiles) -> bool {
    if managed_profile::activation_pending(profiles.current.as_ref()) {
        return true;
    }
    for subscription in subscriptions {
        let (uid, duplicates) = matching_managed_uids(profiles, subscription, subscriptions, server);
        let Some(item) = uid.as_ref().and_then(|uid| profiles.get_item(uid).ok()) else {
            return true;
        };
        if !duplicates.is_empty()
            || !is_managed_subscription_item(item, &normalize_subscription_url(&subscription.url))
            || managed_subscription_key(server, subscription)
                .is_some_and(|key| item.managed_subscription_id.as_ref() != Some(&key))
            || !managed_profile::is_healthy(item.file.as_deref()).await.unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn current_profile_uid(profiles: &IProfiles) -> Option<SmartString> {
    profiles
        .current
        .as_ref()
        .filter(|uid| profiles.get_item(uid).is_ok())
        .cloned()
}

fn retained_profile_uid(
    profiles: &IProfiles,
    subscriptions: &[SubscriptionOption],
    managed_uid: Option<&SmartString>,
) -> Option<SmartString> {
    current_profile_uid(profiles).filter(|uid| {
        managed_uid != Some(uid)
            || profiles.get_item(uid).is_ok_and(|item| {
                subscriptions.iter().any(|subscription| {
                    is_managed_subscription_item(item, &normalize_subscription_url(&subscription.url))
                })
            })
    })
}

async fn sync_managed_profiles(activate_current: bool) -> Result<bool> {
    let had_current = current_profile_uid(&Config::profiles().await.data_arc()).is_some();
    let subscriptions = subscriptions_from_config().await;
    if subscriptions.is_empty() {
        return Ok(false);
    }
    let data = Config::verge().await.data_arc();
    let server = data.enterprise_server_url.as_deref().unwrap_or_default();
    let snapshot = Config::profiles().await.data_arc();
    let mut known: HashSet<_> = snapshot
        .items
        .iter()
        .flatten()
        .filter(|item| owned_by_server(item, server))
        .filter_map(|item| item.uid.clone())
        .collect();
    let mut imported = Vec::new();
    let mut failures = Vec::new();
    for subscription in &subscriptions {
        match import_managed_profile(subscription).await {
            Ok((uid, duplicates)) => {
                known.extend(duplicates);
                imported.push(uid);
            }
            Err(error) => {
                logging!(warn, Type::Cmd, "managed profile import failed: {error:#}");
                failures.push(subscription.name.as_str());
            }
        }
    }
    let profiles = Config::profiles().await.data_arc();
    let pending = managed_profile::activation_pending(profiles.current.as_ref());
    if !failures.is_empty() {
        // Never retire the failing card. An independently repaired active source is ready to apply.
        if pending && profiles.current.as_ref().is_some_and(|uid| imported.contains(uid)) {
            activate_managed_profile(None, Some(&profiles.current)).await?;
        }
        anyhow::bail!("部分公司订阅同步失败: {}", failures.join("、"));
    }
    let obsolete = obsolete_managed_profiles(&known, &imported);
    let data = Config::verge().await.data_arc();
    let remembered = data.enterprise_profile_uid.as_ref().filter(|uid| known.contains(*uid));
    let current = retained_profile_uid(&profiles, &subscriptions, remembered).filter(|uid| !obsolete.contains(uid));
    let mut activated = false;
    // The first append assigns current without applying its runtime; existing choices stay active.
    if activate_current || pending || !had_current || current.is_none() {
        if current.is_some() {
            activate_managed_profile(None, Some(&profiles.current)).await?;
            activated = true;
        } else if let Some(uid) = imported.first() {
            activate_managed_profile(Some(uid.clone()), Some(&profiles.current)).await?;
            activated = true;
        }
    } else {
        let _write_guard = PROFILE_WRITE_LOCK.lock().await;
        record_managed_profile_selection().await?;
    }
    cleanup_managed_profiles(&obsolete).await?;
    if !imported.is_empty() {
        crate::core::timer::Timer::global().refresh().await?;
    }
    Ok(activated || !imported.is_empty())
}

async fn activate_managed_profile(
    current: Option<SmartString>,
    if_current: Option<&Option<SmartString>>,
) -> Result<()> {
    let outcome = crate::cmd::apply_profile_selection(
        IProfiles { current, items: None },
        crate::cmd::SelectionOrigin::Provisioned(if_current),
    )
    .await
    .map_err(|failure| anyhow!("切换公司订阅失败: {failure}"))?;
    if !outcome.is_valid() {
        return Err(anyhow!("激活公司订阅失败: {outcome}"));
    }
    Ok(())
}

async fn subscriptions_from_config() -> Vec<SubscriptionOption> {
    let data = Config::verge().await.data_arc();
    configured_subscriptions(&data)
}

/// Employee-side switch among the enabled company subscriptions; the url
/// must be one of the bootstrap-provided options.
pub async fn select_managed_subscription(url: &str) -> Result<EnterpriseSession> {
    let _sync_guard = MANAGED_SYNC_LOCK.lock().await;
    let url = url.trim().trim_end_matches('/').to_string();
    if !is_http_url(&url) {
        return Err(anyhow!("订阅地址需为 http(s) 链接"));
    }
    let list = subscriptions_from_config().await;
    let subscription = list
        .iter()
        .find(|option| normalize_subscription_url(&option.url) == url)
        .ok_or_else(|| anyhow!("该订阅已不可用，请同步后再选择"))?;
    let (uid, _) = import_managed_profile(subscription).await?;
    activate_managed_profile(Some(uid), None).await?;
    let data = Config::verge().await.data_arc();
    Ok(session_from(&data, true))
}

#[cfg(test)]
mod subscription_tests {
    use super::*;

    fn remote(uid: &str, url: &str) -> PrfItem {
        PrfItem {
            uid: Some(uid.into()),
            itype: Some("remote".into()),
            url: Some(url.into()),
            ..PrfItem::default()
        }
    }

    #[test]
    fn cleanup_removes_only_obsolete_company_cards_and_preserves_active_and_personal() -> Result<()> {
        let server = "https://ops.example.test";
        let mut old = remote("old", "https://example.test/retired");
        old.managed_subscription_id = Some(format!("{server}/1").into());
        let mut current = remote("current", "https://example.test/current");
        current.managed_subscription_id = Some(format!("{server}/2").into());
        let personal = remote("personal", "https://example.test/personal");
        let mut other = remote("other", "https://example.test/other");
        other.managed_subscription_id = Some("https://other.example.test/1".into());
        let mut profiles = IProfiles {
            current: Some("current".into()),
            items: Some(vec![old, current, personal, other]),
        };
        let known: HashSet<_> = profiles
            .items
            .iter()
            .flatten()
            .filter(|item| owned_by_server(item, server))
            .filter_map(|item| item.uid.clone())
            .collect();
        assert!(obsolete_managed_profiles(&known, &[]).is_empty());
        let obsolete = obsolete_managed_profiles(&known, &["current".into()]);
        assert_eq!(obsolete, vec![SmartString::from("old")]);
        let mut raced = profiles.clone();
        raced.current = Some("old".into());
        assert!(plan_managed_cleanup(&mut raced, &obsolete).is_err());
        assert!(raced.get_item("old").is_ok());
        assert_eq!(plan_managed_cleanup(&mut profiles, &obsolete)?.len(), 1);
        assert!(profiles.get_item("old").is_err());
        assert!(profiles.get_item("personal").is_ok());
        assert!(profiles.get_item("other").is_ok());
        assert_eq!(profiles.current.as_deref(), Some("current"));
        Ok(())
    }

    #[test]
    fn ordinary_heartbeats_do_not_repeat_successful_cleanup() {
        assert!(bootstrap_changed(false, Some(3), Some(3)));
        assert!(!bootstrap_changed(true, Some(3), Some(3)));
        assert!(bootstrap_changed(true, Some(3), Some(4)));
        assert!(!bootstrap_changed(true, Some(3), None));
    }

    #[test]
    fn legacy_bindings_can_migrate_without_claiming_personal_or_other_server_cards() {
        let server = "https://ops.example.test";
        let subscription = SubscriptionOption {
            id: Some(7),
            name: "Cloud".into(),
            url: "https://example.test/new".into(),
        };
        let key = managed_subscription_key(server, &subscription);
        let mut legacy = remote("old", "https://example.test/old");
        legacy.name = Some("公司订阅·Cloud".into());
        legacy.managed_subscription_id = Some(format!("{server}/legacy/old").into());
        assert!(matches_managed_profile(
            &legacy,
            &subscription,
            key.as_ref(),
            server,
            true
        ));
        assert!(matches_managed_profile(&legacy, &subscription, None, server, true));
        assert!(!matches_managed_profile(
            &legacy,
            &subscription,
            None,
            "https://other.example.test",
            true
        ));
        let personal = remote("personal", &subscription.url);
        assert!(!matches_managed_profile(
            &personal,
            &subscription,
            key.as_ref(),
            server,
            true
        ));
    }

    #[test]
    fn stable_identity_survives_link_rotation_and_adopts_only_unambiguous_legacy_cards() -> Result<()> {
        let option = SubscriptionOption {
            id: Some(7),
            name: "Cloud".into(),
            url: "https://example.test/new".into(),
        };
        let key = managed_subscription_key("https://ops.example.test", &option)
            .ok_or_else(|| anyhow!("missing subscription key"))?;
        let mut item = remote("old", "https://example.test/old");
        item.name = Some("公司订阅·Cloud".into());
        assert!(matches_managed_profile(
            &item,
            &option,
            Some(&key),
            "https://ops.example.test",
            true
        ));
        assert!(!matches_managed_profile(
            &item,
            &option,
            Some(&key),
            "https://ops.example.test",
            false
        ));
        item.managed_subscription_id = Some(key.clone());
        item.name = Some("Previous name".into());
        assert!(matches_managed_profile(
            &item,
            &option,
            Some(&key),
            "https://ops.example.test",
            false
        ));
        let other_server = managed_subscription_key("https://other.example.test", &option)
            .ok_or_else(|| anyhow!("missing subscription key"))?;
        assert!(!matches_managed_profile(
            &item,
            &option,
            Some(&other_server),
            "https://other.example.test",
            true
        ));
        let house = SubscriptionOption {
            id: Some(8),
            name: "House".into(),
            url: option.url,
        };
        let house_key = managed_subscription_key("https://ops.example.test", &house)
            .ok_or_else(|| anyhow!("missing subscription key"))?;
        assert!(!matches_managed_profile(
            &item,
            &house,
            Some(&house_key),
            "https://ops.example.test",
            true
        ));
        Ok(())
    }

    #[test]
    fn matching_cached_options_does_not_adopt_a_personal_card_sharing_the_url() {
        let subscriptions = vec![
            SubscriptionOption {
                id: None,
                name: "One".into(),
                url: "https://example.test/one".into(),
            },
            SubscriptionOption {
                id: None,
                name: "Two".into(),
                url: "https://example.test/two/".into(),
            },
        ];
        let mut profiles = IProfiles {
            current: Some("one".into()),
            items: Some(vec![remote("one", "https://example.test/one/")]),
        };
        let server = "https://ops.example.test";
        assert!(
            matching_managed_uids(&profiles, &subscriptions[0], &subscriptions, server)
                .0
                .is_none()
        );
        let mut company = remote("two", "https://example.test/two");
        company.name = Some("公司订阅·Two".into());
        profiles.items.get_or_insert_with(Vec::new).push(company);
        assert_eq!(
            matching_managed_uids(&profiles, &subscriptions[1], &subscriptions, server)
                .0
                .as_deref(),
            Some("two")
        );
        assert_eq!(current_profile_uid(&profiles).as_deref(), Some("one"));
        profiles.current = Some("two".into());
        assert_eq!(current_profile_uid(&profiles).as_deref(), Some("two"));
        profiles.current = Some("deleted".into());
        assert_eq!(current_profile_uid(&profiles), None);
    }

    #[test]
    fn preserves_enabled_selection_but_replaces_disabled_company_source() {
        let uid: SmartString = "two".into();
        let profiles = IProfiles {
            current: Some(uid.clone()),
            items: Some(vec![
                remote("one", "https://example.test/one"),
                remote("two", "https://example.test/two"),
            ]),
        };
        let mut options = vec![
            SubscriptionOption {
                id: None,
                name: "One".into(),
                url: "https://example.test/one".into(),
            },
            SubscriptionOption {
                id: None,
                name: "Two".into(),
                url: "https://example.test/two".into(),
            },
        ];
        assert_eq!(retained_profile_uid(&profiles, &options, Some(&uid)), Some(uid.clone()));
        options.pop();
        assert_eq!(retained_profile_uid(&profiles, &options, Some(&uid)), None);
        assert_eq!(retained_profile_uid(&profiles, &options, None), Some(uid));
    }

    #[test]
    fn managed_matching_requires_the_exact_remote_source() {
        assert!(is_managed_subscription_item(
            &remote("a", " https://example.test/a/ "),
            "https://example.test/a"
        ));
        assert!(!is_managed_subscription_item(
            &remote("b", "https://example.test/b"),
            "https://example.test/a"
        ));
        let mut local = remote("a", "https://example.test/a");
        local.itype = Some("local".into());
        assert!(!is_managed_subscription_item(&local, "https://example.test/a"));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthCapabilities {
    pub dingtalk_qr: bool,
}

/// Only an explicitly confirmed setting is suitable for caching across logins.
pub async fn auth_capabilities(server_url: &str) -> Result<AuthCapabilities> {
    let server = normalize_server(server_url)?;
    let client = http_client()?;
    let response = client
        .get(format!("{server}/api/v1/auth/capabilities"))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| anyhow!("无法连接服务器 {server}: {e}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("{}", server_error_message(status, &body)));
    }
    let parsed: AuthCapabilities = serde_json::from_str(&body)?;
    Ok(parsed)
}

pub async fn login(server_url: &str, username: &str, password: &str) -> Result<EnterpriseSession> {
    let server = normalize_server(server_url)?;
    if username.trim().is_empty() || password.is_empty() {
        return Err(anyhow!("请输入账号和密码"));
    }
    let client = http_client()?;
    let response = client
        .post(format!("{server}/api/v1/auth/login"))
        .json(&serde_json::json!({
            "username": username.trim(),
            "password": password,
        }))
        .send()
        .await
        .map_err(|e| anyhow!("无法连接服务器 {server}: {e}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("{}", server_error_message(status, &body)));
    }
    let parsed: LoginResponse = serde_json::from_str(&body)?;
    if parsed.access_token.is_empty() || parsed.refresh_token.is_empty() {
        return Err(anyhow!("服务器响应无效"));
    }
    activate_session(&client, &server, parsed, username.trim()).await
}

/// Shared back half of every login path: persist tokens, pull the managed
/// bootstrap and bring the core online.
async fn activate_session(
    client: &reqwest::Client,
    server: &str,
    parsed: LoginResponse,
    username: &str,
) -> Result<EnterpriseSession> {
    let _sync_guard = MANAGED_SYNC_LOCK.lock().await;
    let previous = Config::verge().await.data_arc();
    store_login(
        server,
        username,
        &parsed.access_token,
        &parsed.refresh_token,
        parsed.expires_in,
        parsed.user.as_ref(),
    )
    .await?;
    logging!(info, Type::Cmd, "enterprise login ok for {}", username);

    let mut provisioned = false;
    match bootstrap_fetch(client, server, &parsed.access_token).await {
        Ok(bootstrap) => {
            remember_legacy_managed_profiles(&previous, server).await?;
            store_bootstrap(server, &bootstrap).await?;
            match sync_managed_profiles(true).await {
                Ok(active) => {
                    provisioned = active;
                    INITIAL_MANAGED_SYNC_COMPLETE.store(true, Ordering::Release);
                }
                Err(e) => logging!(warn, Type::Cmd, "managed subscription provisioning failed: {e:#}"),
            }
        }
        Err(e) => {
            logging!(warn, Type::Cmd, "bootstrap after login failed: {e:#}");
        }
    }
    if !provisioned {
        // Ops has not configured a subscription yet: bring the core up with
        // the local config so the app stays usable.
        if let Err(e) = crate::core::CoreManager::global().update_config_forced().await {
            logging!(warn, Type::Cmd, "start core without managed subscription: {e:#}");
        }
    }

    let data = Config::verge().await.data_arc();
    Ok(session_from(&data, true))
}

fn dingtalk_window_label(server: &str, session_id: &str) -> std::string::String {
    use sha2::{Digest as _, Sha256};
    let mut digest = Sha256::new();
    digest.update(server.as_bytes());
    digest.update([0]);
    digest.update(session_id.trim().as_bytes());
    let hash: std::string::String = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    format!("dingtalk-{hash}")
}

fn dingtalk_query_value(url: &reqwest::Url, name: &str) -> Option<std::string::String> {
    let mut values = url.query_pairs().filter(|(key, _)| key == name);
    let (_, value) = values.next()?;
    if value.is_empty() || values.next().is_some() {
        return None;
    }
    Some(value.into_owned())
}

fn is_dingtalk_origin(url: &reqwest::Url) -> bool {
    url.origin().ascii_serialization() == "https://login.dingtalk.com"
        && url.username().is_empty()
        && url.password().is_none()
}

fn dingtalk_login_urls(server: &str, login_url: &str) -> Result<(reqwest::Url, reqwest::Url, std::string::String)> {
    let login = reqwest::Url::parse(login_url)?;
    let callback = reqwest::Url::parse(&format!("{server}/api/v1/auth/dingtalk/callback"))?;
    let redirect = dingtalk_query_value(&login, "redirect_uri").and_then(|value| reqwest::Url::parse(&value).ok());
    let state = dingtalk_query_value(&login, "state").ok_or_else(|| anyhow!("Missing DingTalk authorization state"))?;
    if !is_dingtalk_origin(&login)
        || login.path() != "/oauth2/auth"
        || login.fragment().is_some()
        || redirect.as_ref() != Some(&callback)
    {
        return Err(anyhow!("Invalid DingTalk authorization URL"));
    }
    Ok((login, callback, state))
}

fn dingtalk_callback_matches(url: &reqwest::Url, callback: &reqwest::Url, state: &str) -> bool {
    url.origin() == callback.origin()
        && url.path() == callback.path()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && dingtalk_query_value(url, "state").as_deref() == Some(state)
}

fn dingtalk_native_url(login: &reqwest::Url) -> Result<reqwest::Url> {
    let mut native = reqwest::Url::parse("dingtalk://dingtalkclient/page/link")?;
    native
        .query_pairs_mut()
        .extend_pairs([("url", login.as_str()), ("pc_slide", "true")]);
    Ok(native)
}

fn dingtalk_waiting_url(login: &reqwest::Url) -> Result<reqwest::Url> {
    let link = login
        .as_str()
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = include_str!("dingtalk-waiting.html").replace("{{LOGIN_URL}}", &link);
    Ok(reqwest::Url::parse(&format!(
        "data:text/html;base64,{}",
        STANDARD.encode(html)
    ))?)
}

fn dingtalk_navigation_allowed(
    url: &reqwest::Url,
    waiting: &reqwest::Url,
    callback: &reqwest::Url,
    state: &str,
) -> bool {
    url == waiting || is_dingtalk_origin(url) || dingtalk_callback_matches(url, callback, state)
}

async fn open_dingtalk_client(native: reqwest::Url) -> bool {
    #[cfg(target_os = "linux")]
    {
        // A detached xdg-open launch succeeds even when no protocol handler exists.
        let query = tokio::task::spawn_blocking(|| {
            std::process::Command::new("xdg-mime")
                .args(["query", "default", "x-scheme-handler/dingtalk"])
                .output()
        });
        let Ok(Ok(Ok(output))) = tokio::time::timeout(std::time::Duration::from_secs(2), query).await else {
            return false;
        };
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim().is_empty() {
            return false;
        }
    }
    tokio::task::spawn_blocking(move || tauri_plugin_opener::open_url(native.as_str(), None::<&str>))
        .await
        .is_ok_and(|result| result.is_ok())
}

#[cfg(test)]
mod dingtalk_tests {
    use super::*;

    #[test]
    fn authorization_urls_stay_bound_to_server_and_state() -> Result<()> {
        let server = "http://127.0.0.1:8080";
        let mut login = reqwest::Url::parse("https://login.dingtalk.com/oauth2/auth")?;
        login.query_pairs_mut().extend_pairs([
            ("redirect_uri", "http://127.0.0.1:8080/api/v1/auth/dingtalk/callback"),
            ("state", "current-session"),
            ("scope", "openid corpid"),
        ]);
        let (validated, mut callback, state) = dingtalk_login_urls(server, login.as_str())?;
        assert_eq!(
            dingtalk_query_value(&validated, "scope").as_deref(),
            Some("openid corpid")
        );
        callback
            .query_pairs_mut()
            .extend_pairs([("state", state.as_str()), ("authCode", "code")]);
        let expected = reqwest::Url::parse("http://127.0.0.1:8080/api/v1/auth/dingtalk/callback")?;
        assert!(dingtalk_callback_matches(&callback, &expected, &state));
        assert!(!dingtalk_callback_matches(&callback, &expected, "previous-session"));
        callback.set_path("/admin/");
        assert!(!dingtalk_callback_matches(&callback, &expected, &state));
        for invalid in [
            login
                .as_str()
                .replace("https://login.dingtalk.com", "http://login.dingtalk.com"),
            login
                .as_str()
                .replace("login.dingtalk.com", "login.dingtalk.com.example.com"),
            login.as_str().replace("/oauth2/auth", "/oauth/qrcode/app-key"),
            login.as_str().replace("8080", "8081"),
            format!("{login}&state=another-session"),
        ] {
            assert!(dingtalk_login_urls(server, &invalid).is_err());
        }
        assert_ne!(
            dingtalk_window_label(server, "first"),
            dingtalk_window_label(server, "second")
        );
        Ok(())
    }

    #[test]
    fn native_login_preserves_authorization_and_waiting_page_boundary() -> Result<()> {
        let server = "http://127.0.0.1:8080";
        let mut login = reqwest::Url::parse("https://login.dingtalk.com/oauth2/auth")?;
        login.query_pairs_mut().extend_pairs([
            ("redirect_uri", "http://127.0.0.1:8080/api/v1/auth/dingtalk/callback"),
            ("state", "session&<\"钉钉>"),
            ("scope", "openid corpid"),
        ]);
        let (login, callback, state) = dingtalk_login_urls(server, login.as_str())?;
        let native = dingtalk_native_url(&login)?;
        assert_eq!(native.scheme(), "dingtalk");
        assert_eq!(native.host_str(), Some("dingtalkclient"));
        assert_eq!(native.path(), "/page/link");
        assert_eq!(dingtalk_query_value(&native, "url").as_deref(), Some(login.as_str()));
        assert_eq!(dingtalk_query_value(&native, "pc_slide").as_deref(), Some("true"));

        let waiting = dingtalk_waiting_url(&login)?;
        assert!(dingtalk_navigation_allowed(&waiting, &waiting, &callback, &state));
        assert!(dingtalk_navigation_allowed(&login, &waiting, &callback, &state));
        for rejected in [
            reqwest::Url::parse("data:text/html,<script>alert(1)</script>")?,
            reqwest::Url::parse("https://login.dingtalk.com.example.com/")?,
            native,
            callback.clone(),
        ] {
            assert!(!dingtalk_navigation_allowed(&rejected, &waiting, &callback, &state));
        }
        let (_, encoded) = waiting
            .as_str()
            .split_once(',')
            .ok_or_else(|| anyhow!("Missing waiting page data"))?;
        let html = String::from_utf8(STANDARD.decode(encoded)?)?;
        assert!(html.contains("default-src 'none'"));
        assert!(!html.contains("<script"));
        assert!(html.contains(&login.as_str().replace('&', "&amp;")));
        Ok(())
    }
}

#[derive(Debug)]
pub enum DingtalkQrFailure {
    Network,
    Disabled,
}

impl std::fmt::Display for DingtalkQrFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Network => "Could not reach the company server",
            Self::Disabled => "DingTalk sign-in is not enabled",
        })
    }
}

async fn dingtalk_response(request: reqwest::RequestBuilder) -> Result<std::string::String> {
    let response = request.send().await.context(DingtalkQrFailure::Network)?;
    let status = response.status();
    let body = response.text().await.context(DingtalkQrFailure::Network)?;
    if !status.is_success() {
        let error: ServerError = serde_json::from_str(&body).unwrap_or_default();
        if error.error.code.as_deref() == Some("dingtalk_not_configured") {
            return Err(anyhow::Error::msg(DingtalkQrFailure::Disabled));
        }
        return Err(anyhow!("{}", server_error_message(status, &body)));
    }
    Ok(body)
}

pub async fn dingtalk_qr_start(app: &tauri::AppHandle, server_url: &str) -> Result<DingtalkQrStart> {
    let server = normalize_server(server_url)?;
    let client = http_client()?;
    let body = dingtalk_response(client.post(format!("{server}/api/v1/auth/dingtalk/qr/start"))).await?;
    let parsed: DingtalkQrStart = serde_json::from_str(&body)?;
    if parsed.session_id.is_empty() {
        return Err(anyhow!("服务器响应无效"));
    }
    let window = (|| -> Result<_> {
        let (login, callback, state) = dingtalk_login_urls(&server, &parsed.qr_url)?;
        let native = dingtalk_native_url(&login)?;
        let waiting = dingtalk_waiting_url(&login)?;
        let window = WebviewWindowBuilder::new(
            app,
            dingtalk_window_label(&server, &parsed.session_id),
            WebviewUrl::External(waiting.clone()),
        )
        .title("VergeN - DingTalk")
        .inner_size(860.0, 720.0)
        .center()
        .on_navigation(move |url| dingtalk_navigation_allowed(url, &waiting, &callback, &state))
        .build()?;
        Ok((window, login, native))
    })();
    let (window, login, native) = match window {
        Ok(window) => window,
        Err(error) => {
            let _ = cancel_dingtalk_session(&server, &parsed.session_id).await;
            return Err(error);
        }
    };
    let session_id = parsed.session_id.clone();
    let window_server = server.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            let server = window_server.clone();
            let session_id = session_id.clone();
            tauri::async_runtime::spawn(async move {
                let _ = cancel_dingtalk_session(&server, &session_id).await;
            });
        }
    });
    if !open_dingtalk_client(native).await
        && let Err(error) = window.navigate(login)
    {
        let _ = window.close();
        let _ = cancel_dingtalk_session(&server, &parsed.session_id).await;
        return Err(error.into());
    }
    Ok(parsed)
}

pub async fn dingtalk_qr_poll(app: &tauri::AppHandle, server_url: &str, session_id: &str) -> Result<DingtalkQrPoll> {
    let server = normalize_server(server_url)?;
    let label = dingtalk_window_label(&server, session_id);
    if app.get_webview_window(&label).is_none() {
        let _ = cancel_dingtalk_session(&server, session_id).await;
        return Ok(DingtalkQrPoll {
            status: "expired".into(),
            ..Default::default()
        });
    }
    let client = http_client()?;
    let body = dingtalk_response(
        client
            .post(format!("{server}/api/v1/auth/dingtalk/qr/poll"))
            .json(&serde_json::json!({ "session_id": session_id.trim() })),
    )
    .await?;
    let mut parsed: DingtalkQrPoll = serde_json::from_str(&body)?;
    let Some(window) = app.get_webview_window(&label) else {
        let _ = cancel_dingtalk_session(&server, session_id).await;
        return Ok(DingtalkQrPoll {
            status: "expired".into(),
            ..Default::default()
        });
    };
    if parsed.status != "pending" {
        let _ = window.close();
    }
    if parsed.status == "ok" {
        if parsed.access_token.is_empty() || parsed.refresh_token.is_empty() {
            parsed.status = "expired".into();
            return Ok(parsed);
        }
        let username = parsed.username.clone();
        let token_login = LoginResponse {
            access_token: std::mem::take(&mut parsed.access_token),
            refresh_token: std::mem::take(&mut parsed.refresh_token),
            expires_in: parsed.expires_in,
            user: parsed.user.clone(),
        };
        activate_session(&client, &server, token_login, username.trim()).await?;
    }
    Ok(parsed)
}

pub async fn dingtalk_qr_cancel(app: &tauri::AppHandle, server_url: &str, session_id: &str) -> Result<()> {
    let server = normalize_server(server_url)?;
    if let Some(window) = app.get_webview_window(&dingtalk_window_label(&server, session_id)) {
        let _ = window.close();
    }
    cancel_dingtalk_session(&server, session_id).await
}

async fn cancel_dingtalk_session(server: &str, session_id: &str) -> Result<()> {
    let client = http_client()?;
    let _ = client
        .post(format!("{server}/api/v1/auth/dingtalk/qr/cancel"))
        .json(&serde_json::json!({ "session_id": session_id.trim() }))
        .send()
        .await;
    Ok(())
}

pub async fn logout() -> Result<EnterpriseSession> {
    let (server, refresh) = {
        let data = Config::verge().await.data_arc();
        (
            data.enterprise_server_url.clone().filter(|u| !u.trim().is_empty()),
            data.enterprise_refresh_token.clone().filter(|t| !t.trim().is_empty()),
        )
    };
    if let (Some(server), Some(refresh)) = (&server, &refresh)
        && let Ok(client) = http_client()
    {
        // Server-side revocation is best effort; local cleanup always proceeds.
        let endpoint = format!("{}/api/v1/auth/logout", server.trim());
        let _ = client
            .post(endpoint)
            .json(&serde_json::json!({ "refresh_token": refresh.trim() }))
            .send()
            .await;
    }
    clear_tokens().await?;
    logging!(info, Type::Cmd, "enterprise logout");
    let data = Config::verge().await.data_arc();
    Ok(session_from(&data, false))
}

/// Refresh bootstrap data and re-provision the managed subscription.
pub async fn sync() -> Result<EnterpriseSession> {
    let _sync_guard = MANAGED_SYNC_LOCK.lock().await;
    sync_locked().await
}

async fn sync_locked() -> Result<EnterpriseSession> {
    let previous = Config::verge().await.data_arc();
    let server = {
        let data = Config::verge().await.data_arc();
        data.enterprise_server_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| anyhow!("enterprise 未配置"))?
    };
    let server = server.to_string();
    let client = http_client()?;
    let access = match ensure_access(&client, &server).await? {
        AccessOutcome::Access(access) => access,
        AccessOutcome::NeedsLogin => {
            let data = Config::verge().await.data_arc();
            return Ok(session_from(&data, false));
        }
    };
    let bootstrap = bootstrap_fetch(&client, &server, &access).await?;
    remember_legacy_managed_profiles(&previous, &server).await?;
    store_bootstrap(&server, &bootstrap).await?;
    sync_managed_profiles(false).await?;
    INITIAL_MANAGED_SYNC_COMPLETE.store(true, Ordering::Release);
    let data = Config::verge().await.data_arc();
    Ok(session_from(&data, true))
}

pub async fn heartbeat() -> bool {
    match heartbeat_once().await {
        Ok(ok) => ok,
        Err(e) => {
            logging!(debug, Type::Cmd, "enterprise heartbeat failed: {e:#}");
            false
        }
    }
}

fn release_url(server: &str, endpoint: &str) -> Result<reqwest::Url> {
    use tauri::utils::{config::BundleType, platform::bundle_type};

    let mut url = reqwest::Url::parse(&format!("{server}/api/v1/client/{endpoint}"))?;
    let mut query = url.query_pairs_mut();
    query.append_pair("platform", std::env::consts::OS);
    query.append_pair("arch", std::env::consts::ARCH);
    let installer = match bundle_type() {
        Some(BundleType::Nsis) => Some("nsis"),
        Some(BundleType::Msi) => Some("msi"),
        Some(BundleType::App) => Some("app"),
        Some(BundleType::Deb) => Some("deb"),
        Some(BundleType::Rpm) => Some("rpm"),
        Some(BundleType::AppImage) => Some("appimage"),
        _ => None,
    };
    if let Some(installer) = installer {
        query.append_pair("bundle_type", installer);
    }
    drop(query);
    Ok(url)
}

/// Poll the company release manifest; None when ops has not published one
/// or the session needs a login.
pub async fn release_check() -> Result<Option<CompanyRelease>> {
    let server = {
        let data = Config::verge().await.data_arc();
        data.enterprise_server_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| anyhow!("enterprise 未配置"))?
    };
    let client = http_client()?;
    let access = match ensure_access(&client, &server).await? {
        AccessOutcome::Access(access) => access,
        AccessOutcome::NeedsLogin => return Ok(None),
    };
    let response = client
        .get(release_url(&server, "update")?)
        .bearer_auth(&access)
        .send()
        .await
        .map_err(|e| anyhow!("无法连接服务器 {server}: {e}"))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("{}", server_error_message(status, &body)));
    }
    let parsed: CompanyRelease = serde_json::from_str(&body)?;
    if parsed.version.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(parsed))
}

/// Full auto-update through the company channel: the updater plugin fetches
/// the tauri-format manifest from the company server, downloads and
/// signature-verifies the artifact, replaces the bundle and restarts.
/// Returns Ok(false) when server has no newer release.
pub async fn updater_autoinstall(
    app: tauri::AppHandle,
    on_progress: impl FnMut(usize, Option<u64>) + Send + 'static,
) -> Result<bool> {
    use tauri_plugin_updater::UpdaterExt as _;
    let server = {
        let data = Config::verge().await.data_arc();
        data.enterprise_server_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| anyhow!("enterprise 未配置"))?
    };
    let client = http_client()?;
    let access = match ensure_access(&client, &server).await? {
        AccessOutcome::Access(access) => access,
        AccessOutcome::NeedsLogin => return Err(anyhow!("登录已失效，请重新登录后更新")),
    };
    let manifest_url = release_url(&server, "updater").map_err(|e| anyhow!("更新地址无效: {e}"))?;
    let updater_builder = app
        .updater_builder()
        .endpoints(vec![manifest_url])
        .map_err(|e| anyhow!("更新端点无效: {e}"))?
        .header("Authorization", format!("Bearer {access}"))
        .map_err(|e| anyhow!("更新头无效: {e}"))?;
    // Windows reclaims resources on process exit; retain IPC so installer launch
    // or UAC failure can report an error instead of the plugin destroying it first.
    #[cfg(windows)]
    let updater_builder = updater_builder.on_before_exit(|| {});
    let updater = updater_builder.build()?;
    let Some(update) = updater.check().await.map_err(|e| anyhow!("检查更新失败: {e}"))? else {
        logging!(info, Type::Cmd, "company update: already latest");
        return Ok(false);
    };
    let version = update.version.clone();
    logging!(info, Type::Cmd, "company update: downloading {}", version);
    let bytes = update
        .download(on_progress, || {})
        .await
        .map_err(|e| anyhow!("下载或验证更新失败: {e}"))?;

    // Windows exits directly after launching NSIS and never reaches Tauri's exit handler.
    #[cfg(windows)]
    {
        crate::core::handle::Handle::global().set_is_exiting();
        Config::apply_all_and_save_file().await;
        let cleanup = super::clean_async().await;
        if !cleanup.core_stopped {
            crate::core::handle::Handle::global().clear_is_exiting();
            return Err(anyhow!(
                "无法停止代理内核，已取消更新: {}",
                cleanup.stop_error.unwrap_or_default()
            ));
        }
    }

    let installed = tokio::task::spawn_blocking(move || update.install(bytes))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result.map_err(anyhow::Error::from));
    if let Err(error) = installed {
        #[cfg(windows)]
        crate::core::handle::Handle::global().clear_is_exiting();
        return Err(anyhow!("安装更新失败: {error}"));
    }
    logging!(info, Type::Cmd, "company update {} installed; restarting", version);
    super::restart_app().await;
    Ok(true)
}

#[derive(Debug, Deserialize, Default)]
struct HeartbeatResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    config_version: Option<i64>,
}

fn bootstrap_changed(initial_complete: bool, stored: Option<i64>, remote: Option<i64>) -> bool {
    !initial_complete || remote.is_some_and(|version| stored != Some(version))
}

async fn heartbeat_once() -> Result<bool> {
    let data = Config::verge().await.data_arc();
    let Some(server) = data.enterprise_server_url.clone().filter(|u| !u.trim().is_empty()) else {
        return Ok(false);
    };
    let server = server.to_string();
    let client = http_client()?;
    let access = match ensure_access(&client, &server).await? {
        AccessOutcome::Access(access) => access,
        AccessOutcome::NeedsLogin => return Ok(false),
    };
    let response = client
        .post(format!("{server}/api/v1/client/heartbeat"))
        .bearer_auth(&access)
        .json(&serde_json::json!({
            "version": APP_VERSION,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        }))
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        // A definitive rejection means a login redo; keep tokens otherwise.
        if status == reqwest::StatusCode::UNAUTHORIZED {
            clear_tokens().await?;
        }
        return Ok(false);
    }
    let body: HeartbeatResponse = serde_json::from_str(&response.text().await.unwrap_or_default()).unwrap_or_default();
    if !(body.ok) {
        return Ok(false);
    }
    let _sync_guard = MANAGED_SYNC_LOCK.lock().await;
    let current = Config::verge().await.data_arc();
    if bootstrap_changed(
        INITIAL_MANAGED_SYNC_COMPLETE.load(Ordering::Acquire),
        current.enterprise_config_version,
        body.config_version,
    ) || managed_profiles_need_sync(
        &server,
        &configured_subscriptions(&current),
        &Config::profiles().await.data_arc(),
    )
    .await
    {
        sync_locked().await?;
        if let Some(remote) = body.config_version
            && current.enterprise_config_version != Some(remote)
        {
            persist_verge_edit(|d| d.enterprise_config_version = Some(remote)).await?;
        }
    }
    Ok(true)
}
