//! Opt-in weekly warmup. No public gateway, account switching, or OS task.
use crate::models::{
    quota::{model_quota_pool, quota_pool, ModelQuota, QuotaBucket, QuotaPool},
    Account,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{Emitter, Manager};

const CONFIG_FILE: &str = "weekly_warmup.json";
const STATE_FILE: &str = "weekly_warmup_history.json";
static FILE_LOCK: Mutex<()> = Mutex::new(());
const REJECTION_COOLDOWN: i64 = 300;
const MANUAL_RETRY_DELAY: i64 = 15;
const FALLBACK_PROJECT_ID: &str = "aicode-consumers";
// Match the installed IDE's --cloud_code_endpoint (app.asar!dist/languageServer.js).
// Generation uses Daily; do not reuse the legacy Prod quota/read endpoint here.
const GENERATION_ENDPOINT: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse";
const GENERATION_FALLBACK_ENDPOINT: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Claude,
    Gemini,
    Argon,
    Carbon,
}
impl Group {
    fn pool(self) -> QuotaPool {
        match self {
            Self::Claude => QuotaPool::ThirdParty,
            Self::Gemini => QuotaPool::Gemini,
            Self::Argon => QuotaPool::Argon,
            Self::Carbon => QuotaPool::Carbon,
        }
    }
    fn key(self, account_id: &str) -> String {
        format!("{}:{self:?}", account_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub account_ids: Vec<String>,
    #[serde(deserialize_with = "deserialize_groups")]
    pub groups: Vec<Group>,
    /// Empty/missing entries choose a low-effort representative from the live catalog.
    pub models: BTreeMap<Group, String>,
}
fn deserialize_groups<'de, D>(deserializer: D) -> Result<Vec<Group>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<String> = Vec::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|item| match item.as_str() {
            "claude" => Some(Group::Claude),
            "gemini" => Some(Group::Gemini),
            "argon" => Some(Group::Argon),
            "carbon" => Some(Group::Carbon),
            _ => None,
        })
        .collect())
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            account_ids: vec![],
            groups: vec![Group::Claude, Group::Gemini, Group::Argon, Group::Carbon],
            models: BTreeMap::new(),
        }
    }
}
impl Config {
    pub fn validate(&mut self) -> Result<(), String> {
        let mut seen = HashSet::new();
        self.account_ids.retain(|id| seen.insert(id.clone()));
        self.groups.sort();
        self.groups.dedup();
        self.models.retain(|_, v| !v.trim().is_empty());
        if self.account_ids.len() > 100
            || self.models.values().any(|model| {
                model.len() > 128
                    || !model
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
            })
        {
            return Err("warmup_invalid_config".into());
        }
        if self.enabled && (self.account_ids.is_empty() || self.groups.is_empty()) {
            return Err("warmup_select_accounts_groups".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub account_id: String,
    pub group: Group,
    pub model: String,
    pub cycle_end: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// accepted means the generation API accepted the request, not proof of a reset.
    pub status: String,
    pub detail: String,
    pub reset_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<i64>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct History {
    anchors: BTreeMap<String, i64>,
    records: Vec<Record>,
}
#[derive(Default)]
pub struct Runtime {
    run: tokio::sync::Mutex<()>,
    epoch: AtomicU64,
    cancel_notify: tokio::sync::Notify,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunSummary {
    pub attempted: usize,
    pub accepted: usize,
    pub confirmed: usize,
    pub rejected: usize,
    pub unknown: usize,
    pub skipped_used: usize,
    pub skipped_claimed: usize,
    pub skipped_unavailable: usize,
    pub quota_refresh_failed: usize,
}

fn paths() -> Result<(PathBuf, PathBuf), String> {
    let root = super::account::get_data_dir()?;
    Ok((root.join(CONFIG_FILE), root.join(STATE_FILE)))
}
fn read_or_default<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| "warmup_invalid_saved_data".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(_) => Err("warmup_read_failed".into()),
    }
}
fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| "warmup_save_failed")?;
    fs::write(&temporary, bytes).map_err(|_| "warmup_save_failed")?;
    fs::rename(&temporary, path).map_err(|_| "warmup_save_failed".into())
}
pub fn config() -> Result<Config, String> {
    let _lock = FILE_LOCK.lock().map_err(|_| "warmup_lock_failed")?;
    let mut result: Config = read_or_default(&paths()?.0)?;
    result.validate()?;
    Ok(result)
}
pub fn save_config(mut value: Config) -> Result<Config, String> {
    value.validate()?;
    let _lock = FILE_LOCK.lock().map_err(|_| "warmup_lock_failed")?;
    write_atomic(&paths()?.0, &value)?;
    Ok(value)
}

fn resolve_cli_accounts(root: &Path, raw: &str, require_known: bool) -> Result<Vec<String>, String> {
    let selectors: Vec<&str> = raw.split(',').filter(|s| !s.is_empty()).collect();
    if selectors.is_empty() {
        return Ok(Vec::new());
    }
    let index_bytes = match fs::read(root.join("accounts.json")) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !require_known => None,
        Err(_) => return Err("warmup_account_missing".into()),
    };
    let Some(bytes) = index_bytes else {
        return Ok(selectors.into_iter().map(String::from).collect());
    };
    let index: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "warmup_account_missing")?;
    let accounts = index
        .get("accounts")
        .and_then(|v| v.as_array())
        .ok_or("warmup_account_missing")?;

    let mut known_emails: Vec<(String, Option<String>)> = Vec::with_capacity(accounts.len());
    for entry in accounts {
        let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let mut email = entry
            .get("email")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if email.is_none()
            && !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            if let Ok(acc_bytes) = fs::read(root.join("accounts").join(format!("{id}.json"))) {
                if let Ok(acc_json) = serde_json::from_slice::<serde_json::Value>(&acc_bytes) {
                    email = acc_json
                        .get("email")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
            }
        }
        known_emails.push((id.to_string(), email));
    }

    let mut resolved = Vec::with_capacity(selectors.len());
    for sel in selectors {
        if known_emails.iter().any(|(id, _)| id == sel) {
            resolved.push(sel.to_string());
            continue;
        }
        let email_matches: Vec<&str> = known_emails
            .iter()
            .filter(|(_, email)| {
                email
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case(sel))
            })
            .map(|(id, _)| id.as_str())
            .collect();
        match email_matches.as_slice() {
            [id] => resolved.push((*id).to_string()),
            _ if !require_known && email_matches.is_empty() => resolved.push(sel.to_string()),
            _ => return Err("warmup_account_missing".into()),
        }
    }
    Ok(resolved)
}

/// The CLI configures the same desktop scheduler; it never runs model requests.
pub fn cli_at(root: &Path, args: &[String]) -> Result<serde_json::Value, String> {
    let _lock = FILE_LOCK.lock().map_err(|_| "warmup_lock_failed")?;
    let path = root.join(CONFIG_FILE);
    let mut value: Config = read_or_default(&path)?;
    if args.is_empty() || args == ["show"] {
        value.validate()?;
        return Ok(json!({"schema_version":1,"config":value,"scheduler":"desktop_only"}));
    }
    let mut accounts_arg: Option<String> = None;
    if args == ["disable"] {
        value.enabled = false;
    } else if args.first().map(String::as_str) == Some("set") {
        if args.len() == 1 || (args.len() - 1) % 2 != 0 {
            return Err("warmup_invalid_config".into());
        }
        for pair in args[1..].chunks(2) {
            match pair[0].as_str() {
                "--enabled" => {
                    value.enabled = match pair[1].as_str() {
                        "true" => true,
                        "false" => false,
                        _ => return Err("warmup_invalid_config".into()),
                    }
                }
                "--accounts" => accounts_arg = Some(pair[1].clone()),
                "--groups" => {
                    value.groups = pair[1]
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| match s {
                            "claude" => Ok(Group::Claude),
                            "gemini" => Ok(Group::Gemini),
                            "argon" => Ok(Group::Argon),
                            "carbon" => Ok(Group::Carbon),
                            _ => Err("warmup_invalid_config"),
                        })
                        .collect::<Result<_, _>>()?
                }
                "--model-claude" => {
                    value.models.insert(Group::Claude, pair[1].clone());
                }
                "--model-gemini" => {
                    value.models.insert(Group::Gemini, pair[1].clone());
                }
                "--model-argon" => {
                    value.models.insert(Group::Argon, pair[1].clone());
                }
                "--model-carbon" => {
                    value.models.insert(Group::Carbon, pair[1].clone());
                }
                _ => return Err("warmup_invalid_config".into()),
            }
        }
    } else {
        return Err("warmup_invalid_config".into());
    }
    if let Some(raw_accounts) = accounts_arg {
        value.account_ids = resolve_cli_accounts(root, &raw_accounts, value.enabled)?;
    }
    value.validate()?;
    if value.enabled {
        // Match the CLI's tolerant index projection; unrelated legacy metadata
        // and missing summary fields must not prevent policy edits.
        let index: serde_json::Value = serde_json::from_slice(
            &fs::read(root.join("accounts.json")).map_err(|_| "warmup_account_missing")?,
        )
        .map_err(|_| "warmup_account_missing")?;
        let accounts = index
            .get("accounts")
            .and_then(|v| v.as_array())
            .ok_or("warmup_account_missing")?;
        if value.account_ids.iter().any(|id| {
            !accounts
                .iter()
                .any(|a| a.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
        }) {
            return Err("warmup_account_missing".into());
        }
    }
    fs::create_dir_all(root).map_err(|_| "warmup_save_failed")?;
    write_atomic(&path, &value)?;
    Ok(json!({"schema_version":1,"config":value,"scheduler":"desktop_only"}))
}
fn history() -> Result<History, String> {
    let _lock = FILE_LOCK.lock().map_err(|_| "warmup_lock_failed")?;
    read_or_default(&paths()?.1)
}
fn update_history(action: impl FnOnce(&mut History)) -> Result<(), String> {
    let _lock = FILE_LOCK.lock().map_err(|_| "warmup_lock_failed")?;
    let path = paths()?.1;
    let mut state: History = read_or_default(&path)?;
    action(&mut state);
    // Retain claims for ten weeks, regardless of UI history display truncation.
    let cutoff = chrono::Utc::now().timestamp() - 70 * 86400;
    state.records.retain(|r| r.started_at >= cutoff);
    write_atomic(&path, &state)
}

fn eligible(account: &Account) -> bool {
    !account.disabled
        && !account.validation_blocked
        && !account.quota.as_ref().is_some_and(|q| q.is_forbidden)
}
fn protected(account: &Account, model: &str) -> bool {
    account.protected_models.iter().any(|id| {
        id == model || super::account::normalize_protected_model_id(model).as_ref() == Some(id)
    })
}
fn weekly(account: &Account, group: Group) -> Option<&QuotaBucket> {
    let groups = account.quota.as_ref()?.quota_groups.as_ref()?;
    // A duplicate matching weekly bucket is ambiguous and must not trigger generation.
    let mut matches = groups.iter().flat_map(|g| {
        g.buckets.iter().filter(move |b| {
            quota_pool(&b.bucket_id, &g.display_name) == Some(group.pool())
                && b.window.eq_ignore_ascii_case("weekly")
        })
    });
    let bucket = matches.next()?;
    if matches.next().is_some()
        || bucket.remaining_fraction_known == Some(false)
        || !bucket.remaining_fraction.is_finite()
        || !(0.0..=1.0).contains(&bucket.remaining_fraction)
    {
        return None;
    }
    Some(bucket)
}
fn reset(bucket: &QuotaBucket) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(&bucket.reset_time)
        .ok()
        .map(|v| v.timestamp())
}
fn is_unstarted_full(bucket: &QuotaBucket) -> bool {
    bucket.reset_time.trim().is_empty() && bucket.remaining_fraction >= 1.0
}
fn effective_cycle_end(bucket: &QuotaBucket, now: i64) -> Option<i64> {
    if let Some(ts) = reset(bucket) {
        return Some(ts);
    }
    if is_unstarted_full(bucket) {
        return Some(now + 7 * 86400);
    }
    None
}
fn model_in_group(model: &ModelQuota, group: Group) -> bool {
    !model.name.contains("disabled")
        && !model.name.contains("image")
        && model_quota_pool(&model.name, model.display_name.as_deref()) == Some(group.pool())
}
fn model_has_quota(model: &ModelQuota) -> bool {
    !(model.percentage_known == Some(true)
        && model.observed_remaining_fraction.is_some_and(|f| f <= 0.0))
        && model
            .primary_quota
            .as_ref()
            .and_then(|p| p.remaining_fraction)
            .map_or(true, |f| f > 0.0)
}
fn is_deprecated(account: &Account, model: &str) -> bool {
    account
        .quota
        .as_ref()
        .is_some_and(|q| q.model_forwarding_rules.contains_key(model))
}
fn auto_model_rank(
    account: &Account,
    group: Group,
    name: &str,
) -> (bool, u8, std::cmp::Reverse<String>) {
    let lower = name.to_ascii_lowercase();
    let deprecated = is_deprecated(account, name);
    let tier = match group {
        Group::Gemini => {
            if lower.contains("flash") && (lower.contains("lite") || lower.ends_with("-low")) {
                0
            } else if lower.contains("flash") && !lower.ends_with("-high") {
                1
            } else if lower.contains("flash") {
                2
            } else if lower.ends_with("-low") {
                3
            } else {
                4
            }
        }
        Group::Claude => {
            if lower.contains("haiku") {
                0
            } else if lower.contains("sonnet") && !lower.contains("thinking") {
                1
            } else if lower.contains("sonnet") {
                2
            } else if lower.starts_with("gpt-") {
                3
            } else {
                4
            }
        }
        Group::Argon | Group::Carbon => {
            if lower.ends_with("-low") {
                0
            } else if !lower.ends_with("-high") {
                1
            } else {
                2
            }
        }
    };
    (deprecated, tier, std::cmp::Reverse(name.to_string()))
}
fn representative_candidates(account: &Account, group: Group, config: &Config) -> Vec<String> {
    let Some(quota) = account.quota.as_ref() else {
        return Vec::new();
    };
    let mut models: Vec<_> = quota
        .models
        .iter()
        .filter(|model| model_in_group(model, group) && model_has_quota(model))
        .collect();
    if let Some(selected) = config.models.get(&group).filter(|s| !s.is_empty()) {
        return models
            .into_iter()
            .find(|m| m.name == *selected)
            .map(|m| vec![m.name.clone()])
            .unwrap_or_default();
    }
    models.retain(|m| !protected(account, &m.name));
    models.sort_by_key(|m| auto_model_rank(account, group, &m.name));
    models.into_iter().map(|m| m.name.clone()).collect()
}
#[cfg(test)]
fn representative(account: &Account, group: Group, config: &Config) -> Option<String> {
    representative_candidates(account, group, config)
        .into_iter()
        .next()
}
fn record_http_status(record: &Record) -> Option<u16> {
    record.http_status.or_else(|| {
        record
            .detail
            .strip_prefix("http_")
            .and_then(|v| v.parse().ok())
    })
}
fn clear_rejection_status(status: Option<u16>) -> bool {
    matches!(
        status,
        Some(400 | 401 | 403 | 404 | 405 | 406 | 413 | 415 | 422 | 429)
    )
}
fn clear_rejection(record: &Record) -> bool {
    record.status != "unknown"
        && (clear_rejection_status(record_http_status(record))
            || record.rejection_reason.as_deref() == Some("connection_failed"))
}
fn already_claimed(
    state: &History,
    id: &str,
    group: Group,
    cycle_end: i64,
    now: i64,
    manual: bool,
) -> bool {
    state.records.iter().any(|r| {
        if r.account_id != id || r.group != group {
            return false;
        }
        let in_window = (r.cycle_end - cycle_end).abs() <= 300
            || (now < r.cycle_end
                && (cycle_end <= r.cycle_end + 43200 || now.saturating_sub(r.started_at) < 86400))
            || now.saturating_sub(r.started_at) < REJECTION_COOLDOWN;
        if !in_window {
            return false;
        }
        if manual && r.status == "rejected" && clear_rejection(r) {
            let retry_at = if record_http_status(r) == Some(429) {
                r.retry_after.unwrap_or(r.started_at + REJECTION_COOLDOWN)
            } else {
                r.started_at + MANUAL_RETRY_DELAY
            };
            return now < retry_at;
        }
        // If an earlier accepted warmup left the weekly reset sliding forward
        // (drifted >1h past its recorded cycle_end after >=1h), allow a manual retry.
        if manual
            && r.status == "accepted"
            && cycle_end > r.cycle_end + 3600
            && now.saturating_sub(r.started_at) >= 3600
        {
            return false;
        }
        true
    })
}
fn cooldown_until(state: &History, now: i64) -> Option<i64> {
    state
        .records
        .iter()
        .filter(|r| record_http_status(r) == Some(429))
        .map(|r| r.retry_after.unwrap_or(r.started_at + REJECTION_COOLDOWN))
        .filter(|until| *until > now)
        .max()
}
fn automatic_due(anchor: i64, now: i64) -> bool {
    anchor <= now
}
fn period_confirmed(before: i64, after: i64, remaining: f64, now: i64) -> bool {
    after > now && (remaining < 1.0 || (before <= now && after > before + 60))
}

#[derive(Serialize)]
pub struct ModelChoice {
    id: String,
    label: String,
    group: Group,
}
#[derive(Serialize)]
pub struct AccountChoice {
    id: String,
    label: String,
    email: String,
    unavailable: bool,
    resets: BTreeMap<Group, Option<i64>>,
    fractions: BTreeMap<Group, Option<f64>>,
}
#[derive(Serialize)]
pub struct Snapshot {
    config: Config,
    busy: bool,
    accounts: Vec<AccountChoice>,
    models: Vec<ModelChoice>,
    history: Vec<Record>,
    cooldown_until: Option<i64>,
}

#[tauri::command]
pub fn get_weekly_warmup_snapshot(app: tauri::AppHandle) -> Result<Snapshot, String> {
    let mut config = config()?;
    let accounts = super::account::list_accounts()?;
    let mut models = BTreeMap::new();
    let mut choices = Vec::new();
    for account in accounts {
        for group in [Group::Claude, Group::Gemini, Group::Argon, Group::Carbon] {
            for model in account.quota.as_ref().into_iter().flat_map(|q| &q.models) {
                if model_in_group(model, group) {
                    models.insert(
                        (group, model.name.clone()),
                        ModelChoice {
                            id: model.name.clone(),
                            label: model
                                .display_name
                                .clone()
                                .unwrap_or_else(|| model.name.clone()),
                            group,
                        },
                    );
                }
            }
        }
        let buckets: BTreeMap<Group, Option<&QuotaBucket>> =
            [Group::Claude, Group::Gemini, Group::Argon, Group::Carbon]
                .into_iter()
                .map(|g| (g, weekly(&account, g)))
                .collect();
        choices.push(AccountChoice {
            id: account.id.clone(),
            label: account
                .custom_label
                .clone()
                .or(account.name.clone())
                .unwrap_or_else(|| account.email.clone()),
            email: account.email.clone(),
            unavailable: !eligible(&account),
            resets: buckets
                .iter()
                .map(|(g, b)| (*g, b.and_then(reset)))
                .collect(),
            fractions: buckets
                .iter()
                .map(|(g, b)| (*g, b.map(|v| v.remaining_fraction)))
                .collect(),
        });
    }
    config
        .account_ids
        .retain(|id| choices.iter().any(|choice| &choice.id == id));
    let state = history()?;
    let cooldown_until = cooldown_until(&state, chrono::Utc::now().timestamp());
    let mut records = state.records;
    records.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    records.truncate(60);
    let mut model_list: Vec<ModelChoice> = models.into_values().collect();
    model_list.sort_by(|a, b| a.group.cmp(&b.group).then_with(|| a.id.cmp(&b.id)));
    Ok(Snapshot {
        config,
        busy: app.state::<Runtime>().run.try_lock().is_err(),
        accounts: choices,
        models: model_list,
        history: records,
        cooldown_until,
    })
}

#[tauri::command]
pub fn set_weekly_warmup_config(app: tauri::AppHandle, mut config: Config) -> Result<Config, String> {
    let previous_enabled = self::config().is_ok_and(|c| c.enabled);
    let accounts = super::account::list_accounts()?;
    let valid_ids: Vec<String> = config
        .account_ids
        .iter()
        .filter(|id| accounts.iter().any(|a| &a.id == *id))
        .cloned()
        .collect();
    if config.enabled && !config.account_ids.is_empty() && valid_ids.is_empty() {
        return Err("warmup_account_missing".into());
    }
    config.account_ids = valid_ids;
    let result = save_config(config)?;
    let runtime = app.state::<Runtime>();
    let epoch = runtime.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    runtime.cancel_notify.notify_waiters();
    let _ = app.emit("warmup://updated", ());
    if !previous_enabled && result.enabled {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            // Brief yield so an explicit Save + Warm Up Now sequence acquires the lock first.
            tokio::time::sleep(Duration::from_millis(400)).await;
            if handle.state::<Runtime>().epoch.load(Ordering::SeqCst) == epoch {
                let _ = run(&handle, false).await;
            }
        });
    }
    Ok(result)
}

fn generation_user_agent() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    format!(
        "antigravity/{} {}/{}",
        crate::constants::CURRENT_VERSION.as_str(),
        os,
        arch
    )
}

fn request_body(account: &Account, model: &str) -> Result<serde_json::Value, String> {
    let project = account
        .token
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(FALLBACK_PROJECT_ID);
    // Catalog IDs include routing/effort variants. A suffix is not a Gemini
    // thinkingLevel parameter and must never be stripped from Claude or Gemini.
    let upstream = account
        .quota
        .as_ref()
        .and_then(|q| q.model_forwarding_rules.get(model))
        .map(String::as_str)
        .unwrap_or(model);
    if upstream.is_empty()
        || upstream.len() > 128
        || !upstream
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
    {
        return Err("warmup_invalid_model".into());
    }
    let meta = account
        .quota
        .as_ref()
        .into_iter()
        .flat_map(|q| &q.models)
        .find(|m| m.name == model || m.name == upstream);
    let upstream_lower = upstream.to_ascii_lowercase();
    let uses_thinking = meta.is_some_and(|m| {
        m.supports_thinking == Some(true)
            || m.thinking_budget.unwrap_or(0) > 0
            || m.display_name
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains("thinking"))
    }) || upstream_lower.contains("thinking")
        || upstream_lower.starts_with("claude-")
        || upstream_lower.contains("argon")
        || upstream_lower.contains("carbon");

    let mut request_obj = json!({
        "sessionId": uuid::Uuid::new_v4().to_string(),
        "contents": [{"role": "user", "parts": [{"text": "Reply with only OK."}]}]
    });
    if !uses_thinking {
        request_obj["generationConfig"] = json!({"maxOutputTokens": 32});
    }
    Ok(json!({
        "project": project,
        "model": upstream,
        "userAgent": "antigravity",
        "requestId": format!("agent/{}/{}", chrono::Utc::now().timestamp_millis(), uuid::Uuid::new_v4()),
        "request": request_obj
    }))
}

#[derive(Debug)]
struct GenerationFailure {
    detail: String,
    http_status: Option<u16>,
    reason: Option<&'static str>,
    retry_after: Option<i64>,
    execution_uncertain: bool,
}
impl GenerationFailure {
    fn unknown(detail: &str) -> Self {
        Self {
            detail: detail.into(),
            http_status: None,
            reason: None,
            retry_after: None,
            execution_uncertain: true,
        }
    }
    fn clearly_rejected(&self) -> bool {
        !self.execution_uncertain
            && (clear_rejection_status(self.http_status)
                || self.reason == Some("connection_failed"))
    }
}

fn rejected(status: u16, bytes: &[u8], retry_header: Option<&str>, now: i64) -> GenerationFailure {
    // Only fixed categories and a timestamp are retained. Raw server errors can
    // contain account/project identifiers or credentials and are never saved.
    let value = serde_json::from_slice::<serde_json::Value>(bytes).unwrap_or_default();
    let error = value.get("error").unwrap_or(&value);
    let message = error
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let reasons = error
        .get("details")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.get("reason").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let reason = if message.contains("capacity") {
        "capacity_unavailable"
    } else if reasons.contains("quota")
        || message.contains("quota exhausted")
        || message.contains("quota exceeded")
    {
        "quota_exhausted"
    } else if status == 429
        && (reasons.contains("rate")
            || message.contains("rate limit")
            || message.contains("too many requests"))
    {
        "rate_limited"
    } else if status == 429 {
        "limited_unknown"
    } else if status == 401 {
        "unauthorized"
    } else if status == 403 {
        "permission_denied"
    } else if status == 404 {
        "model_unavailable"
    } else if status == 400 {
        "invalid_request"
    } else if status >= 500 {
        "service_unavailable"
    } else {
        "rejected"
    };
    let header_time = retry_header.and_then(|s| {
        s.parse::<i64>()
            .ok()
            .map(|seconds| now.saturating_add(seconds.max(0)))
            .or_else(|| {
                chrono::DateTime::parse_from_rfc2822(s)
                    .ok()
                    .map(|date| date.timestamp())
            })
    });
    let body_time = error
        .get("details")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter(|v| {
            v.get("@type").and_then(|v| v.as_str()) == Some("type.googleapis.com/google.rpc.RetryInfo")
        })
        .filter_map(|v| {
            v.get("retryDelay")
                .and_then(|v| v.as_str())
                .and_then(|v| v.strip_suffix('s'))
                .and_then(|v| v.parse::<f64>().ok())
        })
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| now.saturating_add(s.ceil().min(7.0 * 86400.0) as i64))
        .max();
    let base_cooldown = if status == 429 {
        REJECTION_COOLDOWN
    } else {
        MANUAL_RETRY_DELAY
    };
    GenerationFailure {
        detail: format!("http_{status}"),
        http_status: Some(status),
        reason: Some(reason),
        retry_after: Some(
            header_time
                .into_iter()
                .chain(body_time)
                .max()
                .unwrap_or(0)
                .max(now + base_cooldown),
        ),
        execution_uncertain: false,
    }
}
fn accepted_response(value: &serde_json::Value) -> bool {
    if value.get("error").is_some() {
        return false;
    }
    let reply = value.get("response").unwrap_or(value);
    if reply.get("error").is_some() {
        return false;
    }
    reply.get("candidates").is_some_and(|v| v.is_array())
        || reply.get("usageMetadata").is_some_and(|v| v.is_object())
}
fn embedded_failure(value: &serde_json::Value) -> Option<GenerationFailure> {
    let error = value
        .get("error")
        .or_else(|| value.get("response").and_then(|v| v.get("error")))?;
    let status = error
        .get("code")?
        .as_u64()
        .filter(|v| (400..=599).contains(v))? as u16;
    let bytes = serde_json::to_vec(error).ok()?;
    let mut failure = rejected(status, &bytes, None, chrono::Utc::now().timestamp());
    // An error inside HTTP 200 might follow upstream execution. Retain limits
    // for cooldown/stop-batch, but never make this eligible for manual replay.
    failure.execution_uncertain = true;
    Some(failure)
}
fn stream_event(event: &[u8]) -> Result<bool, GenerationFailure> {
    let text = String::from_utf8_lossy(event);
    let data = text
        .lines()
        .filter_map(|line| line.trim_end_matches('\r').strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    let Ok(value) = serde_json::from_str(&data) else {
        return Ok(false);
    };
    if let Some(failure) = embedded_failure(&value) {
        return Err(failure);
    }
    Ok(accepted_response(&value))
}
fn event_end(bytes: &[u8]) -> Option<(usize, usize)> {
    [
        bytes.windows(2).position(|v| v == b"\n\n").map(|i| (i, 2)),
        bytes
            .windows(4)
            .position(|v| v == b"\r\n\r\n")
            .map(|i| (i, 4)),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|v| v.0)
}
fn build_generation_client() -> Result<rquest::Client, String> {
    let route = crate::utils::proxy::resolve().map_err(|_| "warmup_client_failed".to_string())?;
    let builder = crate::utils::proxy::configure_rquest(
        rquest::Client::builder()
            .redirect(rquest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(45)),
        &route,
    )
    .map_err(|_| "warmup_client_failed".to_string())?;
    builder
        .build()
        .map_err(|_| "warmup_client_failed".to_string())
}
async fn send_generation(
    client: &rquest::Client,
    endpoint: &str,
    token: &str,
    user_agent: &str,
    body: &serde_json::Value,
) -> Result<(), GenerationFailure> {
    // Never retry or fail over a generation request: a transport failure can follow execution.
    let response = client
        .post(endpoint)
        .bearer_auth(token)
        .header(rquest::header::USER_AGENT, user_agent)
        .header(rquest::header::CONTENT_TYPE, "application/json")
        .header(rquest::header::ACCEPT, "text/event-stream")
        .body(body.to_string())
        .send()
        .await
        .map_err(|err| {
            if err.is_connect() {
                GenerationFailure {
                    detail: "connection_failed".into(),
                    http_status: None,
                    reason: Some("connection_failed"),
                    retry_after: Some(chrono::Utc::now().timestamp() + MANUAL_RETRY_DELAY),
                    execution_uncertain: false,
                }
            } else {
                GenerationFailure::unknown("warmup_outcome_unknown")
            }
        })?;
    let status = response.status();
    let retry_header = response
        .headers()
        .get(rquest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let stream = response
        .headers()
        .get(rquest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let mut response = response;
    let mut bytes = Vec::new();
    let mut accepted = false;
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(_) if !status.is_success() => {
                return Err(rejected(
                    status.as_u16(),
                    &bytes,
                    retry_header.as_deref(),
                    chrono::Utc::now().timestamp(),
                ))
            }
            Err(_) => return Err(GenerationFailure::unknown("warmup_outcome_unknown")),
        };
        if !status.is_success() {
            bytes.extend_from_slice(&chunk[..chunk.len().min(16384usize.saturating_sub(bytes.len()))]);
            if bytes.len() >= 16384 {
                break;
            }
        } else {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err(GenerationFailure::unknown("warmup_outcome_unknown"));
            }
            bytes.extend_from_slice(&chunk);
            if stream {
                // Drain every SSE frame to EOF so upstream completes the response
                // and any mid-stream embedded error is never ignored.
                while let Some(end) = event_end(&bytes) {
                    if stream_event(&bytes[..end.0])? {
                        accepted = true;
                    }
                    bytes.drain(..end.0 + end.1);
                }
            }
        }
    }
    if !status.is_success() {
        return Err(rejected(
            status.as_u16(),
            &bytes,
            retry_header.as_deref(),
            chrono::Utc::now().timestamp(),
        ));
    }
    if stream {
        if !bytes.iter().all(u8::is_ascii_whitespace) && stream_event(&bytes)? {
            accepted = true;
        }
        if accepted {
            return Ok(());
        }
    } else if let Ok(value) = serde_json::from_slice(&bytes) {
        if let Some(failure) = embedded_failure(&value) {
            return Err(failure);
        }
        if accepted_response(&value) {
            return Ok(());
        }
    }
    Err(GenerationFailure::unknown("warmup_outcome_unknown"))
}

async fn cancelled(app: &tauri::AppHandle, epoch: u64) {
    let runtime = app.state::<Runtime>();
    loop {
        if runtime.epoch.load(Ordering::SeqCst) != epoch || !config().is_ok_and(|c| c.enabled) {
            return;
        }
        let notified = runtime.cancel_notify.notified();
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep(Duration::from_millis(300)) => {}
        }
    }
}

async fn run(app: &tauri::AppHandle, manual: bool) -> Result<RunSummary, String> {
    let runtime = app.state::<Runtime>();
    let _flight = runtime.run.try_lock().map_err(|_| "warmup_busy")?;
    let config = config()?;
    if !config.enabled {
        return Err("warmup_disabled".into());
    }
    if cooldown_until(&history()?, chrono::Utc::now().timestamp()).is_some() {
        return Err("warmup_cooldown".into());
    }
    let epoch = runtime.epoch.load(Ordering::SeqCst);
    let user_agent = tokio::task::spawn_blocking(generation_user_agent)
        .await
        .unwrap_or_else(|_| "antigravity/4.3.0".to_string());
    let mut client: Option<rquest::Client> = None;
    let mut summary = RunSummary::default();
    let accounts = super::account::list_accounts()?;

    for cached in accounts
        .into_iter()
        .filter(|a| config.account_ids.contains(&a.id))
    {
        if runtime.epoch.load(Ordering::SeqCst) != epoch || !self::config()?.enabled {
            return Ok(summary);
        }
        if !eligible(&cached) {
            summary.skipped_unavailable += 1;
            continue;
        }
        let now = chrono::Utc::now().timestamp();
        if !manual {
            let state = history()?;
            let mut any_due = false;
            let mut anchor_updates: Vec<(String, i64)> = Vec::new();
            for group in &config.groups {
                let key = group.key(&cached.id);
                let existing = state.anchors.get(&key).copied();
                if let Some(bucket) = weekly(&cached, *group) {
                    if is_unstarted_full(bucket) {
                        if existing.is_none_or(|anchor| automatic_due(anchor, now)) {
                            any_due = true;
                        }
                    } else if let Some(cached_reset) = reset(bucket) {
                        let anchor = existing.map_or(cached_reset, |prev| prev.min(cached_reset));
                        if existing.is_none() || anchor != existing.unwrap_or(anchor) {
                            anchor_updates.push((key, anchor));
                        }
                        if automatic_due(anchor, now) {
                            any_due = true;
                        }
                    }
                }
            }
            if !anchor_updates.is_empty() {
                update_history(|s| {
                    for (k, v) in anchor_updates {
                        s.anchors.insert(k, v);
                    }
                })?;
            }
            if !any_due {
                continue;
            }
        }

        let mut account = cached;
        let quota = match super::account::fetch_quota_with_retry(&mut account).await {
            Ok(quota) => quota,
            Err(err) => {
                super::logger::log_warn(&format!(
                    "Weekly warmup quota refresh failed for {}: {}",
                    account.email, err
                ));
                summary.quota_refresh_failed += 1;
                continue;
            }
        };
        super::account::update_account_quota(&account.id, quota)?;
        let mut account = super::account::load_account(&account.id)?;
        let _ = app.emit("accounts://refreshed", ());
        if !eligible(&account) {
            summary.skipped_unavailable += 1;
            continue;
        }

        for group in &config.groups {
            if runtime.epoch.load(Ordering::SeqCst) != epoch || !self::config()?.enabled {
                return Ok(summary);
            }
            let now = chrono::Utc::now().timestamp();
            let key = group.key(&account.id);
            let Some(bucket) = weekly(&account, *group) else {
                summary.skipped_unavailable += 1;
                continue;
            };
            let unstarted = is_unstarted_full(bucket);
            let Some(cycle_end) = effective_cycle_end(bucket, now) else {
                summary.skipped_unavailable += 1;
                continue;
            };
            if !manual {
                let state = history()?;
                let existing = state.anchors.get(&key).copied();
                let due = if unstarted {
                    existing.is_none_or(|anchor| automatic_due(anchor, now))
                } else {
                    let anchor = existing.map_or(cycle_end, |prev| prev.min(cycle_end));
                    if !automatic_due(anchor, now) {
                        if existing.is_none() || anchor != existing.unwrap_or(anchor) {
                            update_history(|s| {
                                s.anchors.insert(key.clone(), anchor);
                            })?;
                        }
                        false
                    } else {
                        true
                    }
                };
                if !due {
                    continue;
                }
            }
            // Already-used periods need no synthetic activity. Unknown is never treated as full.
            if bucket.remaining_fraction < 1.0 {
                update_history(|s| {
                    s.anchors.insert(key.clone(), cycle_end);
                })?;
                summary.skipped_used += 1;
                continue;
            }
            let state = history()?;
            if already_claimed(&state, &account.id, *group, cycle_end, now, manual) {
                summary.skipped_claimed += 1;
                continue;
            }
            // Respect depleted short windows and user-configured protection.
            if account
                .quota
                .as_ref()
                .and_then(|q| q.quota_groups.as_ref())
                .is_some_and(|groups| {
                    groups.iter().any(|g| {
                        g.buckets.iter().any(|b| {
                            quota_pool(&b.bucket_id, &g.display_name) == Some(group.pool())
                                && b.window == "5h"
                                && b.remaining_fraction <= 0.0
                        })
                    })
                })
            {
                summary.skipped_unavailable += 1;
                continue;
            }
            let candidates = representative_candidates(&account, *group, &config);
            let Some(primary_model) = candidates.first().cloned() else {
                summary.skipped_unavailable += 1;
                continue;
            };
            if protected(&account, &primary_model) {
                summary.skipped_unavailable += 1;
                continue;
            }
            // Re-check the file immediately before a request; another UI may have removed it.
            let latest = super::account::load_account(&account.id)?;
            if !eligible(&latest) || self::config()? != config {
                return Ok(summary);
            }
            let valid_candidates: Vec<(String, serde_json::Value)> = candidates
                .into_iter()
                .filter(|m| !protected(&latest, m))
                .take(3)
                .filter_map(|m| request_body(&latest, &m).ok().map(|b| (m, b)))
                .collect();
            let Some((first_model, first_body)) = valid_candidates.first().cloned() else {
                summary.skipped_unavailable += 1;
                continue;
            };
            let active_client = match client.as_ref() {
                Some(existing) => existing,
                None => {
                    let built = build_generation_client()?;
                    client = Some(built);
                    client.as_ref().expect("generation client initialized")
                }
            };

            let record_id = uuid::Uuid::new_v4().to_string();
            let record = Record {
                id: record_id.clone(),
                account_id: latest.id.clone(),
                group: *group,
                model: first_model.clone(),
                cycle_end,
                started_at: now,
                finished_at: None,
                status: "pending".into(),
                detail: "request_pending".into(),
                reset_confirmed: false,
                http_status: None,
                rejection_reason: None,
                retry_after: None,
            };
            // Claim and persist BEFORE dispatch. Crash/timeout claims are not automatically retried.
            update_history(|s| {
                s.records.push(record);
                s.anchors.insert(key.clone(), cycle_end);
            })?;
            summary.attempted += 1;
            let _ = app.emit("warmup://updated", ());

            let mut used_model = first_model.clone();
            let mut outcome = tokio::select! {
                result = send_generation(active_client, GENERATION_ENDPOINT, &latest.token.access_token, &user_agent, &first_body) => result,
                _ = cancelled(app, epoch) => Err(GenerationFailure::unknown("warmup_cancelled_unknown")),
            };
            // HTTP 404 means the selected model or daily route does not exist (no execution/consumption).
            // Try the remaining low-tier candidates on the daily endpoint, then the production endpoint.
            if outcome
                .as_ref()
                .err()
                .is_some_and(|e| e.http_status == Some(404) && !e.execution_uncertain)
            {
                for (alt_model, alt_body) in valid_candidates.iter().skip(1) {
                    used_model = alt_model.clone();
                    outcome = tokio::select! {
                        result = send_generation(active_client, GENERATION_ENDPOINT, &latest.token.access_token, &user_agent, alt_body) => result,
                        _ = cancelled(app, epoch) => Err(GenerationFailure::unknown("warmup_cancelled_unknown")),
                    };
                    if !outcome
                        .as_ref()
                        .err()
                        .is_some_and(|e| e.http_status == Some(404) && !e.execution_uncertain)
                    {
                        break;
                    }
                }
                if outcome
                    .as_ref()
                    .err()
                    .is_some_and(|e| e.http_status == Some(404) && !e.execution_uncertain)
                {
                    used_model = first_model;
                    outcome = tokio::select! {
                        result = send_generation(active_client, GENERATION_FALLBACK_ENDPOINT, &latest.token.access_token, &user_agent, &first_body) => result,
                        _ = cancelled(app, epoch) => Err(GenerationFailure::unknown("warmup_cancelled_unknown")),
                    };
                }
            }

            let mut confirmed = false;
            let mut observed_end = cycle_end;
            if outcome.is_ok() {
                // Allow upstream quota summary a brief moment to reflect the newly started period.
                tokio::time::sleep(Duration::from_millis(1200)).await;
                if let Ok(quota) = super::account::fetch_quota_with_retry(&mut account).await {
                    super::account::update_account_quota(&account.id, quota)?;
                    if let Ok(refreshed) = super::account::load_account(&account.id) {
                        account = refreshed;
                    }
                    if let Some(after) = weekly(&account, *group) {
                        if let Some(next) = reset(after) {
                            observed_end = next;
                            confirmed = unstarted
                                || period_confirmed(cycle_end, next, after.remaining_fraction, now);
                        } else if after.remaining_fraction < 1.0 {
                            confirmed = true;
                        }
                    }
                }
            }
            let rate_limited = outcome
                .as_ref()
                .err()
                .is_some_and(|error| error.http_status == Some(429));
            let accepted_ok = outcome.is_ok();
            let clearly_rejected = outcome
                .as_ref()
                .err()
                .is_some_and(GenerationFailure::clearly_rejected);
            if accepted_ok {
                summary.accepted += 1;
                if confirmed {
                    summary.confirmed += 1;
                }
            } else if clearly_rejected {
                summary.rejected += 1;
            } else {
                summary.unknown += 1;
            }
            update_history(|s| {
                if let Some(entry) = s.records.iter_mut().find(|r| r.id == record_id) {
                    entry.model = used_model;
                    entry.finished_at = Some(chrono::Utc::now().timestamp());
                    entry.reset_confirmed = confirmed;
                    entry.cycle_end = observed_end;
                    entry.status = if accepted_ok {
                        "accepted"
                    } else if clearly_rejected {
                        "rejected"
                    } else {
                        "unknown"
                    }
                    .into();
                    if let Err(error) = outcome {
                        entry.detail = error.detail;
                        entry.http_status = error.http_status;
                        entry.rejection_reason = error.reason.map(String::from);
                        entry.retry_after = error.retry_after;
                    } else {
                        entry.detail = if confirmed {
                            "period_observed"
                        } else {
                            "accepted_not_confirmed"
                        }
                        .into();
                    }
                }
                s.anchors.insert(key.clone(), observed_end);
            })?;
            let _ = app.emit("accounts://refreshed", ());
            let _ = app.emit("warmup://updated", ());
            // A 429 is upstream backpressure, not an invitation to try the
            // same request on every account or a different endpoint.
            if rate_limited {
                return Ok(summary);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    Ok(summary)
}

#[tauri::command]
pub async fn run_weekly_warmup_now(app: tauri::AppHandle) -> Result<RunSummary, String> {
    run(&app, true).await
}
pub fn start(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(60));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if config().is_ok_and(|c| c.enabled) && run(&app, false).await.is_err() {
                super::logger::log_warn(
                    "Weekly warmup round stopped; no generation request is retried automatically",
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TokenData;
    use std::io::{BufRead, Read, Write};
    use std::net::TcpListener;

    fn sample_account(id: &str, email: &str, project_id: Option<&str>) -> Account {
        Account::new(
            id.to_string(),
            email.to_string(),
            TokenData::new(
                "fixture-access".to_string(),
                "fixture-refresh".to_string(),
                3600,
                Some(email.to_string()),
                project_id.map(str::to_string),
                None,
                false,
                None,
            ),
        )
    }

    fn model_with(name: &str, remaining: Option<f64>, thinking: Option<bool>) -> ModelQuota {
        ModelQuota {
            name: name.to_string(),
            percentage: remaining.map(|f| (f * 100.0).round() as i32).unwrap_or(0),
            percentage_known: Some(remaining.is_some()),
            observed_remaining_fraction: remaining,
            primary_quota: None,
            quota_bucket_id: None,
            reset_time: "2030-01-07T00:00:00Z".to_string(),
            display_name: None,
            supports_images: None,
            supports_thinking: thinking,
            thinking_budget: None,
            recommended: None,
            max_tokens: None,
            max_output_tokens: None,
            supported_mime_types: None,
        }
    }

    #[test]
    fn config_validation_and_cli_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let index_path = dir.path().join("accounts.json");
        let index_json = serde_json::json!({
            "version": "2.0",
            "accounts": [
                {"id": "acc-1", "email": "one@example.invalid"},
                {"id": "acc-2", "email": "two@example.invalid"},
                {"id": "dup-1", "email": "dup@example.invalid"},
                {"id": "dup-2", "email": "dup@example.invalid"}
            ]
        });
        let raw_index = serde_json::to_string_pretty(&index_json).unwrap();
        fs::write(&index_path, &raw_index).unwrap();

        let initial = cli_at(dir.path(), &["show".into()]).unwrap();
        assert_eq!(initial["config"]["enabled"], false);
        assert_eq!(initial["scheduler"], "desktop_only");

        let saved = cli_at(
            dir.path(),
            &[
                "set",
                "--enabled",
                "true",
                "--accounts",
                "ONE@example.invalid,acc-2,acc-2",
                "--groups",
                "gemini,claude,gemini",
                "--model-claude",
                "",
                "--model-gemini",
                "gemini-3.8-flash-low",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(saved["config"]["enabled"], true);
        assert_eq!(
            saved["config"]["account_ids"],
            serde_json::json!(["acc-1", "acc-2"])
        );
        assert_eq!(
            saved["config"]["groups"],
            serde_json::json!(["claude", "gemini"])
        );
        assert!(saved["config"]["models"].get("claude").is_none());
        assert_eq!(
            saved["config"]["models"]["gemini"],
            "gemini-3.8-flash-low"
        );

        assert_eq!(
            cli_at(
                dir.path(),
                &["set", "--enabled", "true", "--accounts", "dup@example.invalid"]
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            ),
            Err("warmup_account_missing".into())
        );
        assert_eq!(
            cli_at(
                dir.path(),
                &["set", "--enabled", "true", "--accounts", "missing-id"]
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            ),
            Err("warmup_account_missing".into())
        );

        let disabled = cli_at(dir.path(), &["disable".into()]).unwrap();
        assert_eq!(disabled["config"]["enabled"], false);
        assert_eq!(fs::read_to_string(&index_path).unwrap(), raw_index);
    }

    #[test]
    fn request_body_handles_missing_project_forwarding_and_thinking_models() {
        let mut account = sample_account("a1", "a1@example.invalid", None);
        let mut quota = crate::models::QuotaData::new();
        quota
            .model_forwarding_rules
            .insert("gemini-3-flash-agent".into(), "gemini-3.5-flash".into());
        quota
            .models
            .push(model_with("gemini-3.8-flash-low", Some(1.0), Some(false)));
        quota
            .models
            .push(model_with("claude-sonnet-4-6", Some(1.0), Some(true)));
        quota
            .models
            .push(model_with("gemini-4-argon", Some(1.0), None));
        account.quota = Some(quota);

        let plain = request_body(&account, "gemini-3.8-flash-low").unwrap();
        assert_eq!(plain["project"], FALLBACK_PROJECT_ID);
        assert_eq!(plain["model"], "gemini-3.8-flash-low");
        assert_eq!(plain["request"]["generationConfig"]["maxOutputTokens"], 32);

        let forwarded = request_body(&account, "gemini-3-flash-agent").unwrap();
        assert_eq!(forwarded["model"], "gemini-3.5-flash");
        assert_eq!(
            forwarded["request"]["generationConfig"]["maxOutputTokens"],
            32
        );

        let claude = request_body(&account, "claude-sonnet-4-6").unwrap();
        assert!(claude["request"].get("generationConfig").is_none());

        let argon = request_body(&account, "gemini-4-argon").unwrap();
        assert!(argon["request"].get("generationConfig").is_none());

        account.token.project_id = Some("custom-proj".into());
        let with_proj = request_body(&account, "gemini-3.8-flash-low").unwrap();
        assert_eq!(with_proj["project"], "custom-proj");
    }

    #[test]
    fn representative_prefers_unprotected_non_deprecated_low_tier_models() {
        let mut account = sample_account("a1", "a1@example.invalid", Some("proj"));
        let mut quota = crate::models::QuotaData::new();
        quota
            .model_forwarding_rules
            .insert("gemini-3-flash-agent".into(), "gemini-3.5-flash".into());
        quota.models = vec![
            model_with("gemini-3-flash-agent", Some(1.0), None),
            model_with("gemini-2.5-flash", Some(1.0), None),
            model_with("gemini-3.8-flash-high", Some(1.0), None),
            model_with("gemini-3.8-flash-low", Some(1.0), None),
            model_with("gemini-3.1-flash-image", Some(1.0), None),
            model_with("claude-opus-4-6-thinking", Some(1.0), Some(true)),
            model_with("claude-sonnet-4-5", Some(1.0), None),
            model_with("claude-sonnet-4-6", Some(1.0), None),
            model_with("claude-sonnet-4-6-thinking", Some(1.0), Some(true)),
            model_with("gpt-oss-120b-medium", Some(1.0), None),
            model_with("gemini-4-argon-high", Some(1.0), None),
            model_with("gemini-4-argon-low", Some(0.0), None),
        ];
        account.quota = Some(quota);

        let cfg = Config::default();
        assert_eq!(
            representative(&account, Group::Gemini, &cfg).as_deref(),
            Some("gemini-3.8-flash-low")
        );
        assert_eq!(
            representative(&account, Group::Claude, &cfg).as_deref(),
            Some("claude-sonnet-4-6")
        );
        // Zero-remaining argon-low is skipped in favor of argon-high.
        assert_eq!(
            representative(&account, Group::Argon, &cfg).as_deref(),
            Some("gemini-4-argon-high")
        );

        // When Claude models are protected, GPT in ThirdParty pool is chosen automatically.
        account.protected_models.insert("claude".into());
        assert_eq!(
            representative(&account, Group::Claude, &cfg).as_deref(),
            Some("gpt-oss-120b-medium")
        );
    }

    fn spawn_sse_server(
        responses: Vec<(&'static str, Vec<&'static [u8]>)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut recorded = Vec::new();
            for (head, chunks) in responses {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut socket = loop {
                    if let Ok((socket, _)) = listener.accept() {
                        break socket;
                    }
                    assert!(std::time::Instant::now() < deadline, "fixture timeout");
                    std::thread::sleep(Duration::from_millis(10));
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(&mut socket);
                let mut request = String::new();
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.to_ascii_lowercase().starts_with("content-length:") {
                        content_len = line.split_once(':').unwrap().1.trim().parse().unwrap();
                    }
                    request.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; content_len];
                reader.read_exact(&mut body).unwrap();
                request.push_str(&String::from_utf8_lossy(&body));
                recorded.push(request);
                socket.write_all(head.as_bytes()).unwrap();
                for chunk in chunks {
                    socket.write_all(chunk).unwrap();
                    socket.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            recorded
        });
        (url, handle)
    }

    #[tokio::test]
    async fn sse_stream_drains_to_eof_catches_midstream_errors_and_parses_rejections() {
        let (url, server) = spawn_sse_server(vec![
            (
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                vec![
                    b"data: {\"response\":{\"candidates\":[{\"index\":0}]}}\n\n",
                    b"data: {\"response\":{\"usageMetadata\":{\"totalTokenCount\":5}}}",
                ],
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                vec![
                    b"data: {\"response\":{\"candidates\":[{\"index\":0}]}}\n\n",
                    b"data: {\"error\":{\"code\":429,\"message\":\"Quota exhausted\"}}\n\n",
                ],
            ),
            (
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 420\r\nConnection: close\r\n\r\n",
                vec![br#"{"error":{"message":"Too many requests","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"450s"}]}}"#],
            ),
        ]);

        let client = rquest::Client::builder().no_proxy().build().unwrap();
        let body = json!({"project":"aicode-consumers","model":"gemini-3.8-flash-low"});

        // 1. Multi-chunk stream including EOF frame without trailing \n\n succeeds cleanly.
        assert!(
            send_generation(&client, &url, "tok", "antigravity/4.3.0 linux/amd64", &body)
                .await
                .is_ok()
        );

        // 2. Mid-stream embedded 429 error after an initial candidate frame fails with execution_uncertain.
        let mid_err =
            send_generation(&client, &url, "tok", "antigravity/4.3.0 linux/amd64", &body)
                .await
                .unwrap_err();
        assert_eq!(mid_err.http_status, Some(429));
        assert_eq!(mid_err.reason, Some("quota_exhausted"));
        assert!(mid_err.execution_uncertain);
        assert!(!mid_err.clearly_rejected());

        // 3. HTTP 429 parses RetryInfo and Retry-After.
        let before = chrono::Utc::now().timestamp();
        let rate_err =
            send_generation(&client, &url, "tok", "antigravity/4.3.0 linux/amd64", &body)
                .await
                .unwrap_err();
        assert_eq!(rate_err.http_status, Some(429));
        assert!(rate_err.clearly_rejected());
        assert_eq!(rate_err.reason, Some("rate_limited"));
        assert!(rate_err.retry_after.unwrap() >= before + 450);

        let recorded = server.join().unwrap();
        assert_eq!(recorded.len(), 3);
        assert!(recorded[0]
            .to_ascii_lowercase()
            .contains("user-agent: antigravity/4.3.0 linux/amd64\r\n"));

        // 4. Connection refusal to an unbound local port yields clearly rejected connection_failed.
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_url = format!("http://{}", closed_listener.local_addr().unwrap());
        drop(closed_listener);
        let conn_err = send_generation(
            &client,
            &closed_url,
            "tok",
            "antigravity/4.3.0 linux/amd64",
            &body,
        )
        .await
        .unwrap_err();
        assert_eq!(conn_err.reason, Some("connection_failed"));
        assert!(conn_err.clearly_rejected());
        assert!(!conn_err.execution_uncertain);
    }

    #[test]
    fn claims_and_anchors_respect_manual_retry_and_overdue_resets() {
        let now = 1_800_000_000;
        let cycle_end = now + 7 * 86400;
        // Anchors overdue by > 6 days remain due automatically.
        assert!(automatic_due(now - 10 * 86400, now));
        assert!(!automatic_due(now + 60, now));

        let mut state = History::default();
        // Non-429 rejection allows manual retry after MANUAL_RETRY_DELAY (15s), not automatically.
        state.records.push(Record {
            id: "r1".into(),
            account_id: "a1".into(),
            group: Group::Claude,
            model: "claude-sonnet-4-6".into(),
            cycle_end,
            started_at: now - 20,
            finished_at: Some(now - 19),
            status: "rejected".into(),
            detail: "http_400".into(),
            reset_confirmed: false,
            http_status: Some(400),
            rejection_reason: Some("invalid_request".into()),
            retry_after: Some(now + 280),
        });
        assert!(already_claimed(&state, "a1", Group::Claude, cycle_end, now, false));
        assert!(!already_claimed(&state, "a1", Group::Claude, cycle_end, now, true));
        assert!(already_claimed(
            &state,
            "a1",
            Group::Claude,
            cycle_end,
            now - 10,
            true
        ));

        // 429 enforces retry_after even for manual retries.
        state.records.push(Record {
            id: "r2".into(),
            account_id: "a1".into(),
            group: Group::Gemini,
            model: "gemini-3.8-flash-low".into(),
            cycle_end,
            started_at: now - 100,
            finished_at: Some(now - 99),
            status: "rejected".into(),
            detail: "http_429".into(),
            reset_confirmed: false,
            http_status: Some(429),
            rejection_reason: Some("rate_limited".into()),
            retry_after: Some(now + 50),
        });
        assert!(already_claimed(&state, "a1", Group::Gemini, cycle_end, now, true));
        assert!(!already_claimed(
            &state,
            "a1",
            Group::Gemini,
            cycle_end,
            now + 60,
            true
        ));

        // Unknown and accepted outcomes are never manually replayed for the cycle.
        state.records.push(Record {
            id: "r3".into(),
            account_id: "a1".into(),
            group: Group::Argon,
            model: "gemini-4-argon".into(),
            cycle_end,
            started_at: now - 1000,
            finished_at: Some(now - 999),
            status: "unknown".into(),
            detail: "warmup_outcome_unknown".into(),
            reset_confirmed: false,
            http_status: None,
            rejection_reason: None,
            retry_after: None,
        });
        assert!(already_claimed(&state, "a1", Group::Argon, cycle_end, now, true));

        // Unknown legacy group names are ignored on config load while known groups parse.
        let legacy_cfg: Config = serde_json::from_str(
            r#"{"enabled":true,"account_ids":["a1"],"groups":["claude","argon","carbon","unknown_legacy_group"]}"#,
        )
        .unwrap();
        assert_eq!(
            legacy_cfg.groups,
            vec![Group::Claude, Group::Argon, Group::Carbon]
        );

        // When upstream advances reset_time by >12h into a new week (>=24h after prior run),
        // do not lock out the new period even if now < prior_record.cycle_end.
        let old_end = now + 86400;
        let new_end = now + 7 * 86400;
        state.records.push(Record {
            id: "r4".into(),
            account_id: "a2".into(),
            group: Group::Claude,
            model: "claude-sonnet-5-5-low".into(),
            cycle_end: old_end,
            started_at: now - 6 * 86400,
            finished_at: Some(now - 6 * 86400 + 2),
            status: "accepted".into(),
            detail: "period_observed".into(),
            reset_confirmed: true,
            http_status: None,
            rejection_reason: None,
            retry_after: None,
        });
        assert!(!already_claimed(&state, "a2", Group::Claude, new_end, now, true));
        // Small drift (<=12h) inside an active cycle remains claimed.
        assert!(already_claimed(
            &state,
            "a2",
            Group::Claude,
            old_end + 3600,
            now,
            true
        ));
        // Sliding drift (>1h past recorded cycle_end after >=1h) allows manual retry.
        assert!(!already_claimed(
            &state,
            "a2",
            Group::Claude,
            old_end + 7200,
            now,
            true
        ));
        assert!(already_claimed(
            &state,
            "a2",
            Group::Claude,
            old_end + 7200,
            now,
            false
        ));

        // Full unused pool with empty reset_time resolves to now + 7d so overdue prior
        // cycles are never re-matched by already_claimed; partial/invalid still fails closed.
        let mut empty_full = QuotaBucket {
            bucket_id: "3p-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 1.0,
            remaining_fraction_known: Some(true),
            reset_time: String::new(),
            display_name: None,
            description: None,
        };
        let unstarted_end = effective_cycle_end(&empty_full, now).unwrap();
        assert_eq!(unstarted_end, now + 7 * 86400);
        // Prior expired cycle for the same account must not block the new unstarted cycle.
        let mut overdue_state = History::default();
        overdue_state.records.push(Record {
            id: "r_old".into(),
            account_id: "a3".into(),
            group: Group::Claude,
            model: "claude-sonnet-5-5-medium".into(),
            cycle_end: now - 3600,
            started_at: now - 7 * 86400 - 3600,
            finished_at: Some(now - 7 * 86400 - 3590),
            status: "accepted".into(),
            detail: "period_observed".into(),
            reset_confirmed: true,
            http_status: None,
            rejection_reason: None,
            retry_after: None,
        });
        assert!(!already_claimed(&overdue_state, "a3", Group::Claude, unstarted_end, now, false));
        assert!(!already_claimed(&overdue_state, "a3", Group::Claude, unstarted_end, now, true));
        empty_full.remaining_fraction = 0.8;
        assert_eq!(effective_cycle_end(&empty_full, now), None);
        empty_full.remaining_fraction = 1.0;
        empty_full.reset_time = "not-a-timestamp".into();
        assert_eq!(effective_cycle_end(&empty_full, now), None);
    }
}
