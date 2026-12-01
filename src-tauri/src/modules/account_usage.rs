use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::models::quota::{quota_pool, model_quota_pool, QuotaBucket, QuotaPool};
use crate::models::AppConfig;
use crate::modules::api_pricing::{self, ApiPricing};
use crate::modules::menu_bar_usage::{match_model_price, pricing_keys};
use crate::modules::native_token_stats::{self, GenerationEvent};

const SPANS_FILE: &str = "account_usage_spans.json";
const CALIBRATION_FILE: &str = "quota_capacity_calibration.json";
const CYCLE_HISTORY_FILE: &str = "quota_cycle_history.json";
const SHARED_METER_FILE: &str = "shared_quota_meter.json";
const MAX_SPANS_RETENTION_DAYS: i64 = 35;
const MAX_CALIBRATION_SAMPLES: usize = 9;
const MAX_CYCLES_PER_BUCKET: usize = 24;
const MAX_CHECKPOINTS_PER_CYCLE: usize = 512;
const CHECKPOINT_EPSILON: f64 = 0.0005;
const MAX_SLOPE_SAMPLES: usize = 96;

static ACCOUNT_USAGE_LOCK: Mutex<()> = Mutex::new(());

/// 周期内记录的游程压缩采样快照（兼容旧版仅含 ts + remaining_fraction 的记录）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CycleCheckpoint {
    pub ts: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub last_ts: i64,
    pub remaining_fraction: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo_calibrated: bool,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl CycleCheckpoint {
    pub fn new(ts: i64, remaining_fraction: f64, solo_calibrated: bool) -> Self {
        Self {
            ts,
            last_ts: ts,
            remaining_fraction,
            solo_calibrated,
        }
    }

    pub fn effective_last_ts(&self) -> i64 {
        if self.last_ts >= self.ts {
            self.last_ts
        } else {
            self.ts
        }
    }
}

/// 独享校准会话（用户主动开启的时间窗内，新采样点标记为无外部并发干扰）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SoloCalibrationSession {
    pub account_id: String,
    pub started_at: i64,
    pub expires_at: i64,
    #[serde(default)]
    pub baseline_buckets: BTreeMap<String, f64>,
}

/// 跨周期持久化的单区间斜率校准样本（绝不含凭证或对话内容）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntervalSlopeSample {
    pub cycle_id: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub delta_u: f64,
    pub delta_io_u: f64,
    pub delta_cache_u: f64,
    pub delta_fraction: f64,
    #[serde(default)]
    pub solo: bool,
}

pub const CURRENT_SHARED_METER_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedQuotaMeterStore {
    #[serde(default)]
    pub version: u32,
    /// 账号共享属性覆盖: "auto" | "solo" | "shared"
    #[serde(default)]
    pub sharing_modes: BTreeMap<String, String>,
    #[serde(default)]
    pub solo_sessions: BTreeMap<String, SoloCalibrationSession>,
    #[serde(default)]
    pub slope_samples: BTreeMap<String, Vec<IntervalSlopeSample>>,
}

impl Default for SharedQuotaMeterStore {
    fn default() -> Self {
        Self {
            version: CURRENT_SHARED_METER_VERSION,
            sharing_modes: BTreeMap::new(),
            solo_sessions: BTreeMap::new(),
            slope_samples: BTreeMap::new(),
        }
    }
}

/// 共享池本机 / 家庭组他人拆分与斜率收敛详情
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SharedPoolAttribution {
    /// "converged" | "calibrating" | "uncalibrated" | "solo_active"
    pub state: String,
    #[serde(default = "default_true_bool")]
    pub is_shared_pool: bool,
    pub sample_count: u32,
    pub solo_sample_count: u32,
    pub step_fraction: f64,
    pub cache_weight_factor: f64,
    pub estimated_pool_capacity_u: Option<f64>,
    pub local_used_fraction: Option<f64>,
    pub local_used_min_fraction: Option<f64>,
    pub local_used_max_fraction: Option<f64>,
    pub external_used_fraction: Option<f64>,
    pub silent_external_fraction: f64,
    pub uncalibrated_mixed_fraction: f64,
    pub local_share_of_used: Option<f64>,
    pub request_count: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub local_used_u: f64,
}

fn default_true_bool() -> bool {
    true
}

/// 周期额度变化与折算账本单条记录（绝不含 Token 或凭据）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaCycleRecord {
    pub cycle_id: String,
    pub account_id: String,
    pub pool: String,
    pub window: String,
    pub cycle_start_ts: i64,
    pub reset_ts: i64,
    pub reset_time: String,
    pub status: String, // "active" | "completed"
    pub first_observed_remaining: f64,
    pub latest_remaining: f64,
    pub min_remaining: f64,
    pub consumed_fraction: f64,
    pub last_delta_fraction: f64,
    pub sample_count: u32,
    pub used_usd: f64,
    pub used_cny: f64,
    pub used_tokens: u64,
    #[serde(default)]
    pub used_raw_tokens: u64,
    pub estimated_total_usd: Option<f64>,
    pub estimated_total_cny: Option<f64>,
    pub estimated_total_tokens: Option<u64>,
    pub provenance: String,
    pub prev_cycle_total_usd: Option<f64>,
    pub delta_total_usd: Option<f64>,
    pub delta_total_pct: Option<f64>,
    #[serde(default)]
    pub checkpoints: Vec<CycleCheckpoint>,
    pub updated_at: i64,
}

/// 周期历史持久化存储
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaCycleHistoryStore {
    #[serde(default)]
    pub buckets: BTreeMap<String, Vec<QuotaCycleRecord>>,
}

/// 返回给前端的单账号周期汇总（动态关联邮箱与等级）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaCycleAccountSummary {
    pub account_id: String,
    pub email: String,
    pub subscription_tier: Option<String>,
    pub records: Vec<QuotaCycleRecord>,
}

/// 返回给前端的完整周期响应
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaCycleHistoryResponse {
    pub accounts: Vec<QuotaCycleAccountSummary>,
    pub currency: String,
    pub usd_to_cny_rate: f64,
    pub fetched_at: i64,
}

/// 单个账号激活区间（不含任何凭证/Token）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountUsageSpan {
    pub account_id: String,
    pub start_ts: i64,
    pub end_ts: i64,
}

/// 样本校准存储
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CalibrationSample {
    pub reset_time: String,
    pub total_usd: f64,
    pub usd_per_m_tokens: f64,
    pub recorded_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaCapacityCalibrationStore {
    #[serde(default)]
    pub samples: BTreeMap<String, Vec<CalibrationSample>>,
}

/// 单个配额桶折算结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BucketValuation {
    pub bucket_id: String,
    pub window: String,
    pub pool: String, // "gemini" | "third_party" | "argon" | "carbon" | "unknown"
    pub remaining_fraction: f64,
    pub reset_time: String,
    /// 价值来源："observed" | "exhausted" | "used_only" | "manual_reference" | "calibrated" | "none"
    pub provenance: String,
    pub used_usd: f64,
    pub used_tokens: u64,
    #[serde(default)]
    pub used_raw_tokens: u64,
    pub estimated_total_usd: Option<f64>,
    pub estimated_remaining_usd: Option<f64>,
    pub estimated_total_tokens: Option<u64>,
    pub estimated_remaining_tokens: Option<u64>,
    pub used_cny: f64,
    pub estimated_total_cny: Option<f64>,
    pub estimated_remaining_cny: Option<f64>,
    pub warning: Option<String>,
    #[serde(default)]
    pub last_delta_fraction: Option<f64>,
    #[serde(default)]
    pub consumed_fraction: Option<f64>,
    #[serde(default)]
    pub delta_total_usd: Option<f64>,
    #[serde(default)]
    pub delta_total_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<SharedPoolAttribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_burn_rate_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_exhaustion_minutes: Option<u32>,
}

/// 单个账号的配额折算总览
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountQuotaValuation {
    pub account_id: String,
    pub email: String,
    pub subscription_tier: Option<String>,
    pub is_active: bool,
    pub buckets: Vec<BucketValuation>,
    pub unpriced_events_count: u64,
    #[serde(default = "default_auto_mode")]
    pub sharing_mode: String,
    #[serde(default)]
    pub effective_is_shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_family_group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_family_peers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo_calibration_expires_at: Option<i64>,
    #[serde(default)]
    pub total_checkpoints: u32,
    #[serde(default)]
    pub total_slope_samples: u32,
}

fn default_auto_mode() -> String {
    "auto".to_string()
}

/// 返回给前端的完整响应
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaValuationResponse {
    pub accounts: Vec<AccountQuotaValuation>,
    pub currency: String,
    pub display_mode: String,
    pub usd_to_cny_rate: f64,
    pub rate_stale: bool,
    pub calculated_at: i64,
}

fn data_dir() -> Option<PathBuf> {
    std::env::var_os("ABV_DATA_DIR")
        .filter(|p| !p.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".antigravity_tools")))
}

fn spans_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join(SPANS_FILE))
}

fn calibration_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join(CALIBRATION_FILE))
}

pub fn load_spans() -> Vec<AccountUsageSpan> {
    let Some(path) = spans_path() else { return Vec::new(); };
    let Ok(bytes) = fs::read(path) else { return Vec::new(); };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save_spans(spans: &[AccountUsageSpan]) -> Result<(), String> {
    let Some(path) = spans_path() else { return Err("无法获取数据目录".into()); };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let data = serde_json::to_vec_pretty(spans).map_err(|e| e.to_string())?;
    fs::write(path, data).map_err(|e| e.to_string())
}

pub fn load_calibration() -> QuotaCapacityCalibrationStore {
    let Some(path) = calibration_path() else { return QuotaCapacityCalibrationStore::default(); };
    let Ok(bytes) = fs::read(path) else { return QuotaCapacityCalibrationStore::default(); };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save_calibration(store: &QuotaCapacityCalibrationStore) -> Result<(), String> {
    let Some(path) = calibration_path() else { return Err("无法获取数据目录".into()); };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let data = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    fs::write(path, data).map_err(|e| e.to_string())
}

fn cycle_history_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join(CYCLE_HISTORY_FILE))
}

pub fn load_cycle_history() -> QuotaCycleHistoryStore {
    let Some(path) = cycle_history_path() else { return QuotaCycleHistoryStore::default(); };
    let Ok(bytes) = fs::read(path) else { return QuotaCycleHistoryStore::default(); };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

pub fn save_cycle_history(store: &QuotaCycleHistoryStore) -> Result<(), String> {
    let Some(path) = cycle_history_path() else { return Err("无法获取数据目录".into()); };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let data = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    fs::write(path, data).map_err(|e| e.to_string())
}

fn shared_meter_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join(SHARED_METER_FILE))
}

pub fn load_shared_meter() -> SharedQuotaMeterStore {
    let Some(path) = shared_meter_path() else { return SharedQuotaMeterStore::default(); };
    let Ok(bytes) = fs::read(path) else { return SharedQuotaMeterStore::default(); };
    let mut store: SharedQuotaMeterStore = serde_json::from_slice(&bytes).unwrap_or_default();
    if store.version < CURRENT_SHARED_METER_VERSION {
        // 自动清空 v1 窄窗口斜率缓存，首次加载即用 v2 宏合并区间重算
        store.slope_samples.clear();
        store.version = CURRENT_SHARED_METER_VERSION;
        let _ = save_shared_meter(&store);
    }
    store
}

pub fn save_shared_meter(store: &SharedQuotaMeterStore) -> Result<(), String> {
    let Some(path) = shared_meter_path() else { return Err("无法获取数据目录".into()); };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut normalized = store.clone();
    normalized.version = CURRENT_SHARED_METER_VERSION;
    let data = serde_json::to_vec_pretty(&normalized).map_err(|e| e.to_string())?;
    fs::write(path, data).map_err(|e| e.to_string())
}

pub fn resolve_effective_is_shared(
    sharing_mode: &str,
    tier_key: &str,
    has_live_family_peers: bool,
) -> bool {
    match sharing_mode.trim().to_ascii_lowercase().as_str() {
        "solo" => false,
        "shared" => true,
        _ => {
            if has_live_family_peers {
                true
            } else {
                // Google AI Pro / Starter 默认属于个人独享账号；Ultra 支持 Google One 家庭组共享池
                normalize_tier(tier_key) == "ultra"
            }
        }
    }
}

pub fn set_account_sharing_mode(account_id: &str, mode: &str) -> Result<String, String> {
    if account_id.trim().is_empty() {
        return Err("invalid_account_id".into());
    }
    let clean = match mode.trim().to_ascii_lowercase().as_str() {
        "solo" => "solo",
        "shared" => "shared",
        "auto" | "" => "auto",
        _ => return Err("invalid_sharing_mode".into()),
    };
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut store = load_shared_meter();
    if clean == "auto" {
        store.sharing_modes.remove(account_id);
    } else {
        store.sharing_modes.insert(account_id.to_string(), clean.to_string());
    }
    save_shared_meter(&store)?;
    Ok(clean.to_string())
}

pub fn any_active_solo_account_ids(now_ts: i64) -> Vec<String> {
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let store = load_shared_meter();
    store
        .solo_sessions
        .values()
        .filter(|s| s.expires_at > now_ts)
        .map(|s| s.account_id.clone())
        .collect()
}

pub fn start_solo_calibration_session(
    account_id: &str,
    duration_minutes: u32,
    quota: Option<&crate::models::quota::QuotaData>,
) -> Result<SoloCalibrationSession, String> {
    if account_id.trim().is_empty() {
        return Err("invalid_account_id".into());
    }
    let now_ts = Utc::now().timestamp();
    let clamped_mins = duration_minutes.clamp(5, 180) as i64;
    let mut baseline_buckets = BTreeMap::new();
    if let Some(q) = quota {
        for (b, _, _) in get_account_effective_buckets(q, now_ts) {
            if b.remaining_fraction_known != Some(false) && b.remaining_fraction.is_finite() {
                baseline_buckets.insert(b.bucket_id, b.remaining_fraction.clamp(0.0, 1.0));
            }
        }
    }

    let session = SoloCalibrationSession {
        account_id: account_id.to_string(),
        started_at: now_ts,
        expires_at: now_ts + clamped_mins * 60,
        baseline_buckets,
    };

    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut store = load_shared_meter();
    store.solo_sessions.insert(account_id.to_string(), session.clone());
    save_shared_meter(&store)?;
    Ok(session)
}

pub fn stop_solo_calibration_session(account_id: &str) -> Result<(), String> {
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut store = load_shared_meter();
    if store.solo_sessions.remove(account_id).is_some() {
        save_shared_meter(&store)?;
    }
    Ok(())
}

pub fn reset_shared_pool_calibration(
    account_id: Option<&str>,
    pool_filter: Option<&str>,
    window_filter: Option<&str>,
) -> Result<(), String> {
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut meter = load_shared_meter();
    let mut cal = load_calibration();

    meter.slope_samples.retain(|k, _| {
        let parts: Vec<&str> = k.split(':').collect();
        let acc_match = account_id.map_or(true, |aid| parts.first().copied() == Some(aid));
        let pool_match = pool_filter.map_or(true, |pf| parts.get(1).copied() == Some(pf));
        let win_match = window_filter.map_or(true, |wf| parts.get(2).copied() == Some(wf));
        !(acc_match && pool_match && win_match)
    });
    if let Some(aid) = account_id {
        meter.solo_sessions.remove(aid);
    } else if pool_filter.is_none() && window_filter.is_none() {
        meter.solo_sessions.clear();
    }

    if account_id.is_none() {
        cal.samples.retain(|k, _| {
            let parts: Vec<&str> = k.split(':').collect();
            let pool_match = pool_filter.map_or(true, |pf| parts.get(1).copied() == Some(pf));
            let win_match = window_filter.map_or(true, |wf| parts.get(2).copied() == Some(wf));
            !(pool_match && win_match)
        });
        let _ = save_calibration(&cal);
    }

    save_shared_meter(&meter)
}

/// 统一刷新钩子：记录每次配额刷新时的周期状态与变化（锁安全：绝不反向调用 load_account）
pub fn record_quota_cycle_refresh(account_id: &str, quota: &crate::models::quota::QuotaData) {
    record_quota_cycle_refresh_at(account_id, quota, Utc::now().timestamp());
}

pub fn record_quota_cycle_refresh_at(
    account_id: &str,
    quota: &crate::models::quota::QuotaData,
    now_ts: i64,
) {
    if account_id.trim().is_empty() {
        return;
    }
    let effective_buckets = get_account_effective_buckets(quota, now_ts);
    if effective_buckets.is_empty() {
        return;
    }

    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut store = load_cycle_history();
    let meter = load_shared_meter();
    let solo_active = meter
        .solo_sessions
        .get(account_id)
        .is_some_and(|s| now_ts >= s.started_at && now_ts <= s.expires_at);

    for (bucket, _group_name, pool_opt) in effective_buckets {
        let pool_key = match pool_opt {
            Some(QuotaPool::Gemini) => "gemini",
            Some(QuotaPool::ThirdParty) => "3p",
            Some(QuotaPool::Argon) => "argon",
            Some(QuotaPool::Carbon) => "carbon",
            None => continue,
        };
        let normalized_window = if bucket.window.to_ascii_lowercase().contains("week") {
            "weekly"
        } else {
            "5h"
        };

        if bucket.remaining_fraction_known == Some(false) || !bucket.remaining_fraction.is_finite() {
            continue;
        }

        let new_rem = bucket.remaining_fraction.clamp(0.0, 1.0);
        let window_secs = window_duration_seconds(&bucket.window);
        let new_reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap_or(now_ts + window_secs);

        let composite_key = format!("{}:{}:{}", account_id, pool_key, normalized_window);
        let cycle_list = store.buckets.entry(composite_key).or_default();

        let mut needs_new_cycle = true;
        if let Some(existing) = cycle_list.last_mut() {
            if existing.status == "active" {
                // 1. 同周期判定：reset_ts 容差在 300 秒内
                if (new_reset_ts - existing.reset_ts).abs() <= 300 {
                    needs_new_cycle = false;
                    existing.sample_count = existing.sample_count.saturating_add(1);
                    let baseline_rem = existing
                        .checkpoints
                        .last()
                        .map(|cp| cp.remaining_fraction)
                        .unwrap_or(existing.latest_remaining);
                    let delta = new_rem - baseline_rem;
                    // 捕获 >= 0.05% (0.0005) 的实质步长变化，杜绝慢速漂移被静默吞噬；
                    // 无变化时推进最后一个检查点的 last_ts 右边界，压缩后续变动归因窗口。
                    if delta.abs() >= CHECKPOINT_EPSILON {
                        existing.last_delta_fraction = delta;
                        existing.latest_remaining = new_rem;
                        if new_rem < existing.min_remaining {
                            existing.min_remaining = new_rem;
                        }
                        existing.consumed_fraction = (1.0 - existing.min_remaining).clamp(0.0, 1.0);
                        existing.checkpoints.push(CycleCheckpoint::new(now_ts, new_rem, solo_active));
                        if existing.checkpoints.len() > MAX_CHECKPOINTS_PER_CYCLE {
                            existing.checkpoints.remove(1); // 始终保留 idx=0 的周期首点，淘汰最早的中间点
                        }
                    } else {
                        if let Some(last_cp) = existing.checkpoints.last_mut() {
                            last_cp.last_ts = last_cp.effective_last_ts().max(now_ts);
                            if solo_active {
                                last_cp.solo_calibrated = true;
                            }
                        }
                        existing.latest_remaining = new_rem;
                    }
                    existing.updated_at = now_ts;
                }
                // 2. 空转顺延滑动（防刷屏铁律）：上周期全程 100% 满额，reset_time 被 Google 往后推
                else if new_reset_ts > existing.reset_ts + 300 && existing.consumed_fraction < 0.005 && new_rem >= 0.999 {
                    needs_new_cycle = false;
                    existing.reset_ts = new_reset_ts;
                    existing.reset_time = bucket.reset_time.clone();
                    existing.cycle_start_ts = new_reset_ts - window_secs;
                    if let Some(last_cp) = existing.checkpoints.last_mut() {
                        last_cp.last_ts = last_cp.effective_last_ts().max(now_ts);
                    }
                    existing.updated_at = now_ts;
                }
                // 3. 真实周期重置归档：归档旧周期并开启新周期
                else {
                    existing.status = "completed".to_string();
                    existing.updated_at = now_ts;
                    // 保持 needs_new_cycle = true
                }
            }
        }

        if needs_new_cycle {
            let prev_cycle_total_usd = cycle_list
                .iter()
                .rev()
                .find(|c| c.status == "completed" && c.estimated_total_usd.is_some())
                .and_then(|c| c.estimated_total_usd);

            let new_record = QuotaCycleRecord {
                cycle_id: format!("{}:{}", normalized_window, new_reset_ts),
                account_id: account_id.to_string(),
                pool: match pool_key {
                    "gemini" => "gemini".to_string(),
                    "3p" => "third_party".to_string(),
                    "argon" => "argon".to_string(),
                    _ => pool_key.to_string(),
                },
                window: normalized_window.to_string(),
                cycle_start_ts: new_reset_ts - window_secs,
                reset_ts: new_reset_ts,
                reset_time: bucket.reset_time.clone(),
                status: "active".to_string(),
                first_observed_remaining: new_rem,
                latest_remaining: new_rem,
                min_remaining: new_rem,
                consumed_fraction: (1.0 - new_rem).clamp(0.0, 1.0),
                last_delta_fraction: 0.0,
                sample_count: 1,
                used_usd: 0.0,
                used_cny: 0.0,
                used_tokens: 0,
                used_raw_tokens: 0,
                estimated_total_usd: None,
                estimated_total_cny: None,
                estimated_total_tokens: None,
                provenance: "none".to_string(),
                prev_cycle_total_usd,
                delta_total_usd: None,
                delta_total_pct: None,
                checkpoints: vec![CycleCheckpoint::new(now_ts, new_rem, solo_active)],
                updated_at: now_ts,
            };

            cycle_list.push(new_record);
            if cycle_list.len() > MAX_CYCLES_PER_BUCKET {
                cycle_list.remove(0);
            }
        }
    }

    let _ = save_cycle_history(&store);
}

/// 记录账号活跃状态。
/// 1. 同一账号持续活跃：直接延长 end_ts，不设断开限制；
/// 2. 切换至另一账号：先闭合前序账号活跃区间，再推入新账号区间。
pub fn record_active_account(account_id: &str, timestamp: i64) {
    if account_id.trim().is_empty() {
        return;
    }
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut spans = load_spans();
    let cutoff = timestamp - MAX_SPANS_RETENTION_DAYS * 86400;

    if let Some(last) = spans.last_mut() {
        if last.account_id == account_id {
            if timestamp >= last.start_ts {
                last.end_ts = last.end_ts.max(timestamp);
            }
        } else {
            // 切号：闭合前序账号的活跃区间
            if timestamp > last.end_ts {
                last.end_ts = timestamp;
            }
            spans.push(AccountUsageSpan {
                account_id: account_id.to_string(),
                start_ts: timestamp,
                end_ts: timestamp,
            });
        }
    } else {
        spans.push(AccountUsageSpan {
            account_id: account_id.to_string(),
            start_ts: timestamp,
            end_ts: timestamp,
        });
    }

    spans.retain(|s| s.end_ts >= cutoff);
    let _ = save_spans(&spans);
}

/// 计算某账号在 [window_start, window_end] 内的有效时间片交集
pub fn active_intervals_for_account(
    account_id: &str,
    window_start: i64,
    window_end: i64,
    spans: &[AccountUsageSpan],
    is_active: bool,
    account_last_used: Option<i64>,
    other_accounts_max_last_used: Option<i64>,
) -> Vec<(i64, i64)> {
    if window_start >= window_end {
        return Vec::new();
    }

    let mut intervals = Vec::new();
    let spans_len = spans.len();

    for (idx, span) in spans.iter().enumerate() {
        if span.account_id == account_id {
            // 若当前账号仍处于全局活跃状态，且本 span 是最后一条记录，则有效结束时间延续至 window_end
            let effective_end = if is_active && idx + 1 == spans_len {
                span.end_ts.max(window_end)
            } else {
                span.end_ts
            };

            let start = span.start_ts.max(window_start);
            let end = effective_end.min(window_end);
            if start <= end {
                intervals.push((start, end));
            }
        }
    }

    // 冷启动兼容：当 spans 为空，且为当前活跃账号，且其 last_used 严格晚于其他所有账号时保守启用
    if intervals.is_empty() && spans.is_empty() && is_active {
        if let Some(last_used) = account_last_used.filter(|&t| t > 0) {
            let strictly_later = other_accounts_max_last_used.filter(|&t| t > 0).map_or(true, |other| last_used > other);
            if strictly_later {
                let start = last_used.max(window_start);
                let end = window_end;
                if start <= end {
                    intervals.push((start, end));
                }
            }
        }
    }

    intervals
}

fn is_timestamp_in_intervals(ts: i64, intervals: &[(i64, i64)]) -> bool {
    intervals.iter().any(|&(s, e)| ts >= s && ts <= e)
}

pub fn parse_rfc3339_timestamp(rfc3339_str: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(rfc3339_str)
        .ok()
        .map(|dt| dt.timestamp())
}

pub fn window_duration_seconds(window: &str) -> i64 {
    let lower = window.trim().to_ascii_lowercase();
    if lower.contains("week") {
        7 * 86400
    } else if lower.contains("5h") {
        5 * 3600
    } else if lower.contains("1h") {
        3600
    } else if lower.contains("24h") || lower.contains("day") {
        86400
    } else {
        18000
    }
}

pub fn is_placeholder_window(remaining_fraction: f64, reset_ts: i64, now_ts: i64, window_secs: i64) -> bool {
    if remaining_fraction < 1.0 {
        return false;
    }
    (reset_ts - now_ts - window_secs).abs() <= 90
}

/// 计算单个事件的费用。严禁捏造未定价模型单价！未匹配返回 None。
fn evaluate_event_cost(event: &GenerationEvent, prices: &[ApiPricing]) -> Option<f64> {
    let matched_price = match_model_price(&event.model, prices)?;
    let input_cost = (event.input_tokens as f64 * matched_price.input) / 1_000_000.0;
    let output_cost = (event.output_tokens as f64 * matched_price.output) / 1_000_000.0;
    let cached_cost = (event.cached_tokens as f64 * matched_price.cached) / 1_000_000.0;
    Some(input_cost + output_cost + cached_cost)
}

/// 代表模型典型 4:1 (0.8*input + 0.2*output) 混合单价 ($/1M tokens)
fn blended_reference_price_per_m_tokens(pool: QuotaPool, prices: &[ApiPricing]) -> f64 {
    let matched = match pool {
        QuotaPool::Gemini => prices
            .iter()
            .find(|p| {
                let (exact, _) = pricing_keys(&p.model);
                exact == "gemini-3-8-flash"
            })
            .or_else(|| {
                prices.iter().find(|p| {
                    let (exact, _) = pricing_keys(&p.model);
                    exact == "gemini-2-5-pro"
                })
            })
            .or_else(|| {
                prices.iter().find(|p| {
                    let (exact, base) = pricing_keys(&p.model);
                    exact.starts_with("gemini-")
                        && (exact.contains("-pro") || exact.contains("-flash") || base.is_some())
                })
            }),
        QuotaPool::ThirdParty => prices.iter().find(|p| {
            let (exact, _) = pricing_keys(&p.model);
            exact.contains("claudesonnet55")
        }).or_else(|| prices.iter().find(|p| {
            let (exact, _) = pricing_keys(&p.model);
            exact.contains("claudesonnet46") || exact.contains("claude-sonnet-4-6")
        })).or_else(|| prices.iter().find(|p| {
            let (exact, _) = pricing_keys(&p.model);
            exact.contains("claude") || exact.contains("gpt")
        })),
        QuotaPool::Argon => prices.iter().find(|p| {
            let (exact, _) = pricing_keys(&p.model);
            exact.contains("argon")
        }),
        QuotaPool::Carbon => prices.iter().find(|p| {
            let (exact, _) = pricing_keys(&p.model);
            exact.contains("carbon")
        }),
    };

    if let Some(p) = matched {
        0.8 * p.input + 0.2 * p.output
    } else {
        match pool {
            QuotaPool::Gemini => 2.0,      // 0.8 * 0.75 + 0.2 * 3.75 ~ 1.35 或 Pro 4:1 混合
            QuotaPool::ThirdParty => 5.4,  // 0.8 * 3.0 + 0.2 * 15.0
            QuotaPool::Argon => 3.6,       // 0.8 * 2.0 + 0.2 * 10.0
            QuotaPool::Carbon => 3.6,      // 0.8 * 2.0 + 0.2 * 10.0
        }
    }
}

pub fn normalize_tier(tier_raw: &str) -> &'static str {
    let lower = tier_raw.trim().to_ascii_lowercase();
    if lower.contains("ultra") {
        "ultra"
    } else if lower.contains("pro") {
        "pro"
    } else if lower.contains("free") || lower.contains("starter") {
        "free"
    } else {
        "unknown"
    }
}

pub fn builtin_tier_reference_cap_usd(tier_key: &str, pool_key: &str, window_key: &str) -> Option<f64> {
    let tier = normalize_tier(tier_key);
    let pool = pool_key.trim().to_ascii_lowercase();
    let is_weekly = window_key.contains("week");
    let is_5h = window_key.contains("5h") || window_key.contains("hour") || (!is_weekly && !window_key.contains("day"));

    match tier {
        "pro" => match pool.as_str() {
            "gemini" => if is_weekly { Some(35.0) } else if is_5h { Some(5.0) } else { Some(35.0) },
            "3p" | "third_party" => if is_weekly { Some(25.0) } else if is_5h { Some(5.0) } else { Some(25.0) },
            "argon" => if is_weekly { Some(25.0) } else if is_5h { Some(5.0) } else { Some(25.0) },
            "carbon" => if is_weekly { Some(25.0) } else if is_5h { Some(5.0) } else { Some(25.0) },
            _ => None,
        },
        "ultra" => match pool.as_str() {
            "gemini" => if is_weekly { Some(175.0) } else if is_5h { Some(25.0) } else { Some(175.0) },
            "3p" | "third_party" => if is_weekly { Some(125.0) } else if is_5h { Some(25.0) } else { Some(125.0) },
            "argon" => if is_weekly { Some(125.0) } else if is_5h { Some(25.0) } else { Some(125.0) },
            "carbon" => if is_weekly { Some(125.0) } else if is_5h { Some(25.0) } else { Some(125.0) },
            _ => None,
        },
        "free" => match pool.as_str() {
            "gemini" => if is_weekly { Some(5.0) } else if is_5h { Some(1.0) } else { Some(5.0) },
            "3p" | "third_party" => if is_weekly { Some(5.0) } else if is_5h { Some(1.0) } else { Some(5.0) },
            "argon" => if is_weekly { Some(5.0) } else { Some(1.0) },
            "carbon" => if is_weekly { Some(5.0) } else { Some(1.0) },
            _ => None,
        },
        _ => None,
    }
}

fn tier_weight(tier_key: &str) -> f64 {
    match normalize_tier(tier_key) {
        "ultra" => 5.0,
        "pro" => 1.0,
        "free" => 0.2,
        _ => 1.0,
    }
}

fn calculate_median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        Some((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Some(values[mid])
    }
}

fn lookup_manual_reference_cap(
    config: &AppConfig,
    tier_key: &str,
    pool_key: &str,
    window_key: &str,
    bucket_id: &str,
) -> Option<f64> {
    let composite_key = format!("{}:{}:{}", tier_key.to_ascii_lowercase(), pool_key, window_key);
    config
        .quota_valuation
        .reference_caps_usd
        .get(&composite_key)
        .or_else(|| config.quota_valuation.reference_caps_usd.get(&format!("{}:{}", pool_key, window_key)))
        .or_else(|| {
            if pool_key == "3p" {
                config
                    .quota_valuation
                    .reference_caps_usd
                    .get(&format!("{}:third_party:{}", tier_key, window_key))
                    .or_else(|| config.quota_valuation.reference_caps_usd.get(&format!("third_party:{}", window_key)))
            } else {
                None
            }
        })
        .or_else(|| config.quota_valuation.reference_caps_usd.get(bucket_id))
        .or_else(|| config.quota_valuation.reference_caps_usd.get(pool_key))
        .copied()
        .filter(|c| c.is_finite() && *c > 0.0)
}

/// 当账号仅上报标准 4 池（Gemini 5h/周 + Claude/GPT 5h/周，无独立 Argon/Carbon 桶）时，
/// 所有 Gemini 4 子系列（含 Carbon / Argon / Orchestrator）统一归入共享 Gemini 池统计。
pub fn event_pool_for_account(
    model_name: &str,
    has_dedicated_argon: bool,
    has_dedicated_carbon: bool,
) -> Option<QuotaPool> {
    match model_quota_pool(model_name, None)? {
        QuotaPool::Argon if !has_dedicated_argon => Some(QuotaPool::Gemini),
        QuotaPool::Carbon if !has_dedicated_carbon => Some(QuotaPool::Gemini),
        other => Some(other),
    }
}

/// 判定两个账号的最新配额快照是否指向同一个 Google One 家庭组共享池。
/// 条件：至少存在一个已产生实质消耗 (< 99.5%) 的主共享池（Gemini 或 3P），重置时间一致 (≤10s) 且余量同步 (≤0.15%)，
/// 且不存在其他主共享池余量或重置时间显著冲突。
pub fn accounts_share_live_quota_pool(
    left: &crate::models::quota::QuotaData,
    right: &crate::models::quota::QuotaData,
) -> bool {
    if left.is_forbidden || right.is_forbidden {
        return false;
    }
    if (left.last_updated - right.last_updated).abs() > 600 {
        return false;
    }
    let now_ts = left.last_updated.max(right.last_updated);
    let left_buckets = get_account_effective_buckets(left, now_ts);
    let right_buckets = get_account_effective_buckets(right, now_ts);

    let mut matched_non_full = 0_usize;
    for target_id in ["gemini-weekly", "gemini-5h", "3p-weekly", "3p-5h"] {
        let lb = left_buckets.iter().find(|(b, _, _)| b.bucket_id.eq_ignore_ascii_case(target_id));
        let rb = right_buckets.iter().find(|(b, _, _)| b.bucket_id.eq_ignore_ascii_case(target_id));
        if let (Some((lb, _, _)), Some((rb, _, _))) = (lb, rb) {
            let l_known = lb.remaining_fraction_known != Some(false) && lb.remaining_fraction.is_finite();
            let r_known = rb.remaining_fraction_known != Some(false) && rb.remaining_fraction.is_finite();
            if !l_known || !r_known {
                continue;
            }
            let Some(l_reset) = parse_rfc3339_timestamp(&lb.reset_time) else { continue; };
            let Some(r_reset) = parse_rfc3339_timestamp(&rb.reset_time) else { continue; };
            let same_reset = (l_reset - r_reset).abs() <= 10;
            let same_rem = (lb.remaining_fraction - rb.remaining_fraction).abs() <= 0.0015;
            if !same_reset || !same_rem {
                // 若任一非满额池明显不同步，说明并非同一共享池
                if lb.remaining_fraction < 0.995 || rb.remaining_fraction < 0.995 {
                    return false;
                }
                continue;
            }
            if lb.remaining_fraction < 0.995 {
                matched_non_full += 1;
            }
        }
    }
    matched_non_full >= 1
}

#[derive(Debug, Clone)]
struct AttributedLocalEvent {
    ts: i64,
    io_u: f64,
    cache_u: f64,
    total_u: f64,
}

fn infer_step_fraction(checkpoints: &[CycleCheckpoint]) -> f64 {
    let mut min_step = 1.0_f64;
    for pair in checkpoints.windows(2) {
        let diff = (pair[0].remaining_fraction - pair[1].remaining_fraction).abs();
        if diff >= CHECKPOINT_EPSILON && diff < min_step {
            min_step = diff;
        }
    }
    if min_step <= 0.01 {
        // 归一到常见步长档位 (0.1% 或 0.5% 或 1.0%)
        if min_step <= 0.0015 {
            0.001
        } else if min_step <= 0.006 {
            0.005
        } else {
            0.01
        }
    } else {
        0.001
    }
}

/// 自适应斜率求解器（独享锚点优先 + 外部活跃度感知分位数）
/// 返回: (k_hat, k_low, k_high, cache_alpha, valid_count, solo_count)
pub fn solve_pool_rate_k(
    samples: &[IntervalSlopeSample],
    step_eps: f64,
    ref_cap_opt: Option<f64>,
    external_activity_hint: f64,
) -> Option<(f64, f64, f64, f64, u32, u32)> {
    let min_cap = ref_cap_opt.map_or(1.0, |c| (c * 0.15).max(1.0));
    let max_cap = ref_cap_opt.map_or(2500.0, |c| (c * 6.0).max(500.0));

    let valid: Vec<&IntervalSlopeSample> = samples
        .iter()
        .filter(|s| {
            let min_drop = if s.solo { step_eps } else { (step_eps * 2.0).max(0.002) };
            if s.delta_u < 0.01 || s.delta_fraction < min_drop || !s.delta_u.is_finite() || !s.delta_fraction.is_finite() {
                return false;
            }
            let implied_cap = s.delta_u / s.delta_fraction;
            implied_cap >= min_cap && implied_cap <= max_cap
        })
        .collect();

    let solo_samples: Vec<&&IntervalSlopeSample> = valid.iter().filter(|s| s.solo).collect();
    let solo_count = solo_samples.len() as u32;

    // 仅当拥有 >= 4 个干净独享锚点时才微调缓存权重；被动混用严禁擅自打折缓存（避免 90%+ 高缓存被腰斩）
    let candidate_alphas: &[f64] = if solo_samples.len() >= 4 {
        &[0.85, 1.0, 1.15]
    } else {
        &[1.0]
    };

    let eval_with_alpha = |alpha: f64| -> Option<(f64, f64, f64, f64)> {
        let eff_u_of = |s: &IntervalSlopeSample| -> f64 {
            let io = if s.delta_io_u > 0.0 || s.delta_cache_u > 0.0 {
                s.delta_io_u + alpha * s.delta_cache_u
            } else {
                s.delta_u
            };
            io.max(1e-6)
        };

        // 1. 独享校准样本充足时，直接精确收敛（仅含步长量化误差）
        let solo_drop_sum: f64 = solo_samples.iter().map(|s| s.delta_fraction).sum();
        if solo_samples.len() >= 2 || solo_drop_sum >= 0.015 {
            let sum_u: f64 = solo_samples.iter().map(|s| eff_u_of(s)).sum();
            if sum_u > 0.01 {
                let n = solo_samples.len() as f64;
                let err_y = n.sqrt() * step_eps;
                let k_hat = solo_drop_sum / sum_u;
                let k_low = ((solo_drop_sum - err_y).max(step_eps * 0.5)) / sum_u;
                let k_high = (solo_drop_sum + err_y) / sum_u;
                let rel_band = (k_high - k_low) / k_hat.max(1e-9);
                return Some((k_hat, k_low, k_high, rel_band + 0.05 * (alpha - 1.0).abs()));
            }
        }

        // 2. 宏区间合并样本自适应估计（至少 4 个活跃宏区间且累计跌落 >= 2.5%）
        let total_drop: f64 = valid.iter().map(|s| s.delta_fraction).sum();
        if valid.len() < 4 || total_drop < 0.025 {
            return None;
        }

        let mut ratios: Vec<(f64, f64, f64, f64)> = valid
            .iter()
            .map(|s| {
                let eu = eff_u_of(s);
                let r_mid = s.delta_fraction / eu;
                let r_lo = (s.delta_fraction - step_eps).max(step_eps * 0.25) / eu;
                let r_hi = (s.delta_fraction + step_eps) / eu;
                (r_mid, r_lo, r_hi, eu)
            })
            .collect();
        ratios.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        let total_w: f64 = ratios.iter().map(|x| x.3).sum();
        if total_w <= 0.0 {
            return None;
        }
        let pick_quantile = |q: f64, f: fn(&(f64, f64, f64, f64)) -> f64| -> f64 {
            let target = total_w * q;
            let mut acc = 0.0;
            for item in &ratios {
                acc += item.3;
                if acc >= target {
                    return f(item);
                }
            }
            f(ratios.last().unwrap())
        };

        let ext_hint = external_activity_hint.clamp(0.0, 1.0);
        let (k_hat, k_low, k_high) = if ext_hint < 0.05 {
            // 静默期外部活动接近 0：采用总量比与中位数融合的无偏中心估计，杜绝下分位数把结算延迟误判为“他人消耗”
            let k_sum = total_drop / total_w;
            let k_med = pick_quantile(0.50, |x| x.0);
            let kh = 0.5 * k_sum + 0.5 * k_med;
            let kl = pick_quantile(0.30, |x| x.1).min(kh);
            let khi = pick_quantile(0.70, |x| x.2).max(kh);
            (kh, kl, khi)
        } else {
            // 已观测到明确静默外部活动：随外部活跃占比平滑下移分位数以剥离并发叠加
            let q_mid = (0.45 - 0.25 * ext_hint).clamp(0.20, 0.45);
            let kh = pick_quantile(q_mid, |x| x.0);
            let kl = pick_quantile((q_mid - 0.12).max(0.10), |x| x.1).min(kh);
            let khi = pick_quantile((q_mid + 0.15).min(0.65), |x| x.2).max(kh);
            (kh, kl, khi)
        };

        let rel_band = (k_high - k_low) / k_hat.max(1e-9);
        Some((k_hat, k_low, k_high, rel_band + 0.08 * (alpha - 1.0).abs()))
    };

    let mut best: Option<(f64, f64, f64, f64, f64)> = None;
    for &alpha in candidate_alphas {
        if let Some((kh, kl, khi, score)) = eval_with_alpha(alpha) {
            if best.as_ref().map_or(true, |b| score < b.4) {
                best = Some((kh, kl, khi, alpha, score));
            }
        }
    }

    best.map(|(kh, kl, khi, alpha, _)| (kh, kl, khi, alpha, valid.len() as u32, solo_count))
}

/// 外部消耗判定专用的宽限边界：考虑 Google 配额接口常见 1~5 分钟异步结算滞后，
/// 若跌落前 300 秒内本机刚发生过生成请求，绝不可将该延迟落账误判为“他人静默消耗”。
fn external_silence_bounds(prev: &CycleCheckpoint, curr: &CycleCheckpoint) -> (i64, i64) {
    (prev.effective_last_ts().saturating_sub(300), curr.ts.saturating_add(60))
}

/// 利用周期历史采样点 (checkpoints) 与本机归属的生成事件时间戳对比，
/// 识别并剥离“本机超过 5 分钟零请求期间云端额度却发生实质扣减”的家庭组/异地消耗比例。
pub fn estimate_external_consumed_fraction_with_coverage(
    checkpoints: &[CycleCheckpoint],
    window_start: i64,
    now_ts: i64,
    current_remaining: f64,
    local_event_timestamps: &[i64],
    full_span_coverage: bool,
) -> f64 {
    if checkpoints.is_empty() {
        return 0.0;
    }

    let mut pts: Vec<CycleCheckpoint> = checkpoints
        .iter()
        .filter(|cp| cp.effective_last_ts() >= window_start && cp.remaining_fraction.is_finite())
        .cloned()
        .collect();
    if pts.is_empty() {
        return 0.0;
    }
    pts.sort_by_key(|cp| cp.ts);

    if let Some(last) = pts.last() {
        if now_ts >= last.effective_last_ts()
            && (current_remaining - last.remaining_fraction).abs() >= CHECKPOINT_EPSILON
        {
            pts.push(CycleCheckpoint::new(
                now_ts,
                current_remaining.clamp(0.0, 1.0),
                false,
            ));
        }
    }

    let has_local_event_in = |start_ts: i64, end_ts: i64| -> bool {
        local_event_timestamps
            .iter()
            .any(|&ts| ts >= start_ts && ts <= end_ts)
    };

    let mut external_drop = 0.0_f64;

    // 1. 首次观测前的初始缺失额度：仅当本机从周期起点就全程监控该账号 (full_span_coverage) 且期间无任何本机请求时，才计为外部消耗；
    // 若中途才开始记录周期快照，历史已用部分属于未知前置消耗，绝不可臆断扣在“他人”头上。
    let first = &pts[0];
    if full_span_coverage && first.remaining_fraction < 1.0 - CHECKPOINT_EPSILON {
        let initial_drop = (1.0 - first.remaining_fraction).clamp(0.0, 1.0);
        if !has_local_event_in(window_start, first.ts + 60) {
            external_drop += initial_drop;
        }
    }

    // 2. 相邻采样点之间的扣减：若包含 5 分钟结算滞后宽限窗在内均无本机请求，才实锤为他人/异地消耗
    for pair in pts.windows(2) {
        let prev = &pair[0];
        let curr = &pair[1];
        if curr.remaining_fraction < prev.remaining_fraction - CHECKPOINT_EPSILON {
            let drop = (prev.remaining_fraction - curr.remaining_fraction).clamp(0.0, 1.0);
            let (bound_start, bound_end) = external_silence_bounds(prev, curr);
            if !has_local_event_in(bound_start, bound_end) {
                external_drop += drop;
            }
        }
    }

    let total_used = (1.0 - current_remaining.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    external_drop.clamp(0.0, total_used)
}

/// 计算近 30 分钟外部消耗斜率 (%/h 对应的 0..1 fraction/h) 与当前总消耗速率下的触底倒计时（分钟）
fn compute_burn_rate_and_exhaustion(
    checkpoints: &[CycleCheckpoint],
    current_remaining: f64,
    now_ts: i64,
    reserve_fraction: f64,
    local_event_timestamps: &[i64],
    is_shared_pool: bool,
) -> (Option<f64>, Option<u32>) {
    if checkpoints.len() < 2 {
        return (None, None);
    }
    let lookback_start = now_ts - 1800; // 近 30 分钟
    let recent: Vec<&CycleCheckpoint> = checkpoints
        .iter()
        .filter(|cp| cp.effective_last_ts() >= lookback_start && cp.remaining_fraction.is_finite())
        .collect();
    if recent.len() < 2 {
        return (None, None);
    }

    let first = recent.first().unwrap();
    let last = recent.last().unwrap();
    let dt_secs = (last.ts - first.ts).max(60) as f64;
    let total_drop = (first.remaining_fraction - last.remaining_fraction).max(0.0);

    let mut ext_drop = 0.0;
    if is_shared_pool {
        for pair in recent.windows(2) {
            let prev = pair[0];
            let curr = pair[1];
            if curr.remaining_fraction < prev.remaining_fraction - CHECKPOINT_EPSILON {
                let (s, e) = external_silence_bounds(prev, curr);
                if !local_event_timestamps.iter().any(|&ts| ts >= s && ts <= e) {
                    ext_drop += prev.remaining_fraction - curr.remaining_fraction;
                }
            }
        }
    }

    let ext_rate_per_hour = if ext_drop >= 0.002 {
        Some((ext_drop / dt_secs) * 3600.0)
    } else {
        None
    };

    let total_rate_per_min = (total_drop / dt_secs) * 60.0;
    let headroom = (current_remaining - reserve_fraction).max(0.0);
    let exhaustion_mins = if total_rate_per_min >= 0.001 && headroom > 0.0 {
        let mins = (headroom / total_rate_per_min).round() as u64;
        (mins <= 720).then_some(mins.max(1) as u32)
    } else {
        None
    };

    (ext_rate_per_hour, exhaustion_mins)
}

/// 折算单个配额桶的主流程（对外兼容接口，单测或单桶计算时直接跑完 Pass 1 与 Pass 2）
#[cfg(test)]
pub fn valuate_bucket(
    bucket: &QuotaBucket,
    group_name: &str,
    account_id: &str,
    tier_key: &str,
    is_active: bool,
    account_last_used: Option<i64>,
    other_accounts_max_last_used: Option<i64>,
    now_ts: i64,
    spans: &[AccountUsageSpan],
    events: &[GenerationEvent],
    prices: &[ApiPricing],
    calibration_store: &mut QuotaCapacityCalibrationStore,
    calibration_dirty: &mut bool,
    config: &AppConfig,
    rate: f64,
) -> BucketValuation {
    let mut bv = valuate_bucket_with_cold_share(
        bucket,
        group_name,
        account_id,
        tier_key,
        is_active,
        account_last_used,
        other_accounts_max_last_used,
        now_ts,
        spans,
        events,
        prices,
        calibration_store,
        calibration_dirty,
        config,
        rate,
        1.0,
    );

    let pool_opt = quota_pool(&bucket.bucket_id, group_name);
    let pool_key = match pool_opt {
        Some(QuotaPool::Gemini) => "gemini",
        Some(QuotaPool::ThirdParty) => "3p",
        Some(QuotaPool::Argon) => "argon",
        Some(QuotaPool::Carbon) => "carbon",
        None => "unknown",
    };
    let fraction_known = bucket.remaining_fraction_known != Some(false) && bucket.remaining_fraction.is_finite();
    apply_reference_cap_pass2(
        &mut bv,
        tier_key,
        pool_key,
        &bucket.window.to_ascii_lowercase(),
        pool_opt,
        fraction_known,
        prices,
        calibration_store,
        config,
        rate,
    );
    bv
}

pub fn valuate_bucket_with_cold_share(
    bucket: &QuotaBucket,
    group_name: &str,
    account_id: &str,
    tier_key: &str,
    is_active: bool,
    account_last_used: Option<i64>,
    other_accounts_max_last_used: Option<i64>,
    now_ts: i64,
    spans: &[AccountUsageSpan],
    events: &[GenerationEvent],
    prices: &[ApiPricing],
    calibration_store: &mut QuotaCapacityCalibrationStore,
    calibration_dirty: &mut bool,
    config: &AppConfig,
    rate: f64,
    cold_start_share: f64,
) -> BucketValuation {
    valuate_bucket_with_checkpoints(
        bucket,
        group_name,
        account_id,
        tier_key,
        is_active,
        account_last_used,
        other_accounts_max_last_used,
        now_ts,
        spans,
        events,
        prices,
        calibration_store,
        calibration_dirty,
        config,
        rate,
        cold_start_share,
        &[],
    )
}

pub fn valuate_bucket_with_checkpoints(
    bucket: &QuotaBucket,
    group_name: &str,
    account_id: &str,
    tier_key: &str,
    is_active: bool,
    account_last_used: Option<i64>,
    other_accounts_max_last_used: Option<i64>,
    now_ts: i64,
    spans: &[AccountUsageSpan],
    events: &[GenerationEvent],
    prices: &[ApiPricing],
    calibration_store: &mut QuotaCapacityCalibrationStore,
    calibration_dirty: &mut bool,
    config: &AppConfig,
    rate: f64,
    cold_start_share: f64,
    checkpoints: &[CycleCheckpoint],
) -> BucketValuation {
    let mut dummy_meter = SharedQuotaMeterStore::default();
    let mut dummy_meter_dirty = false;
    valuate_bucket_full(
        bucket,
        group_name,
        account_id,
        tier_key,
        is_active,
        account_last_used,
        other_accounts_max_last_used,
        now_ts,
        spans,
        events,
        prices,
        calibration_store,
        calibration_dirty,
        &mut dummy_meter,
        &mut dummy_meter_dirty,
        config,
        rate,
        cold_start_share,
        checkpoints,
        false,
        false,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn valuate_bucket_full(
    bucket: &QuotaBucket,
    group_name: &str,
    account_id: &str,
    tier_key: &str,
    is_active: bool,
    account_last_used: Option<i64>,
    other_accounts_max_last_used: Option<i64>,
    now_ts: i64,
    spans: &[AccountUsageSpan],
    events: &[GenerationEvent],
    prices: &[ApiPricing],
    calibration_store: &mut QuotaCapacityCalibrationStore,
    calibration_dirty: &mut bool,
    shared_meter: &mut SharedQuotaMeterStore,
    shared_meter_dirty: &mut bool,
    config: &AppConfig,
    rate: f64,
    cold_start_share: f64,
    checkpoints: &[CycleCheckpoint],
    has_dedicated_argon: bool,
    has_dedicated_carbon: bool,
    sibling_weekly_remaining: Option<f64>,
    has_live_family_peers: bool,
) -> BucketValuation {
    let pool_opt = quota_pool(&bucket.bucket_id, group_name);

    let pool_str = match pool_opt {
        Some(QuotaPool::Gemini) => "gemini",
        Some(QuotaPool::ThirdParty) => "third_party",
        Some(QuotaPool::Argon) => "argon",
        Some(QuotaPool::Carbon) => "carbon",
        None => "unknown",
    };

    let fraction_known = bucket.remaining_fraction_known != Some(false) && bucket.remaining_fraction.is_finite();
    let remaining_fraction = if fraction_known {
        bucket.remaining_fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let window_secs = window_duration_seconds(&bucket.window);
    let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap_or(now_ts + window_secs);

    let is_placeholder = fraction_known && is_placeholder_window(remaining_fraction, reset_ts, now_ts, window_secs);
    let window_start = reset_ts - window_secs;
    let window_end = now_ts.min(reset_ts);

    let intervals = if is_placeholder || !fraction_known {
        Vec::new()
    } else {
        active_intervals_for_account(
            account_id,
            window_start,
            window_end,
            spans,
            is_active,
            account_last_used,
            other_accounts_max_last_used,
        )
    };

    let first_span_ts = spans.first().map(|s| s.start_ts);

    let mut used_tokens = 0_u64;
    let mut used_raw_tokens = 0_u64;
    let mut sum_input_tokens = 0_u64;
    let mut sum_cached_tokens = 0_u64;
    let mut sum_output_tokens = 0_u64;
    let mut request_count = 0_u64;
    let mut used_usd = 0.0_f64;
    let mut used_io_usd = 0.0_f64;
    let mut used_cache_usd = 0.0_f64;
    let mut priced_events = 0_u64;
    let mut unpriced_events = 0_u64;
    let mut has_cold_share_events = false;
    let mut local_event_timestamps = Vec::new();
    let mut attributed_events = Vec::new();

    if let Some(expected_pool) = pool_opt {
        for event in events {
            if event.timestamp_seconds < window_start || event.timestamp_seconds > window_end {
                continue;
            }
            if event_pool_for_account(&event.model, has_dedicated_argon, has_dedicated_carbon) != Some(expected_pool) {
                continue;
            }

            let raw_event_tokens = event
                .input_tokens
                .saturating_add(event.output_tokens)
                .saturating_add(event.cached_tokens);
            if raw_event_tokens == 0 && event.total_tokens == 0 {
                continue;
            }

            let effective_share = if let Some(first_ts) = first_span_ts {
                if event.timestamp_seconds >= first_ts {
                    if is_timestamp_in_intervals(event.timestamp_seconds, &intervals) {
                        1.0
                    } else {
                        0.0
                    }
                } else if (is_active || !intervals.is_empty()) && cold_start_share > 0.0 {
                    cold_start_share
                } else {
                    0.0
                }
            } else if cold_start_share > 0.0 {
                if is_timestamp_in_intervals(event.timestamp_seconds, &intervals) {
                    cold_start_share
                } else {
                    0.0
                }
            } else {
                0.0
            };

            if effective_share <= 0.0 {
                continue;
            }
            if effective_share < 0.999 {
                has_cold_share_events = true;
            }
            local_event_timestamps.push(event.timestamp_seconds);
            request_count = request_count.saturating_add(1);
            sum_input_tokens = sum_input_tokens.saturating_add((event.input_tokens as f64 * effective_share).round() as u64);
            sum_cached_tokens = sum_cached_tokens.saturating_add((event.cached_tokens as f64 * effective_share).round() as u64);
            sum_output_tokens = sum_output_tokens.saturating_add((event.output_tokens as f64 * effective_share).round() as u64);
            used_raw_tokens = used_raw_tokens
                .saturating_add((raw_event_tokens as f64 * effective_share).round() as u64);

            let matched_price = match_model_price(&event.model, prices);
            let event_equiv_tokens = if let Some(p) = matched_price {
                if p.input > 0.0 {
                    let equiv_cached = ((event.cached_tokens as f64) * (p.cached / p.input)).round() as u64;
                    event.input_tokens.saturating_add(event.output_tokens).saturating_add(equiv_cached)
                } else {
                    event.input_tokens.saturating_add(event.output_tokens).saturating_add(event.cached_tokens / 10)
                }
            } else {
                event.input_tokens.saturating_add(event.output_tokens).saturating_add(event.cached_tokens / 10)
            };

            let tok = (event_equiv_tokens as f64 * effective_share).round() as u64;
            used_tokens = used_tokens.saturating_add(tok);
            if let Some(p) = matched_price {
                let io_cost = ((event.input_tokens as f64 * p.input) + (event.output_tokens as f64 * p.output)) / 1_000_000.0 * effective_share;
                let c_cost = (event.cached_tokens as f64 * p.cached) / 1_000_000.0 * effective_share;
                let total_cost = io_cost + c_cost;
                used_io_usd += io_cost;
                used_cache_usd += c_cost;
                used_usd += total_cost;
                priced_events += 1;
                attributed_events.push(AttributedLocalEvent {
                    ts: event.timestamp_seconds,
                    io_u: io_cost,
                    cache_u: c_cost,
                    total_u: total_cost,
                });
            } else {
                unpriced_events += 1;
            }
        }
    }

    let mut provenance = if used_tokens > 0 { "used_only".to_string() } else { "none".to_string() };
    let mut estimated_total_usd = None;
    let mut estimated_remaining_usd = None;
    let mut estimated_total_tokens = None;
    let mut estimated_remaining_tokens = None;
    let mut warning = None;
    let mut attribution_opt = None;
    let mut ext_burn_rate_opt = None;
    let mut exhaustion_mins_opt = None;

    if unpriced_events > 0 {
        warning = Some(format!("包含 {} 条未在价格表中精确匹配的模型记录，未计入费用", unpriced_events));
    }

    if fraction_known {
        let used_fraction = (1.0 - remaining_fraction).clamp(0.0, 1.0);
        let full_span_coverage = !has_cold_share_events
            && first_span_ts.map_or(false, |ts| ts <= window_start + 300);
        let sharing_mode_str = shared_meter
            .sharing_modes
            .get(account_id)
            .map(|s| s.as_str())
            .unwrap_or("auto");
        let effective_is_shared = resolve_effective_is_shared(
            sharing_mode_str,
            tier_key,
            has_live_family_peers,
        );

        let external_drop = if !effective_is_shared {
            0.0
        } else {
            estimate_external_consumed_fraction_with_coverage(
                checkpoints,
                window_start,
                window_end,
                remaining_fraction,
                &local_event_timestamps,
                full_span_coverage,
            )
        };
        let local_used_fraction = (used_fraction - external_drop).clamp(0.0, used_fraction);

        let pool_key = match pool_opt {
            Some(QuotaPool::Gemini) => "gemini",
            Some(QuotaPool::ThirdParty) => "3p",
            Some(QuotaPool::Argon) => "argon",
            Some(QuotaPool::Carbon) => "carbon",
            None => "unknown",
        };
        let normalized_window = if bucket.window.to_ascii_lowercase().contains("week") {
            "weekly"
        } else {
            "5h"
        };
        let window_key = bucket.window.to_ascii_lowercase();
        let composite_key = format!("{}:{}:{}", tier_key.to_ascii_lowercase(), pool_key, window_key);
        let meter_key = format!("{}:{}:{}", account_id, pool_key, normalized_window);
        let cycle_id = format!("{}:{}", normalized_window, reset_ts);
        let ref_cap_opt = lookup_manual_reference_cap(config, tier_key, pool_key, &window_key, &bucket.bucket_id)
            .or_else(|| builtin_tier_reference_cap_usd(tier_key, pool_key, &window_key));
        // 允许真实观测容量最高达经验基准 3.5 倍（覆盖 Pro 5h ~$11.5、Pro 周 ~$60-$85、Ultra 周 ~$240+）
        let max_factor = 3.5;
        let blended_per_m = blended_reference_price_per_m_tokens(pool_opt.unwrap_or(QuotaPool::Gemini), prices);

        // --- 提取并沉淀防毒化的宏合并斜率样本（消除云端 1~5 分钟结算延迟导致的单步高低抖动）---
        let step_eps = infer_step_fraction(checkpoints);
        if checkpoints.len() >= 2 && normalize_tier(tier_key) != "unknown" && !has_cold_share_events && unpriced_events == 0 {
            let mut pts: Vec<&CycleCheckpoint> = checkpoints
                .iter()
                .filter(|cp| cp.effective_last_ts() >= window_start && cp.remaining_fraction.is_finite())
                .collect();
            pts.sort_by_key(|cp| cp.ts);

            // 1. 过滤合规的单步跌落，再将 15 分钟内连续的非 solo 微步合并为宏会话段
            let mut macro_segments: Vec<(&CycleCheckpoint, &CycleCheckpoint, bool)> = Vec::new();
            for pair in pts.windows(2) {
                let prev = pair[0];
                let curr = pair[1];
                let drop = prev.remaining_fraction - curr.remaining_fraction;
                if drop < CHECKPOINT_EPSILON {
                    continue;
                }
                if curr.remaining_fraction <= 0.002 || prev.remaining_fraction <= 0.002 {
                    continue;
                }
                if normalized_window == "5h"
                    && sibling_weekly_remaining.is_some_and(|w| (w - curr.remaining_fraction).abs() <= 0.002 && w < 0.995)
                {
                    continue;
                }
                let step_solo = curr.solo_calibrated || !effective_is_shared;
                if let Some(last_seg) = macro_segments.last_mut() {
                    let same_solo = last_seg.2 == step_solo;
                    let contiguous = !step_solo
                        && prev.ts == last_seg.1.ts
                        && (prev.effective_last_ts() - last_seg.1.ts) <= 900;
                    if same_solo && contiguous {
                        last_seg.1 = curr;
                        continue;
                    }
                }
                macro_segments.push((prev, curr, step_solo));
            }

            let slope_list = shared_meter.slope_samples.entry(meter_key.clone()).or_default();
            let mut last_counted_ts = i64::MIN;
            for (seg_prev, seg_curr, seg_solo) in macro_segments {
                let drop = seg_prev.remaining_fraction - seg_curr.remaining_fraction;
                if drop < CHECKPOINT_EPSILON {
                    continue;
                }
                let raw_start = if seg_prev.last_ts >= seg_prev.ts && seg_prev.last_ts > 0 {
                    seg_prev.last_ts.saturating_sub(180)
                } else {
                    seg_prev.ts.saturating_sub(240)
                };
                let b_start = raw_start.max(last_counted_ts.saturating_add(1));
                let b_end = seg_curr.ts.saturating_add(30);
                let mut du = 0.0;
                let mut dio = 0.0;
                let mut dcache = 0.0;
                for ev in &attributed_events {
                    if ev.ts >= b_start && ev.ts <= b_end {
                        du += ev.total_u;
                        dio += ev.io_u;
                        dcache += ev.cache_u;
                    }
                }
                last_counted_ts = b_end;

                if du >= 0.01 && !slope_list.iter().any(|s| s.cycle_id == cycle_id && s.end_ts == seg_curr.ts) {
                    slope_list.push(IntervalSlopeSample {
                        cycle_id: cycle_id.clone(),
                        start_ts: b_start,
                        end_ts: seg_curr.ts,
                        delta_u: du,
                        delta_io_u: dio,
                        delta_cache_u: dcache,
                        delta_fraction: drop,
                        solo: seg_solo,
                    });
                    if slope_list.len() > MAX_SLOPE_SAMPLES {
                        if let Some(non_solo_idx) = slope_list.iter().position(|s| !s.solo) {
                            slope_list.remove(non_solo_idx);
                        } else {
                            slope_list.remove(0);
                        }
                    }
                    *shared_meter_dirty = true;
                }
            }
        }

        // --- 运行自适应斜率求解器或个人独享直算 ---
        let solo_running = shared_meter
            .solo_sessions
            .get(account_id)
            .is_some_and(|s| s.expires_at > now_ts);
        let account_samples = shared_meter
            .slope_samples
            .get(&meter_key)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let ext_activity_hint = if !effective_is_shared || used_fraction <= 0.01 {
            0.0
        } else {
            (external_drop / used_fraction).clamp(0.0, 1.0)
        };
        let solved = if effective_is_shared {
            solve_pool_rate_k(account_samples, step_eps, ref_cap_opt, ext_activity_hint)
        } else {
            None
        };

        let calibrated_fallback_cap: Option<(f64, u32)> = if effective_is_shared && solved.is_none() {
            calibration_store.samples.get(&composite_key).and_then(|samples| {
                let mut valid_caps: Vec<f64> = samples
                    .iter()
                    .map(|s| s.total_usd)
                    .filter(|&v| v.is_finite() && v > 0.0 && ref_cap_opt.map_or(true, |cap| v >= cap * 0.6 && v <= cap * max_factor))
                    .collect();
                let count = valid_caps.len() as u32;
                calculate_median(&mut valid_caps).map(|med| (med, count))
            })
        } else {
            None
        };

        let mut attr = SharedPoolAttribution {
            state: if solo_running { "solo_active".into() } else { "uncalibrated".into() },
            is_shared_pool: effective_is_shared,
            sample_count: account_samples.len() as u32,
            solo_sample_count: account_samples.iter().filter(|s| s.solo).count() as u32,
            step_fraction: step_eps,
            cache_weight_factor: 1.0,
            estimated_pool_capacity_u: None,
            local_used_fraction: None,
            local_used_min_fraction: None,
            local_used_max_fraction: None,
            external_used_fraction: None,
            silent_external_fraction: external_drop,
            uncalibrated_mixed_fraction: 0.0,
            local_share_of_used: None,
            request_count,
            input_tokens: sum_input_tokens,
            cached_tokens: sum_cached_tokens,
            output_tokens: sum_output_tokens,
            local_used_u: used_usd,
        };

        if !effective_is_shared {
            // 个人独享账号（如 Google AI Pro）：已用进度 100% 归属本机，0% 外部消耗，绝不显示待校准灰条或假他人占比
            attr.state = if solo_running {
                "solo_active".into()
            } else if used_fraction >= 0.03 && priced_events > 0 {
                "converged".into()
            } else {
                "calibrating".into()
            };
            attr.local_used_fraction = Some(used_fraction);
            attr.local_used_min_fraction = Some(used_fraction);
            attr.local_used_max_fraction = Some(used_fraction);
            attr.external_used_fraction = Some(0.0);
            attr.local_share_of_used = Some(if used_fraction > CHECKPOINT_EPSILON { 1.0 } else { 0.0 });
        } else if let Some((k_hat, k_low, k_high, cache_alpha, valid_n, solo_n)) = solved {
            let cap_u = 1.0 / k_hat;
            let rel_band = (k_high - k_low) / k_hat.max(1e-9);
            attr.state = if solo_running {
                "solo_active".into()
            } else if (solo_n >= 1 && rel_band <= 0.15) || solo_n >= 2 || (valid_n >= 6 && rel_band <= 0.25) {
                "converged".into()
            } else {
                "calibrating".into()
            };
            attr.sample_count = valid_n;
            attr.solo_sample_count = solo_n;
            attr.cache_weight_factor = cache_alpha;
            attr.estimated_pool_capacity_u = Some(cap_u);

            if used_fraction <= CHECKPOINT_EPSILON {
                attr.local_used_fraction = Some(0.0);
                attr.local_used_min_fraction = Some(0.0);
                attr.local_used_max_fraction = Some(0.0);
                attr.external_used_fraction = Some(0.0);
                attr.local_share_of_used = Some(0.0);
            } else {
                let eff_used_u = used_io_usd + cache_alpha * used_cache_usd;
                let max_local = (used_fraction - external_drop).max(0.0);
                let mut loc_est = (k_hat * eff_used_u).clamp(0.0, max_local);
                // 静默期零外部跌落时的抖动死区：吸收微小步长/缓存波动，不再凭空显示“他人 0.5%”
                if external_drop < 0.002 && (used_fraction - loc_est) < (0.015_f64).max(used_fraction * 0.12) {
                    loc_est = used_fraction;
                }
                let loc_min = (k_low * eff_used_u).clamp(0.0, loc_est);
                let loc_max = (k_high * eff_used_u).clamp(loc_est, max_local);
                let ext_est = (used_fraction - loc_est).clamp(external_drop, used_fraction);
                attr.local_used_fraction = Some(loc_est);
                attr.local_used_min_fraction = Some(loc_min);
                attr.local_used_max_fraction = Some(loc_max);
                attr.external_used_fraction = Some(ext_est);
                attr.local_share_of_used = Some((loc_est / used_fraction).clamp(0.0, 1.0));
            }
        } else if let Some((cal_cap, cal_n)) = calibrated_fallback_cap {
            let k_hat = 1.0 / cal_cap;
            attr.state = if solo_running { "solo_active".into() } else { "calibrating".into() };
            attr.sample_count = attr.sample_count.max(cal_n);
            attr.estimated_pool_capacity_u = Some(cal_cap);
            if used_fraction <= CHECKPOINT_EPSILON {
                attr.local_used_fraction = Some(0.0);
                attr.local_used_min_fraction = Some(0.0);
                attr.local_used_max_fraction = Some(0.0);
                attr.external_used_fraction = Some(0.0);
                attr.local_share_of_used = Some(0.0);
            } else {
                let max_local = (used_fraction - external_drop).max(0.0);
                let mut loc_est = (k_hat * used_usd).clamp(0.0, max_local);
                if external_drop < 0.002 && (used_fraction - loc_est) < (0.015_f64).max(used_fraction * 0.12) {
                    loc_est = used_fraction;
                }
                attr.local_used_fraction = Some(loc_est);
                attr.local_used_min_fraction = Some((loc_est * 0.90).clamp(0.0, loc_est));
                attr.local_used_max_fraction = Some((loc_est * 1.10).clamp(loc_est, max_local));
                attr.external_used_fraction = Some((used_fraction - loc_est).clamp(external_drop, used_fraction));
                attr.local_share_of_used = Some((loc_est / used_fraction).clamp(0.0, 1.0));
            }
        } else if used_fraction <= CHECKPOINT_EPSILON {
            attr.local_used_fraction = Some(0.0);
            attr.local_used_min_fraction = Some(0.0);
            attr.local_used_max_fraction = Some(0.0);
            attr.external_used_fraction = Some(0.0);
            attr.local_share_of_used = Some(0.0);
        } else if request_count == 0 && full_span_coverage {
            attr.local_used_fraction = Some(0.0);
            attr.local_used_min_fraction = Some(0.0);
            attr.local_used_max_fraction = Some(0.0);
            attr.external_used_fraction = Some(used_fraction);
            attr.silent_external_fraction = used_fraction;
            attr.local_share_of_used = Some(0.0);
        } else {
            if external_drop >= 0.001 {
                attr.external_used_fraction = Some(external_drop);
            }
            attr.uncalibrated_mixed_fraction = (used_fraction - external_drop).max(0.0);
        }

        let reserve_frac = (config.quota_protection.threshold_percentage as f64 / 100.0).clamp(0.0, 0.99);
        let (burn_rate, exh_mins) = compute_burn_rate_and_exhaustion(
            checkpoints,
            remaining_fraction,
            now_ts,
            reserve_frac,
            &local_event_timestamps,
            effective_is_shared,
        );
        ext_burn_rate_opt = burn_rate;
        exhaustion_mins_opt = exh_mins;
        attribution_opt = Some(attr);

        if remaining_fraction < 0.005 && used_tokens > 0 {
            provenance = "exhausted".to_string();
            estimated_remaining_tokens = Some(0);
            if priced_events > 0 {
                estimated_remaining_usd = Some(0.0);
            }

            let effective_frac = if local_used_fraction >= 0.03 { local_used_fraction } else { 1.0 };
            let raw_total_usd = (priced_events > 0).then(|| used_usd / effective_frac);
            let is_severely_diluted = local_used_fraction < 0.03
                || ref_cap_opt.map_or(false, |cap| {
                    let usd_below = raw_total_usd.map_or(true, |t| t < cap * 0.5);
                    let raw_tok_below = if blended_per_m > 0.0 {
                        (used_raw_tokens as f64 / effective_frac) < (cap / blended_per_m * 1_000_000.0) * 0.5
                    } else {
                        true
                    };
                    usd_below && raw_tok_below
                });

            if is_severely_diluted && config.quota_valuation.use_reference_cap && ref_cap_opt.is_some() {
                let cap = attribution_opt
                    .as_ref()
                    .and_then(|a| a.estimated_pool_capacity_u)
                    .unwrap_or_else(|| ref_cap_opt.unwrap());
                estimated_total_usd = Some(cap);
                estimated_remaining_usd = Some(0.0);
                if blended_per_m > 0.0 {
                    estimated_total_tokens = Some((cap / blended_per_m * 1_000_000.0).round() as u64);
                } else {
                    estimated_total_tokens = Some(used_tokens);
                }
            } else {
                estimated_total_tokens = Some((used_tokens as f64 / effective_frac).round() as u64);
                if let Some(total_usd) = raw_total_usd {
                    estimated_total_usd = Some(total_usd);
                }
            }
        } else if local_used_fraction >= 0.03 && used_tokens > 0 {
            let raw_total_usd = (priced_events > 0).then(|| used_usd / local_used_fraction);
            let sane_vs_ref = match (raw_total_usd, ref_cap_opt) {
                (Some(t), Some(cap)) => t >= cap * 0.5 && t <= cap * max_factor,
                _ => true,
            };
            let is_severely_diluted = ref_cap_opt.map_or(false, |cap| {
                let usd_below = raw_total_usd.map_or(true, |t| t < cap * 0.5);
                let raw_tok_below = if blended_per_m > 0.0 {
                    (used_raw_tokens as f64 / local_used_fraction) < (cap / blended_per_m * 1_000_000.0) * 0.5
                } else {
                    true
                };
                usd_below && raw_tok_below
            });

            let is_severely_inflated = ref_cap_opt.map_or(false, |cap| {
                raw_total_usd.map_or(false, |t| t > cap * max_factor)
            });

            if effective_is_shared
                && attribution_opt
                    .as_ref()
                    .is_some_and(|a| a.state == "converged" && a.estimated_pool_capacity_u.is_some())
            {
                let converged_cap = attribution_opt.as_ref().unwrap().estimated_pool_capacity_u.unwrap();
                provenance = "calibrated".to_string();
                estimated_total_usd = Some(converged_cap);
                estimated_remaining_usd = Some(converged_cap * remaining_fraction);
                let per_m = if used_tokens > 0 && used_usd > 0.0 {
                    used_usd / (used_tokens as f64 / 1_000_000.0)
                } else {
                    blended_per_m
                };
                if per_m > 0.0 {
                    let tot_tok = (converged_cap / per_m * 1_000_000.0).round() as u64;
                    estimated_total_tokens = Some(tot_tok);
                    estimated_remaining_tokens = Some((tot_tok as f64 * remaining_fraction).round() as u64);
                }
            } else if sane_vs_ref || (full_span_coverage && cold_start_share >= 0.999 && !is_severely_diluted && !is_severely_inflated) {
                provenance = "observed".to_string();
                let total_tok = (used_tokens as f64 / local_used_fraction).round() as u64;
                let rem_tok = (total_tok as f64 * remaining_fraction).round() as u64;
                estimated_total_tokens = Some(total_tok);
                estimated_remaining_tokens = Some(rem_tok);

                if priced_events > 0 {
                    let total_usd = used_usd / local_used_fraction;
                    let rem_usd = total_usd * remaining_fraction;
                    estimated_total_usd = Some(total_usd);
                    estimated_remaining_usd = Some(rem_usd);

                    // 同步 attribution 容量与拆分比例，杜绝同一行上“剩余金额”与“本机/他人徽标”各自使用不同总池上限
                    if let Some(ref mut a) = attribution_opt {
                        a.estimated_pool_capacity_u = Some(total_usd);
                        if effective_is_shared && a.state != "converged" && !is_severely_diluted && !is_severely_inflated {
                            if a.state == "uncalibrated" {
                                a.state = "calibrating".to_string();
                            }
                            a.local_used_fraction = Some(local_used_fraction);
                            a.local_used_min_fraction = Some((local_used_fraction * 0.92).clamp(0.0, local_used_fraction));
                            a.local_used_max_fraction = Some((local_used_fraction * 1.08).clamp(local_used_fraction, used_fraction));
                            a.external_used_fraction = Some(external_drop);
                            a.uncalibrated_mixed_fraction = 0.0;
                            a.local_share_of_used = Some((local_used_fraction / used_fraction.max(1e-9)).clamp(0.0, 1.0));
                        }
                    }

                    // 高置信度校准样本沉淀（要求无异地/合租空窗扣减且不低于基准 65%，防止轻度稀释污染校准库）
                    let above_calibration_floor = ref_cap_opt.map_or(true, |cap| total_usd >= cap * 0.65);
                    if full_span_coverage
                        && sane_vs_ref
                        && above_calibration_floor
                        && cold_start_share >= 0.999
                        && external_drop < 0.005
                        && local_used_fraction >= 0.15
                        && unpriced_events == 0
                        && total_tok > 0
                        && tier_key != "unknown"
                    {
                        let usd_per_m = total_usd / (total_tok as f64 / 1_000_000.0);
                        let samples = calibration_store.samples.entry(composite_key).or_default();
                        if !samples.iter().any(|s| s.reset_time == bucket.reset_time) {
                            samples.push(CalibrationSample {
                                reset_time: bucket.reset_time.clone(),
                                total_usd,
                                usd_per_m_tokens: usd_per_m,
                                recorded_at: now_ts,
                            });
                            if samples.len() > MAX_CALIBRATION_SAMPLES {
                                samples.remove(0);
                            }
                            *calibration_dirty = true;
                        }
                    }
                }
            } else {
                provenance = "used_only".to_string();
            }
        } else if used_fraction > 0.0 && used_tokens > 0 {
            provenance = "used_only".to_string();
        }
    }

    let used_cny = used_usd * rate;
    let estimated_total_cny = estimated_total_usd.map(|v| v * rate);
    let estimated_remaining_cny = estimated_remaining_usd.map(|v| v * rate);

    BucketValuation {
        bucket_id: bucket.bucket_id.clone(),
        window: bucket.window.clone(),
        pool: pool_str.to_string(),
        remaining_fraction,
        reset_time: bucket.reset_time.clone(),
        provenance,
        used_usd,
        used_tokens,
        used_raw_tokens,
        estimated_total_usd,
        estimated_remaining_usd,
        estimated_total_tokens,
        estimated_remaining_tokens,
        used_cny,
        estimated_total_cny,
        estimated_remaining_cny,
        warning,
        last_delta_fraction: None,
        consumed_fraction: None,
        delta_total_usd: None,
        delta_total_pct: None,
        attribution: attribution_opt,
        external_burn_rate_per_hour: ext_burn_rate_opt,
        estimated_exhaustion_minutes: exhaustion_mins_opt,
    }
}

fn apply_reference_cap_pass2(
    bv: &mut BucketValuation,
    tier_key: &str,
    pool_key: &str,
    window_key: &str,
    pool_opt: Option<QuotaPool>,
    fraction_known: bool,
    prices: &[ApiPricing],
    calibration_store: &QuotaCapacityCalibrationStore,
    config: &AppConfig,
    rate: f64,
) {
    let can_use_reference = fraction_known
        && (bv.provenance == "none" || bv.provenance == "used_only")
        && config.quota_valuation.use_reference_cap;

    if !can_use_reference {
        return;
    }

    let composite_key = format!("{}:{}:{}", tier_key.to_ascii_lowercase(), pool_key, window_key);
    let manual_cap = lookup_manual_reference_cap(config, tier_key, pool_key, window_key, &bv.bucket_id);

    let ref_cap = builtin_tier_reference_cap_usd(tier_key, pool_key, window_key);
    let max_factor = 3.5;
    let valid_samples: Vec<&CalibrationSample> = calibration_store
        .samples
        .get(&composite_key)
        .map(|samples| {
            samples
                .iter()
                .filter(|s| {
                    s.total_usd.is_finite()
                        && s.total_usd > 0.0
                        && ref_cap.map_or(true, |cap| s.total_usd >= cap * 0.6 && s.total_usd <= cap * max_factor)
                })
                .collect()
        })
        .unwrap_or_default();

    let calibrated_cap = if valid_samples.is_empty() {
        None
    } else {
        let mut totals: Vec<f64> = valid_samples.iter().map(|s| s.total_usd).collect();
        calculate_median(&mut totals)
    };

    let calibrated_usd_per_m = if valid_samples.is_empty() {
        None
    } else {
        let mut per_m: Vec<f64> = valid_samples.iter().map(|s| s.usd_per_m_tokens).collect();
        calculate_median(&mut per_m)
    };

    let estimated_ref_cap = if manual_cap.is_none() && calibrated_cap.is_none() {
        ref_cap
    } else {
        None
    };

    let chosen_cap = manual_cap.or(calibrated_cap).or(estimated_ref_cap);

    if let Some(cap) = chosen_cap {
        bv.provenance = if manual_cap.is_some() {
            "manual_reference".to_string()
        } else if calibrated_cap.is_some() {
            "calibrated".to_string()
        } else {
            "estimated_reference".to_string()
        };

        bv.estimated_total_usd = Some(cap);
        bv.estimated_remaining_usd = Some(cap * bv.remaining_fraction);

        let per_m = calibrated_usd_per_m.unwrap_or_else(|| {
            blended_reference_price_per_m_tokens(pool_opt.unwrap_or(QuotaPool::Gemini), prices)
        });
        if per_m > 0.0 {
            bv.estimated_total_tokens = Some((cap / per_m * 1_000_000.0).round() as u64);
            bv.estimated_remaining_tokens = Some(((cap * bv.remaining_fraction) / per_m * 1_000_000.0).round() as u64);
        }

        bv.used_cny = bv.used_usd * rate;
        bv.estimated_total_cny = bv.estimated_total_usd.map(|v| v * rate);
        bv.estimated_remaining_cny = bv.estimated_remaining_usd.map(|v| v * rate);
    }
}

fn extract_synthetic_5h_bucket(
    models: &[crate::models::quota::ModelQuota],
    pool: QuotaPool,
    now_ts: i64,
) -> Option<QuotaBucket> {
    let mut rem_fractions = Vec::new();
    let mut reset_timestamps = Vec::new();

    for m in models {
        if m.name.to_ascii_lowercase().ends_with("-disabled") {
            continue;
        }
        if m.quota_bucket_id
            .as_deref()
            .map_or(false, |id| id.to_ascii_lowercase().contains("week"))
        {
            continue;
        }
        if model_quota_pool(&m.name, m.display_name.as_deref()) != Some(pool) {
            continue;
        }
        if let Some(ts) = parse_rfc3339_timestamp(&m.reset_time) {
            if ts > now_ts + 6 * 3600 {
                continue;
            }
            if ts > now_ts {
                reset_timestamps.push(ts);
            }
        }
        if m.percentage_known == Some(false) {
            continue;
        }
        let fraction = m.observed_remaining_fraction
            .or_else(|| (m.percentage >= 0).then(|| m.percentage as f64 / 100.0));
        if let Some(f) = fraction {
            rem_fractions.push(f);
        }
    }

    if rem_fractions.is_empty() {
        return None;
    }

    let avg_f = calculate_median(&mut rem_fractions)?;
    let reset_ts = reset_timestamps.into_iter().min().unwrap_or(now_ts + 18000);
    let (bucket_id, window_str, display_name) = match pool {
        QuotaPool::Gemini => ("gemini-5h", "5h", "Gemini 5h"),
        QuotaPool::ThirdParty => ("3p-5h", "5h", "Claude/GPT 5h"),
        QuotaPool::Argon => ("gemini-argon-wtu-weekly", "weekly", "Gemini 4 Argon"),
        QuotaPool::Carbon => ("gemini-carbon-5h", "5h", "Gemini 4 Carbon 5h"),
    };

    Some(QuotaBucket {
        bucket_id: bucket_id.to_string(),
        window: window_str.to_string(),
        remaining_fraction: avg_f,
        remaining_fraction_known: Some(true),
        reset_time: chrono::DateTime::from_timestamp(reset_ts, 0).unwrap().to_rfc3339(),
        display_name: Some(display_name.to_string()),
        description: None,
    })
}

fn get_account_effective_buckets(
    quota: &crate::models::quota::QuotaData,
    now_ts: i64,
) -> Vec<(QuotaBucket, String, Option<QuotaPool>)> {
    let mut result = Vec::new();
    let mut has_gemini_5h = false;
    let mut has_tp_5h = false;
    let mut has_argon = false;

    if let Some(groups) = &quota.quota_groups {
        for group in groups {
            for bucket in &group.buckets {
                let pool_opt = quota_pool(&bucket.bucket_id, &group.display_name);
                let is_5h = bucket.window.to_ascii_lowercase().contains("5h") || (!bucket.window.to_ascii_lowercase().contains("week") && !bucket.bucket_id.to_ascii_lowercase().contains("week"));
                if is_5h {
                    if pool_opt == Some(QuotaPool::Gemini) { has_gemini_5h = true; }
                    if pool_opt == Some(QuotaPool::ThirdParty) { has_tp_5h = true; }
                }
                if pool_opt == Some(QuotaPool::Argon) {
                    has_argon = true;
                }
                result.push((bucket.clone(), group.display_name.clone(), pool_opt));
            }
        }
    }

    // 仅当服务端未返回 quota_groups（旧缓存兜底）时才由 models 合成桶；
    // 当 quota_groups 已明确返回标准 4 池（Gemini 5h/周 + Claude/GPT 5h/周）时，严禁凭空合成幽灵第 5 池。
    if quota.quota_groups.as_ref().map_or(true, |g| g.is_empty()) && !quota.models.is_empty() {
        if !has_gemini_5h {
            if let Some(b) = extract_synthetic_5h_bucket(&quota.models, QuotaPool::Gemini, now_ts) {
                result.push((b, "Gemini Models".to_string(), Some(QuotaPool::Gemini)));
            }
        }
        if !has_tp_5h {
            if let Some(b) = extract_synthetic_5h_bucket(&quota.models, QuotaPool::ThirdParty, now_ts) {
                result.push((b, "Claude and GPT models".to_string(), Some(QuotaPool::ThirdParty)));
            }
        }
        if !has_argon {
            if let Some(b) = extract_synthetic_5h_bucket(&quota.models, QuotaPool::Argon, now_ts) {
                result.push((b, "Gemini 4 Argon".to_string(), Some(QuotaPool::Argon)));
            }
        }
    }

    result
}

struct RawBucketCalc {
    account_idx: usize,
    tier_key: String,
    pool_key: String,
    window_key: String,
    normalized_window: String,
    pool_opt: Option<QuotaPool>,
    fraction_known: bool,
    effective_is_shared: bool,
    valuation: BucketValuation,
}

/// Pass 1.5：对同订阅档位（如多个个人独享的 Google AI Pro 账号）的同一池子与窗口，
/// 将各账号实测出的单池容量进行消耗量加权与算术均值融合，使同档位所有独享账号共享统一、自洽的池上限
/// （消除“87% 剩余显示的美元反而少于 77% 剩余”以及“未用满 100% 的兄弟账号退回死板默认值”的问题）。
fn unify_same_tier_solo_capacities(
    raw_calcs: &mut [RawBucketCalc],
    config: &AppConfig,
    prices: &[ApiPricing],
    rate: f64,
) {
    #[derive(Default)]
    struct GroupAcc {
        sum_used_usd: f64,
        sum_used_frac: f64,
        sum_used_tokens: u64,
        caps: Vec<f64>,
    }

    let mut groups: BTreeMap<(String, String, String), GroupAcc> = BTreeMap::new();
    for item in raw_calcs.iter() {
        if item.effective_is_shared || item.tier_key == "unknown" || !item.fraction_known {
            continue;
        }
        if lookup_manual_reference_cap(
            config,
            &item.tier_key,
            &item.pool_key,
            &item.window_key,
            &item.valuation.bucket_id,
        )
        .is_some()
        {
            continue;
        }
        let used_frac = (1.0 - item.valuation.remaining_fraction).clamp(0.0, 1.0);
        if used_frac >= 0.03
            && item.valuation.used_usd > 0.0
            && (item.valuation.provenance == "observed"
                || item.valuation.provenance == "exhausted"
                || item.valuation.provenance == "calibrated")
        {
            if let Some(cap) = item.valuation.estimated_total_usd.filter(|c| c.is_finite() && *c > 0.0) {
                let g = groups
                    .entry((
                        item.tier_key.clone(),
                        item.pool_key.clone(),
                        item.normalized_window.clone(),
                    ))
                    .or_default();
                g.sum_used_usd += item.valuation.used_usd;
                g.sum_used_frac += used_frac;
                g.sum_used_tokens = g.sum_used_tokens.saturating_add(item.valuation.used_tokens);
                g.caps.push(cap);
            }
        }
    }

    for item in raw_calcs.iter_mut() {
        if item.effective_is_shared || item.tier_key == "unknown" || !item.fraction_known {
            continue;
        }
        if lookup_manual_reference_cap(
            config,
            &item.tier_key,
            &item.pool_key,
            &item.window_key,
            &item.valuation.bucket_id,
        )
        .is_some()
        {
            continue;
        }
        let key = (
            item.tier_key.clone(),
            item.pool_key.clone(),
            item.normalized_window.clone(),
        );
        let Some(g) = groups.get(&key) else {
            continue;
        };
        if g.caps.is_empty() || g.sum_used_frac < 0.03 {
            continue;
        }

        let pooled_cap = g.sum_used_usd / g.sum_used_frac;
        let mean_cap = g.caps.iter().sum::<f64>() / (g.caps.len() as f64);
        let unified_cap = if g.caps.len() >= 2 {
            0.5 * pooled_cap + 0.5 * mean_cap
        } else {
            pooled_cap
        };

        let fallback_per_m = blended_reference_price_per_m_tokens(
            item.pool_opt.unwrap_or(QuotaPool::Gemini),
            prices,
        );
        let unified_per_m = if item.valuation.used_tokens > 0 && item.valuation.used_usd > 0.0 {
            item.valuation.used_usd / (item.valuation.used_tokens as f64 / 1_000_000.0)
        } else if g.sum_used_tokens > 0 && g.sum_used_usd > 0.0 {
            g.sum_used_usd / (g.sum_used_tokens as f64 / 1_000_000.0)
        } else {
            fallback_per_m
        };

        let rem = item.valuation.remaining_fraction.clamp(0.0, 1.0);
        item.valuation.estimated_total_usd = Some(unified_cap);
        item.valuation.estimated_remaining_usd = Some(unified_cap * rem);
        item.valuation.estimated_total_cny = Some(unified_cap * rate);
        item.valuation.estimated_remaining_cny = Some(unified_cap * rem * rate);
        if unified_per_m > 0.0 {
            let tot_tok = (unified_cap / unified_per_m * 1_000_000.0).round() as u64;
            item.valuation.estimated_total_tokens = Some(tot_tok);
            item.valuation.estimated_remaining_tokens = Some((tot_tok as f64 * rem).round() as u64);
        }
        if item.valuation.provenance == "none" || item.valuation.provenance == "used_only" {
            item.valuation.provenance = "calibrated".to_string();
        }
        if let Some(ref mut attr) = item.valuation.attribution {
            attr.estimated_pool_capacity_u = Some(unified_cap);
            if attr.state != "solo_active" {
                attr.state = "converged".to_string();
            }
        }
    }
}

/// 计算所有已保存账号的配额价值
pub async fn calculate_all_account_valuations() -> Result<QuotaValuationResponse, String> {
    let config = crate::modules::config::load_app_config()?;
    let rate_snapshot = api_pricing::get_exchange_rate(
        Some(config.quota_valuation.usd_to_cny_rate),
        config.quota_valuation.auto_exchange_rate,
    ).await;
    let rate = rate_snapshot.rate;

    let prices_snapshot = api_pricing::get_api_pricing().await.unwrap_or_else(|_| {
        api_pricing::ApiPricingSnapshot {
            parser_revision: 4,
            prices: api_pricing::builtin_fallback_prices(),
            fetched_at: Utc::now().timestamp(),
            stale: true,
            source: "兜底".to_string(),
            warning: None,
            sync_config: Default::default(),
        }
    });

    let index = crate::modules::account::load_account_index()?;
    let current_acc_id = index.current_account_id.as_deref();

    let now_ts = Utc::now().timestamp();

    // 自动初始化当前激活账号时间片
    let mut spans = load_spans();
    if let Some(active_id) = current_acc_id {
        if spans.last().map(|s| s.account_id.as_str()) != Some(active_id) {
            let _ = record_active_account(active_id, now_ts);
            spans = load_spans();
        }
    }

    let since_ts = now_ts - MAX_SPANS_RETENTION_DAYS * 86400;

    let events = tokio::task::spawn_blocking(move || {
        native_token_stats::read_recent_generation_events(since_ts)
    })
    .await
    .map_err(|e| e.to_string())?
    .unwrap_or_default();

    let mut calibration_store = load_calibration();
    let mut calibration_dirty = false;
    let mut shared_meter = load_shared_meter();
    let mut shared_meter_dirty = false;
    // 清理过期的独享校准会话
    let before_sessions = shared_meter.solo_sessions.len();
    shared_meter.solo_sessions.retain(|_, s| s.expires_at > now_ts);
    if shared_meter.solo_sessions.len() != before_sessions {
        shared_meter_dirty = true;
    }
    let cycle_history_store = load_cycle_history();

    let mut accounts_data = Vec::new();
    for entry in &index.accounts {
        if let Ok(acc) = crate::modules::account::load_account(&entry.id) {
            accounts_data.push(acc);
        }
    }

    // 统计各 (pool, normalized_window) 的冷启动消耗权重和
    let mut pool_window_total_weights: BTreeMap<(String, String), f64> = BTreeMap::new();
    for account in &accounts_data {
        let raw_tier = account
            .quota
            .as_ref()
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let tier_key = normalize_tier(raw_tier);
        let w = tier_weight(tier_key);

        if let Some(quota_data) = &account.quota {
            let effective_buckets = get_account_effective_buckets(quota_data, now_ts);
            for (bucket, _group_name, pool_opt) in effective_buckets {
                let pool_key = match pool_opt {
                    Some(QuotaPool::Gemini) => "gemini",
                    Some(QuotaPool::ThirdParty) => "3p",
                    Some(QuotaPool::Argon) => "argon",
                    Some(QuotaPool::Carbon) => "carbon",
                    None => continue,
                };
                let normalized_window = if bucket.window.to_ascii_lowercase().contains("week") {
                    "weekly"
                } else {
                    "5h"
                };
                let fraction_known = bucket.remaining_fraction_known != Some(false) && bucket.remaining_fraction.is_finite();
                if fraction_known {
                    let rem = bucket.remaining_fraction.clamp(0.0, 1.0);
                    let window_secs = window_duration_seconds(&bucket.window);
                    let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap_or(now_ts + window_secs);
                    let is_placeholder = is_placeholder_window(rem, reset_ts, now_ts, window_secs);
                    let used_fraction = (1.0 - rem).clamp(0.0, 1.0);
                    if !is_placeholder && used_fraction > 0.0 {
                        let entry = pool_window_total_weights.entry((pool_key.to_string(), normalized_window.to_string())).or_insert(0.0);
                        *entry += used_fraction * w;
                    }
                }
            }
        }
    }

    // 先执行同家庭组共享池指纹聚类检测，以便在 Pass 1 前准确识别共享态
    let mut family_peers_by_idx: Vec<Vec<String>> = vec![Vec::new(); accounts_data.len()];
    let mut family_group_by_idx: Vec<Option<String>> = vec![None; accounts_data.len()];
    for i in 0..accounts_data.len() {
        for j in (i + 1)..accounts_data.len() {
            if let (Some(qa), Some(qb)) = (&accounts_data[i].quota, &accounts_data[j].quota) {
                if accounts_share_live_quota_pool(qa, qb) {
                    family_peers_by_idx[i].push(accounts_data[j].email.clone());
                    family_peers_by_idx[j].push(accounts_data[i].email.clone());
                    let gid = family_group_by_idx[i]
                        .clone()
                        .unwrap_or_else(|| format!("family-{}", &accounts_data[i].id.chars().take(8).collect::<String>()));
                    family_group_by_idx[i] = Some(gid.clone());
                    family_group_by_idx[j] = Some(gid);
                }
            }
        }
    }

    let mut raw_calcs: Vec<RawBucketCalc> = Vec::new();

    // Pass 1: 实测与分摊计算，沉淀样本
    for (acc_idx, account) in accounts_data.iter().enumerate() {
        let is_active = current_acc_id == Some(account.id.as_str());
        let account_last_used = (account.last_used > 0).then_some(account.last_used);
        let other_max_last_used = accounts_data
            .iter()
            .filter(|a| a.id != account.id && a.last_used > 0)
            .map(|a| a.last_used)
            .max();

        let raw_tier = account
            .quota
            .as_ref()
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let tier_key = normalize_tier(raw_tier);
        let has_peers = !family_peers_by_idx[acc_idx].is_empty();
        let acc_sharing_mode = shared_meter
            .sharing_modes
            .get(&account.id)
            .cloned()
            .unwrap_or_else(|| "auto".to_string());
        let acc_effective_shared = resolve_effective_is_shared(&acc_sharing_mode, tier_key, has_peers);

        if let Some(quota_data) = &account.quota {
            let effective_buckets = get_account_effective_buckets(quota_data, now_ts);
            let has_dedicated_argon = effective_buckets.iter().any(|(_, _, p)| *p == Some(QuotaPool::Argon));
            let has_dedicated_carbon = effective_buckets.iter().any(|(_, _, p)| *p == Some(QuotaPool::Carbon));

            for (bucket, group_name, pool_opt) in &effective_buckets {
                let pool_key = match pool_opt {
                    Some(QuotaPool::Gemini) => "gemini",
                    Some(QuotaPool::ThirdParty) => "3p",
                    Some(QuotaPool::Argon) => "argon",
                    Some(QuotaPool::Carbon) => "carbon",
                    None => "unknown",
                };
                let normalized_window = if bucket.window.to_ascii_lowercase().contains("week") {
                    "weekly"
                } else {
                    "5h"
                };

                let sibling_weekly_rem = if normalized_window == "5h" {
                    effective_buckets
                        .iter()
                        .find(|(b, _, p)| {
                            *p == *pool_opt
                                && b.window.to_ascii_lowercase().contains("week")
                                && b.remaining_fraction_known != Some(false)
                                && b.remaining_fraction.is_finite()
                        })
                        .map(|(b, _, _)| b.remaining_fraction.clamp(0.0, 1.0))
                } else {
                    None
                };

                let fraction_known = bucket.remaining_fraction_known != Some(false) && bucket.remaining_fraction.is_finite();
                let used_fraction = if fraction_known {
                    (1.0 - bucket.remaining_fraction.clamp(0.0, 1.0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };

                let total_weight = pool_window_total_weights.get(&(pool_key.to_string(), normalized_window.to_string())).copied().unwrap_or(0.0);
                let cold_start_share = if used_fraction > 0.0 && total_weight > 0.0 {
                    (used_fraction * tier_weight(tier_key)) / total_weight
                } else {
                    0.0
                };

                let window_secs = window_duration_seconds(&bucket.window);
                let bucket_reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap_or(now_ts + window_secs);
                let cycle_key = format!("{}:{}:{}", account.id, pool_key, normalized_window);
                let active_checkpoints: &[CycleCheckpoint] = cycle_history_store
                    .buckets
                    .get(&cycle_key)
                    .and_then(|list| list.last())
                    .filter(|rec| rec.status == "active" && (rec.reset_ts - bucket_reset_ts).abs() <= 300)
                    .map(|rec| rec.checkpoints.as_slice())
                    .unwrap_or(&[]);

                let bv = valuate_bucket_full(
                    bucket,
                    group_name,
                    &account.id,
                    tier_key,
                    is_active,
                    account_last_used,
                    other_max_last_used,
                    now_ts,
                    &spans,
                    &events,
                    &prices_snapshot.prices,
                    &mut calibration_store,
                    &mut calibration_dirty,
                    &mut shared_meter,
                    &mut shared_meter_dirty,
                    &config,
                    rate,
                    cold_start_share,
                    active_checkpoints,
                    has_dedicated_argon,
                    has_dedicated_carbon,
                    sibling_weekly_rem,
                    has_peers,
                );

                raw_calcs.push(RawBucketCalc {
                    account_idx: acc_idx,
                    tier_key: tier_key.to_string(),
                    pool_key: pool_key.to_string(),
                    window_key: bucket.window.to_ascii_lowercase(),
                    normalized_window: normalized_window.to_string(),
                    pool_opt: *pool_opt,
                    fraction_known,
                    effective_is_shared: acc_effective_shared,
                    valuation: bv,
                });
            }
        }
    }

    // Pass 1.5: 同档位独享账号（如多个 Pro 账号）池容量联合均值合并
    unify_same_tier_solo_capacities(&mut raw_calcs, &config, &prices_snapshot.prices, rate);

    // Pass 2: 对仍处于 none 或 used_only 的桶赋予参考基准
    for item in &mut raw_calcs {
        apply_reference_cap_pass2(
            &mut item.valuation,
            &item.tier_key,
            &item.pool_key,
            &item.window_key,
            item.pool_opt,
            item.fraction_known,
            &prices_snapshot.prices,
            &calibration_store,
            &config,
            rate,
        );
    }

    if calibration_dirty {
        let _ = save_calibration(&calibration_store);
    }
    if shared_meter_dirty {
        let _lock = ACCOUNT_USAGE_LOCK.lock();
        let _ = save_shared_meter(&shared_meter);
    }

    // 重新按账号聚合
    let mut account_valuations = Vec::new();
    for (acc_idx, account) in accounts_data.iter().enumerate() {
        let is_active = current_acc_id == Some(account.id.as_str());
        let tier_key = account
            .quota
            .as_ref()
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let acc_sharing_mode = shared_meter
            .sharing_modes
            .get(&account.id)
            .cloned()
            .unwrap_or_else(|| "auto".to_string());
        let acc_effective_shared = resolve_effective_is_shared(
            &acc_sharing_mode,
            normalize_tier(tier_key),
            !family_peers_by_idx[acc_idx].is_empty(),
        );

        let mut bucket_valuations = Vec::new();
        let mut unpriced_count = 0_u64;

        for item in &raw_calcs {
            if item.account_idx == acc_idx {
                if item.valuation.warning.is_some() {
                    unpriced_count += 1;
                }
                bucket_valuations.push(item.valuation.clone());
            }
        }

        let total_checkpoints: u32 = cycle_history_store
            .buckets
            .iter()
            .filter(|(k, _)| k.starts_with(&format!("{}:", account.id)))
            .flat_map(|(_, list)| list.iter())
            .map(|rec| rec.checkpoints.len() as u32)
            .sum();

        let total_slope_samples: u32 = shared_meter
            .slope_samples
            .iter()
            .filter(|(k, _)| k.starts_with(&format!("{}:", account.id)))
            .map(|(_, list)| list.len() as u32)
            .sum();

        let solo_expires = shared_meter
            .solo_sessions
            .get(&account.id)
            .filter(|s| s.expires_at > now_ts)
            .map(|s| s.expires_at);

        account_valuations.push(AccountQuotaValuation {
            account_id: account.id.clone(),
            email: account.email.clone(),
            subscription_tier: if tier_key == "unknown" { None } else { Some(tier_key.to_string()) },
            is_active,
            buckets: bucket_valuations,
            unpriced_events_count: unpriced_count,
            sharing_mode: acc_sharing_mode,
            effective_is_shared: acc_effective_shared,
            shared_family_group_id: family_group_by_idx[acc_idx].clone(),
            shared_family_peers: family_peers_by_idx[acc_idx].clone(),
            solo_calibration_expires_at: solo_expires,
            total_checkpoints,
            total_slope_samples,
        });
    }

    // 将计算好的折算数据与周期账本同步，并回填内联比较信息
    sync_cycle_valuations(&mut account_valuations, now_ts);

    Ok(QuotaValuationResponse {
        accounts: account_valuations,
        currency: config.quota_valuation.currency,
        display_mode: config.quota_valuation.display_mode,
        usd_to_cny_rate: rate,
        rate_stale: rate_snapshot.stale,
        calculated_at: now_ts,
    })
}

/// CLI 专用纯本地离线只读归因计算：绝不发起网络请求，绝不在磁盘创建或修改任何文件。
pub fn calculate_cached_account_valuations_offline() -> Result<QuotaValuationResponse, String> {
    let config = crate::modules::config::load_app_config().unwrap_or_default();
    let rate = config.quota_valuation.usd_to_cny_rate.max(0.01);
    let prices = api_pricing::cached_pricing()
        .map(|s| s.prices)
        .unwrap_or_else(api_pricing::builtin_fallback_prices);

    let index = crate::modules::account::load_account_index()?;
    let current_acc_id = index.current_account_id.as_deref();
    let now_ts = Utc::now().timestamp();
    let spans = load_spans();
    let since_ts = now_ts - MAX_SPANS_RETENTION_DAYS * 86400;
    let events = native_token_stats::read_recent_generation_events(since_ts).unwrap_or_default();

    let mut calibration_store = load_calibration();
    let mut calibration_dirty = false;
    let mut shared_meter = load_shared_meter();
    let mut shared_meter_dirty = false;
    let cycle_history_store = load_cycle_history();

    let mut accounts_data = Vec::new();
    for entry in &index.accounts {
        if let Ok(acc) = crate::modules::account::load_account(&entry.id) {
            accounts_data.push(acc);
        }
    }

    let mut family_peers_by_idx: Vec<Vec<String>> = vec![Vec::new(); accounts_data.len()];
    for i in 0..accounts_data.len() {
        for j in (i + 1)..accounts_data.len() {
            if let (Some(qa), Some(qb)) = (&accounts_data[i].quota, &accounts_data[j].quota) {
                if accounts_share_live_quota_pool(qa, qb) {
                    family_peers_by_idx[i].push(accounts_data[j].email.clone());
                    family_peers_by_idx[j].push(accounts_data[i].email.clone());
                }
            }
        }
    }

    let mut raw_calcs: Vec<RawBucketCalc> = Vec::new();
    for (acc_idx, account) in accounts_data.iter().enumerate() {
        let is_active = current_acc_id == Some(account.id.as_str());
        let account_last_used = (account.last_used > 0).then_some(account.last_used);
        let other_max_last_used = accounts_data
            .iter()
            .filter(|a| a.id != account.id && a.last_used > 0)
            .map(|a| a.last_used)
            .max();
        let raw_tier = account
            .quota
            .as_ref()
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let tier_key = normalize_tier(raw_tier);
        let has_peers = !family_peers_by_idx[acc_idx].is_empty();
        let acc_sharing_mode = shared_meter
            .sharing_modes
            .get(&account.id)
            .cloned()
            .unwrap_or_else(|| "auto".to_string());
        let acc_effective_shared = resolve_effective_is_shared(&acc_sharing_mode, tier_key, has_peers);

        if let Some(quota_data) = &account.quota {
            let effective_buckets = get_account_effective_buckets(quota_data, now_ts);
            let has_dedicated_argon = effective_buckets.iter().any(|(_, _, p)| *p == Some(QuotaPool::Argon));
            let has_dedicated_carbon = effective_buckets.iter().any(|(_, _, p)| *p == Some(QuotaPool::Carbon));

            for (bucket, group_name, pool_opt) in &effective_buckets {
                let pool_key = match pool_opt {
                    Some(QuotaPool::Gemini) => "gemini",
                    Some(QuotaPool::ThirdParty) => "3p",
                    Some(QuotaPool::Argon) => "argon",
                    Some(QuotaPool::Carbon) => "carbon",
                    None => "unknown",
                };
                let normalized_window = if bucket.window.to_ascii_lowercase().contains("week") {
                    "weekly"
                } else {
                    "5h"
                };
                let sibling_weekly_rem = if normalized_window == "5h" {
                    effective_buckets
                        .iter()
                        .find(|(b, _, p)| *p == *pool_opt && b.window.to_ascii_lowercase().contains("week"))
                        .map(|(b, _, _)| b.remaining_fraction.clamp(0.0, 1.0))
                } else {
                    None
                };
                let window_secs = window_duration_seconds(&bucket.window);
                let bucket_reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap_or(now_ts + window_secs);
                let cycle_key = format!("{}:{}:{}", account.id, pool_key, normalized_window);
                let active_checkpoints: &[CycleCheckpoint] = cycle_history_store
                    .buckets
                    .get(&cycle_key)
                    .and_then(|list| list.last())
                    .filter(|rec| rec.status == "active" && (rec.reset_ts - bucket_reset_ts).abs() <= 300)
                    .map(|rec| rec.checkpoints.as_slice())
                    .unwrap_or(&[]);

                let bv = valuate_bucket_full(
                    bucket,
                    group_name,
                    &account.id,
                    tier_key,
                    is_active,
                    account_last_used,
                    other_max_last_used,
                    now_ts,
                    &spans,
                    &events,
                    &prices,
                    &mut calibration_store,
                    &mut calibration_dirty,
                    &mut shared_meter,
                    &mut shared_meter_dirty,
                    &config,
                    rate,
                    1.0,
                    active_checkpoints,
                    has_dedicated_argon,
                    has_dedicated_carbon,
                    sibling_weekly_rem,
                    has_peers,
                );
                let fraction_known = bucket.remaining_fraction_known != Some(false) && bucket.remaining_fraction.is_finite();
                raw_calcs.push(RawBucketCalc {
                    account_idx: acc_idx,
                    tier_key: tier_key.to_string(),
                    pool_key: pool_key.to_string(),
                    window_key: bucket.window.to_ascii_lowercase(),
                    normalized_window: normalized_window.to_string(),
                    pool_opt: *pool_opt,
                    fraction_known,
                    effective_is_shared: acc_effective_shared,
                    valuation: bv,
                });
            }
        }
    }

    unify_same_tier_solo_capacities(&mut raw_calcs, &config, &prices, rate);
    for item in &mut raw_calcs {
        apply_reference_cap_pass2(
            &mut item.valuation,
            &item.tier_key,
            &item.pool_key,
            &item.window_key,
            item.pool_opt,
            item.fraction_known,
            &prices,
            &calibration_store,
            &config,
            rate,
        );
    }

    let mut account_valuations = Vec::new();
    for (acc_idx, account) in accounts_data.iter().enumerate() {
        let is_active = current_acc_id == Some(account.id.as_str());
        let raw_tier = account
            .quota
            .as_ref()
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let tier_key = normalize_tier(raw_tier);
        let acc_sharing_mode = shared_meter
            .sharing_modes
            .get(&account.id)
            .cloned()
            .unwrap_or_else(|| "auto".to_string());
        let acc_effective_shared = resolve_effective_is_shared(
            &acc_sharing_mode,
            tier_key,
            !family_peers_by_idx[acc_idx].is_empty(),
        );
        let mut bucket_valuations = Vec::new();
        let mut unpriced_count = 0_u64;
        for item in &raw_calcs {
            if item.account_idx == acc_idx {
                if item.valuation.warning.is_some() {
                    unpriced_count += 1;
                }
                bucket_valuations.push(item.valuation.clone());
            }
        }

        account_valuations.push(AccountQuotaValuation {
            account_id: account.id.clone(),
            email: account.email.clone(),
            subscription_tier: if tier_key == "unknown" { None } else { Some(tier_key.to_string()) },
            is_active,
            buckets: bucket_valuations,
            unpriced_events_count: unpriced_count,
            sharing_mode: acc_sharing_mode,
            effective_is_shared: acc_effective_shared,
            shared_family_group_id: None,
            shared_family_peers: family_peers_by_idx[acc_idx].clone(),
            solo_calibration_expires_at: shared_meter
                .solo_sessions
                .get(&account.id)
                .filter(|s| s.expires_at > now_ts)
                .map(|s| s.expires_at),
            total_checkpoints: 0,
            total_slope_samples: 0,
        });
    }

    Ok(QuotaValuationResponse {
        accounts: account_valuations,
        currency: config.quota_valuation.currency,
        display_mode: config.quota_valuation.display_mode,
        usd_to_cny_rate: rate,
        rate_stale: true,
        calculated_at: now_ts,
    })
}

/// 将计算好的估值数据同步到当前活跃周期记录中，并将周期环比/净消耗回填到 BucketValuation 中供前端内联展示
fn sync_cycle_valuations(
    accounts: &mut [AccountQuotaValuation],
    now_ts: i64,
) {
    let _lock = ACCOUNT_USAGE_LOCK.lock();
    let mut store = load_cycle_history();
    let mut store_dirty = false;

    for account in accounts.iter_mut() {
        for bv in account.buckets.iter_mut() {
            let normalized_window = if bv.window.to_ascii_lowercase().contains("week") {
                "weekly"
            } else {
                "5h"
            };
            let pool_key = match bv.pool.as_str() {
                "gemini" => "gemini",
                "third_party" | "3p" => "3p",
                "argon" => "argon",
                "carbon" => "carbon",
                _ => "unknown",
            };
            if pool_key == "unknown" {
                continue;
            }

            let composite_key = format!("{}:{}:{}", account.account_id, pool_key, normalized_window);
            let cycle_list = store.buckets.entry(composite_key).or_default();

            // 若尚无 active 周期记录（例如用户升级后第一次打开软件），立即用当前配额自动补种首条记录
            if cycle_list.is_empty() || cycle_list.last().map(|c| c.status.as_str()) != Some("active") {
                let window_secs = window_duration_seconds(&bv.window);
                let reset_ts = parse_rfc3339_timestamp(&bv.reset_time).unwrap_or(now_ts + window_secs);
                let new_rem = bv.remaining_fraction.clamp(0.0, 1.0);
                let new_record = QuotaCycleRecord {
                    cycle_id: format!("{}:{}", normalized_window, reset_ts),
                    account_id: account.account_id.clone(),
                    pool: bv.pool.clone(),
                    window: normalized_window.to_string(),
                    cycle_start_ts: reset_ts - window_secs,
                    reset_ts,
                    reset_time: bv.reset_time.clone(),
                    status: "active".to_string(),
                    first_observed_remaining: new_rem,
                    latest_remaining: new_rem,
                    min_remaining: new_rem,
                    consumed_fraction: (1.0 - new_rem).clamp(0.0, 1.0),
                    last_delta_fraction: 0.0,
                    sample_count: 1,
                    used_usd: bv.used_usd,
                    used_cny: bv.used_cny,
                    used_tokens: bv.used_tokens,
                    used_raw_tokens: bv.used_raw_tokens,
                    estimated_total_usd: bv.estimated_total_usd,
                    estimated_total_cny: bv.estimated_total_cny,
                    estimated_total_tokens: bv.estimated_total_tokens,
                    provenance: bv.provenance.clone(),
                    prev_cycle_total_usd: None,
                    delta_total_usd: None,
                    delta_total_pct: None,
                    checkpoints: vec![CycleCheckpoint::new(now_ts, new_rem, false)],
                    updated_at: now_ts,
                };
                cycle_list.push(new_record);
                store_dirty = true;
            }

            if let Some(active_cycle) = cycle_list.last_mut() {
                if active_cycle.status == "active" {
                    // 同步最新的折算数据
                    active_cycle.used_usd = bv.used_usd;
                    active_cycle.used_cny = bv.used_cny;
                    active_cycle.used_tokens = bv.used_tokens;
                    active_cycle.used_raw_tokens = bv.used_raw_tokens;
                    active_cycle.estimated_total_usd = bv.estimated_total_usd;
                    active_cycle.estimated_total_cny = bv.estimated_total_cny;
                    active_cycle.estimated_total_tokens = bv.estimated_total_tokens;
                    active_cycle.provenance = bv.provenance.clone();
                    active_cycle.updated_at = now_ts;

                    // 计算跨周期环比
                    if matches!(active_cycle.provenance.as_str(), "observed" | "exhausted") {
                        if let (Some(cur), Some(prev)) = (active_cycle.estimated_total_usd, active_cycle.prev_cycle_total_usd) {
                            if prev > 1e-6 {
                                let diff = cur - prev;
                                let ratio = diff / prev;
                                if ratio.abs() <= 1.0 {
                                    active_cycle.delta_total_usd = Some(diff);
                                    active_cycle.delta_total_pct = Some(ratio * 100.0);
                                } else {
                                    active_cycle.delta_total_usd = None;
                                    active_cycle.delta_total_pct = None;
                                }
                            } else {
                                active_cycle.delta_total_usd = None;
                                active_cycle.delta_total_pct = None;
                            }
                        } else {
                            active_cycle.delta_total_usd = None;
                            active_cycle.delta_total_pct = None;
                        }
                    } else {
                        active_cycle.delta_total_usd = None;
                        active_cycle.delta_total_pct = None;
                    }

                    // 回填到 BucketValuation 供前端内联展示
                    bv.last_delta_fraction = Some(active_cycle.last_delta_fraction);
                    bv.consumed_fraction = Some(active_cycle.consumed_fraction);
                    bv.delta_total_usd = active_cycle.delta_total_usd;
                    bv.delta_total_pct = active_cycle.delta_total_pct;
                    store_dirty = true;
                }
            }
        }
    }

    if store_dirty {
        let _ = save_cycle_history(&store);
    }
}

/// 查询周期额度变化历史
pub async fn get_quota_cycle_history(
    target_account_id: Option<String>,
) -> Result<QuotaCycleHistoryResponse, String> {
    // 若尚未有任何周期账本记录（例如新安装或新升级首开），先触发一次全量账号估值计算以完成补种与折算回填
    let needs_seed = {
        let _lock = ACCOUNT_USAGE_LOCK.lock();
        let s = load_cycle_history();
        s.buckets.is_empty()
    };
    if needs_seed {
        let _ = calculate_all_account_valuations().await;
    }

    let config = crate::modules::config::load_app_config()?;
    let rate_snapshot = api_pricing::get_exchange_rate(
        Some(config.quota_valuation.usd_to_cny_rate),
        config.quota_valuation.auto_exchange_rate,
    ).await;
    let rate = rate_snapshot.rate;
    let now_ts = Utc::now().timestamp();

    let index = crate::modules::account::load_account_index()?;

    // 载入历史周期数据
    let store = {
        let _lock = ACCOUNT_USAGE_LOCK.lock();
        load_cycle_history()
    };

    let mut accounts_summary = Vec::new();
    for entry in &index.accounts {
        if let Some(target) = &target_account_id {
            if entry.id != *target {
                continue;
            }
        }

        let acc_opt = crate::modules::account::load_account(&entry.id).ok();
        let raw_tier = acc_opt.as_ref()
            .and_then(|a| a.quota.as_ref())
            .and_then(|q| q.subscription_tier.as_deref())
            .unwrap_or("unknown");
        let tier_key = normalize_tier(raw_tier);

        // 收集该账号的所有周期的记录
        let mut account_records = Vec::new();
        for (key, records) in &store.buckets {
            if key.starts_with(&format!("{}:", entry.id)) {
                for r in records {
                    account_records.push(r.clone());
                }
            }
        }

        // 按 reset_ts 倒序排列（最新的周期在最前）
        account_records.sort_by(|a, b| b.reset_ts.cmp(&a.reset_ts));

        accounts_summary.push(QuotaCycleAccountSummary {
            account_id: entry.id.clone(),
            email: entry.email.clone(),
            subscription_tier: if tier_key == "unknown" { None } else { Some(tier_key.to_string()) },
            records: account_records,
        });
    }

    Ok(QuotaCycleHistoryResponse {
        accounts: accounts_summary,
        currency: config.quota_valuation.currency,
        usd_to_cny_rate: rate,
        fetched_at: now_ts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_active_account_does_not_drop_events_in_open_interval() {
        // 场景验证：10:00 (ts=36000) 切入账号 A，10:05~11:30 (ts=36300..41400) 连续对话，11:35 (ts=41700) 查询估值
        let switch_ts = 36000;
        let query_ts = 41700;
        let window_start = 30000;
        let window_end = query_ts;

        let spans = vec![AccountUsageSpan {
            account_id: "acc_active".into(),
            start_ts: switch_ts,
            end_ts: switch_ts, // 模拟切号瞬间 записанный span
        }];

        // 查询时账号仍处于当前激活态 is_active = true
        let intervals = active_intervals_for_account(
            "acc_active",
            window_start,
            window_end,
            &spans,
            true, // is_active
            Some(switch_ts),
            None,
        );

        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].0, switch_ts);
        // 关键断言：有效结束时间必须自然延续至 window_end (41700)，绝不截断在 36000！
        assert_eq!(intervals[0].1, window_end);

        // 验证 11:00 (ts=39600) 的对话事件能够被判定在区间内
        assert!(is_timestamp_in_intervals(39600, &intervals));
    }

    #[test]
    fn strict_pool_isolation_prevents_cross_pool_counting() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 0.5,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-07T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 3600;

        let spans = vec![AccountUsageSpan {
            account_id: "acc_1".into(),
            start_ts: reset_ts - 10000,
            end_ts: now_ts,
        }];

        let events = vec![
            GenerationEvent {
                model: "gemini-2.5-pro".into(),
                input_tokens: 10_000,
                output_tokens: 2_000,
                cached_tokens: 0,
                total_tokens: 12_000,
                timestamp_seconds: reset_ts - 5000,
            },
            GenerationEvent {
                model: "claude-3-5-sonnet".into(),
                input_tokens: 100_000,
                output_tokens: 50_000,
                cached_tokens: 0,
                total_tokens: 150_000,
                timestamp_seconds: reset_ts - 5000,
            },
        ];

        let prices = vec![
            ApiPricing {
                model: "gemini-2.5-pro".into(),
                input: 1.25,
                output: 5.0,
                cached: 0.3,
                ..Default::default()
            },
            ApiPricing {
                model: "claude-3-5-sonnet".into(),
                input: 3.0,
                output: 15.0,
                cached: 0.3,
                ..Default::default()
            },
        ];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let config = AppConfig::default();

        let valuation = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_1",
            "pro",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.2,
        );

        assert_eq!(valuation.pool, "gemini");
        assert_eq!(valuation.used_tokens, 12_000);
        assert!((valuation.used_usd - 0.0225).abs() < 1e-6);
    }

    #[test]
    fn small_consumption_prevents_wild_valuation_explosion() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 0.9998,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-07T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 3600;

        let spans = vec![AccountUsageSpan {
            account_id: "acc_1".into(),
            start_ts: reset_ts - 10000,
            end_ts: now_ts,
        }];

        let events = vec![GenerationEvent {
            model: "gemini-2.5-pro".into(),
            input_tokens: 1_000,
            output_tokens: 100,
            cached_tokens: 0,
            total_tokens: 1_100,
            timestamp_seconds: reset_ts - 5000,
        }];

        let prices = vec![ApiPricing {
            model: "gemini-2.5-pro".into(),
            input: 1.25,
            output: 5.0,
            cached: 0.3,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let mut config = AppConfig::default();
        config.quota_valuation.use_reference_cap = false;

        let valuation = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_1",
            "pro",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.2,
        );

        assert_eq!(valuation.provenance, "used_only");
        assert!(valuation.estimated_total_usd.is_none());
        assert!(valuation.used_usd > 0.0);
    }

    #[test]
    fn unknown_tier_does_not_pollute_calibration_pool() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 0.5,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-07T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 3600;

        let spans = vec![AccountUsageSpan {
            account_id: "acc_unknown".into(),
            start_ts: reset_ts - 10000,
            end_ts: now_ts,
        }];

        let events = vec![GenerationEvent {
            model: "gemini-2.5-pro".into(),
            input_tokens: 1_000_000,
            output_tokens: 200_000,
            cached_tokens: 0,
            total_tokens: 1_200_000,
            timestamp_seconds: reset_ts - 5000,
        }];

        let prices = vec![ApiPricing {
            model: "gemini-2.5-pro".into(),
            input: 1.25,
            output: 5.0,
            cached: 0.3,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let config = AppConfig::default();

        let val = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_unknown",
            "unknown", // 未知订阅等级！
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
        );

        assert_eq!(val.provenance, "observed");
        // 关键断言：校准池绝不能被 unknown 等级写入，cal_store 必须保持为空，cal_dirty 必须为 false！
        assert!(cal_store.samples.is_empty());
        assert!(!cal_dirty);
    }

    #[test]
    fn full_quota_uses_builtin_estimated_reference_when_no_calibration() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 1.0,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-07T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 3600;

        let spans = Vec::new();
        let events = Vec::new();
        let prices = vec![ApiPricing {
            model: "gemini-3.8-flash".into(),
            input: 0.75,
            output: 3.75,
            cached: 0.075,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let mut config = AppConfig::default();
        config.quota_valuation.use_reference_cap = true;

        let val = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_pro",
            "pro",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
        );

        assert_eq!(val.provenance, "estimated_reference");
        assert_eq!(val.estimated_total_usd, Some(5.0));
        assert_eq!(val.estimated_remaining_usd, Some(5.0));
        assert!(val.estimated_total_tokens.unwrap() > 0);
    }

    #[test]
    fn unknown_fraction_bucket_never_assigned_reference_cap() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 0.0,
            remaining_fraction_known: Some(false),
            reset_time: "2026-11-07T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 3600;

        let spans = Vec::new();
        let events = Vec::new();
        let prices = vec![ApiPricing {
            model: "gemini-3.8-flash".into(),
            input: 0.75,
            output: 3.75,
            cached: 0.075,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let mut config = AppConfig::default();
        config.quota_valuation.use_reference_cap = true;

        let val = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_pro",
            "pro",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
        );

        assert_eq!(val.provenance, "none");
        assert!(val.estimated_total_usd.is_none());
        assert!(val.estimated_remaining_usd.is_none());
        assert!(val.estimated_total_tokens.is_none());
        assert!(val.estimated_remaining_tokens.is_none());
    }

    #[test]
    fn normalize_tier_maps_google_ai_pro_and_starter() {
        assert_eq!(normalize_tier("Google AI Pro"), "pro");
        assert_eq!(normalize_tier("Antigravity Starter Quota"), "free");
        assert_eq!(normalize_tier("Ultra Plan"), "ultra");
        assert_eq!(normalize_tier("unknown"), "unknown");
        assert_eq!(normalize_tier(""), "unknown");

        assert_eq!(builtin_tier_reference_cap_usd("Google AI Pro", "gemini", "5h"), Some(5.0));
        assert_eq!(builtin_tier_reference_cap_usd("Google AI Pro", "3p", "weekly"), Some(25.0));
    }

    #[test]
    fn equivalent_cached_tokens_prevent_token_explosion() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.93,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-14T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 86400 * 2;

        let spans = vec![AccountUsageSpan {
            account_id: "acc_pro".into(),
            start_ts: reset_ts - 86400 * 7,
            end_ts: now_ts,
        }];

        // 模拟大量提示词缓存命中的事件
        let events = vec![GenerationEvent {
            model: "gemini-3.8-flash".into(),
            input_tokens: 10_000,
            output_tokens: 5_000,
            cached_tokens: 900_000, // 900K 缓存，单价 1/10，等效仅 90K
            total_tokens: 915_000,
            timestamp_seconds: reset_ts - 86400 * 3,
        }];

        let prices = vec![ApiPricing {
            model: "gemini-3.8-flash".into(),
            input: 0.75,
            output: 3.75,
            cached: 0.075,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let config = AppConfig::default();

        let val = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_pro",
            "Google AI Pro",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
        );

        assert_eq!(val.provenance, "observed");
        // 验证等效 tokens 不会爆炸到数亿
        let total_tok = val.estimated_total_tokens.unwrap();
        assert!(total_tok < 10_000_000, "总等效 Token 不应超过 10M，实际为 {}", total_tok);
        assert!(val.estimated_total_usd.is_some());
    }

    struct AbvDataDirGuard {
        _mutex_guard: std::sync::MutexGuard<'static, ()>,
        prev_val: Option<std::ffi::OsString>,
        _temp_dir: tempfile::TempDir,
    }

    impl AbvDataDirGuard {
        fn new() -> Self {
            let mutex_guard = crate::modules::account::tests::TEST_MUTEX
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev_val = std::env::var_os("ABV_DATA_DIR");
            let temp_dir = tempfile::tempdir().unwrap();
            std::env::set_var("ABV_DATA_DIR", temp_dir.path());
            Self {
                _mutex_guard: mutex_guard,
                prev_val,
                _temp_dir: temp_dir,
            }
        }
    }

    impl Drop for AbvDataDirGuard {
        fn drop(&mut self) {
            match &self.prev_val {
                Some(prev) => std::env::set_var("ABV_DATA_DIR", prev),
                None => std::env::remove_var("ABV_DATA_DIR"),
            }
        }
    }

    #[test]
    fn intra_cycle_refresh_tracks_delta_and_ignores_noop_refresh() {
        let _env_guard = AbvDataDirGuard::new();

        let account_id = "test_acc_delta";
        let reset_time = "2026-11-08T12:00:00Z";

        // 第一次刷新：100%
        let mut q1 = crate::models::quota::QuotaData::new();
        q1.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
            display_name: "Gemini".into(),
            description: None,
            buckets: vec![QuotaBucket {
                bucket_id: "gemini-5h".into(),
                window: "5h".into(),
                remaining_fraction: 1.0,
                remaining_fraction_known: Some(true),
                reset_time: reset_time.into(),
                display_name: None,
                description: None,
            }],
        }]);
        record_quota_cycle_refresh(account_id, &q1);

        let store1 = load_cycle_history();
        let rec1 = store1.buckets.get("test_acc_delta:gemini:5h").unwrap().last().unwrap();
        assert_eq!(rec1.latest_remaining, 1.0);
        assert_eq!(rec1.consumed_fraction, 0.0);
        assert_eq!(rec1.last_delta_fraction, 0.0);

        // 第二次刷新：降至 85%（实质变化 -0.15）
        let mut q2 = q1.clone();
        q2.quota_groups.as_mut().unwrap()[0].buckets[0].remaining_fraction = 0.85;
        record_quota_cycle_refresh(account_id, &q2);

        let store2 = load_cycle_history();
        let rec2 = store2.buckets.get("test_acc_delta:gemini:5h").unwrap().last().unwrap();
        assert_eq!(rec2.latest_remaining, 0.85);
        assert!((rec2.consumed_fraction - 0.15).abs() < 1e-6);
        assert!((rec2.last_delta_fraction - (-0.15)).abs() < 1e-6);

        // 第三次刷新：依然为 85%（无变化定时刷新，不得把 last_delta 冲为 0）
        record_quota_cycle_refresh(account_id, &q2);
        let store3 = load_cycle_history();
        let rec3 = store3.buckets.get("test_acc_delta:gemini:5h").unwrap().last().unwrap();
        assert_eq!(rec3.latest_remaining, 0.85);
        assert!((rec3.consumed_fraction - 0.15).abs() < 1e-6);
        assert!((rec3.last_delta_fraction - (-0.15)).abs() < 1e-6, "无变化刷新不得冲掉上次的实质 delta");
        assert_eq!(rec3.sample_count, 3);
    }

    #[test]
    fn idle_100_percent_rolling_window_does_not_spam_completed_cycles() {
        let _env_guard = AbvDataDirGuard::new();

        let account_id = "test_acc_idle";

        // 第一次刷新：100% 满额，重置时间为 T0
        let mut q = crate::models::quota::QuotaData::new();
        q.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
            display_name: "Gemini".into(),
            description: None,
            buckets: vec![QuotaBucket {
                bucket_id: "gemini-5h".into(),
                window: "5h".into(),
                remaining_fraction: 1.0,
                remaining_fraction_known: Some(true),
                reset_time: "2026-11-08T12:00:00Z".into(),
                display_name: None,
                description: None,
            }],
        }]);
        record_quota_cycle_refresh(account_id, &q);

        // 第二次刷新：100% 满额，但 Google 滚动窗口顺延了 10 分钟 (+600s)
        q.quota_groups.as_mut().unwrap()[0].buckets[0].reset_time = "2026-11-08T12:10:00Z".into();
        record_quota_cycle_refresh(account_id, &q);

        // 第三次刷新：100% 满额，再次顺延 30 分钟 (+1800s)
        q.quota_groups.as_mut().unwrap()[0].buckets[0].reset_time = "2026-11-08T12:40:00Z".into();
        record_quota_cycle_refresh(account_id, &q);

        let store = load_cycle_history();
        let list = store.buckets.get("test_acc_idle:gemini:5h").unwrap();
        assert_eq!(list.len(), 1, "空转 100% 滚动窗口顺延绝不能刷屏生成 completed 垃圾周期！");
        assert_eq!(list[0].status, "active");
        assert_eq!(list[0].reset_time, "2026-11-08T12:40:00Z");
    }

    #[test]
    fn cycle_reset_archives_previous_cycle_and_computes_coc_delta() {
        let _env_guard = AbvDataDirGuard::new();

        let account_id = "test_acc_coc";

        // 周期 1：消耗至 70%
        let mut q = crate::models::quota::QuotaData::new();
        q.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
            display_name: "Gemini".into(),
            description: None,
            buckets: vec![QuotaBucket {
                bucket_id: "gemini-5h".into(),
                window: "5h".into(),
                remaining_fraction: 0.70,
                remaining_fraction_known: Some(true),
                reset_time: "2026-11-08T12:00:00Z".into(),
                display_name: None,
                description: None,
            }],
        }]);
        record_quota_cycle_refresh(account_id, &q);

        // 模拟周期 1 产生估值：$5.00
        {
            let mut store = load_cycle_history();
            let rec = store.buckets.get_mut("test_acc_coc:gemini:5h").unwrap().last_mut().unwrap();
            rec.estimated_total_usd = Some(5.00);
            save_cycle_history(&store).unwrap();
        }

        // 周期 2：时间跃迁到下一个 5 小时周期，且重置回 100%
        q.quota_groups.as_mut().unwrap()[0].buckets[0].reset_time = "2026-11-08T17:00:00Z".into();
        q.quota_groups.as_mut().unwrap()[0].buckets[0].remaining_fraction = 1.0;
        record_quota_cycle_refresh(account_id, &q);

        let store = load_cycle_history();
        let list = store.buckets.get("test_acc_coc:gemini:5h").unwrap();
        assert_eq!(list.len(), 2, "真实跨周期重置应归档旧周期并生成新活跃周期");
        assert_eq!(list[0].status, "completed");
        assert_eq!(list[0].estimated_total_usd, Some(5.00));
        assert_eq!(list[1].status, "active");
        assert_eq!(list[1].prev_cycle_total_usd, Some(5.00), "新周期应继承上一周期的总额基准");
    }

    #[test]
    fn outlier_calibration_and_cold_start_do_not_corrupt_inactive_or_weekly_buckets() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.70,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-14T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let now_ts = reset_ts - 86400 * 3;
        // First span started recently -> event happened before first_span_ts, and acc_inactive was not active
        let spans = vec![AccountUsageSpan {
            account_id: "acc_other".into(),
            start_ts: now_ts - 600,
            end_ts: now_ts,
        }];
        let events = vec![GenerationEvent {
            model: "gemini-3.8-flash".into(),
            input_tokens: 100_000,
            output_tokens: 20_000,
            cached_tokens: 0,
            total_tokens: 120_000,
            timestamp_seconds: now_ts - 3600,
        }];
        let prices = vec![ApiPricing {
            model: "gemini-3.8-flash".into(),
            input: 0.75,
            output: 3.75,
            cached: 0.075,
            ..Default::default()
        }];
        // Pre-seed a corrupted $0.70 calibration sample for pro:gemini:weekly
        let mut cal_store = QuotaCapacityCalibrationStore::default();
        cal_store.samples.insert(
            "pro:gemini:weekly".into(),
            vec![CalibrationSample {
                reset_time: "2026-11-01T12:00:00Z".into(),
                total_usd: 0.70,
                usd_per_m_tokens: 1.0,
                recorded_at: now_ts - 1000,
            }],
        );
        let mut cal_dirty = false;
        let mut config = AppConfig::default();
        config.quota_valuation.use_reference_cap = true;

        let mut bv = valuate_bucket_with_cold_share(
            &bucket,
            "Gemini Models",
            "acc_inactive",
            "pro",
            false,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.2,
            0.25,
        );
        apply_reference_cap_pass2(
            &mut bv,
            "pro",
            "gemini",
            "weekly",
            Some(QuotaPool::Gemini),
            true,
            &prices,
            &cal_store,
            &config,
            7.2,
        );

        assert_eq!(bv.used_tokens, 0, "inactive account must not receive pre-span cold_start events");
        assert!(!cal_dirty, "partial/cold-start runs must not record calibration samples");
        assert_eq!(bv.provenance, "estimated_reference");
        assert_eq!(bv.estimated_total_usd, Some(35.0), "corrupted $0.70 calibration sample must be ignored");
    }

    #[test]
    fn free_weekly_quota_groups_do_not_synthesize_fake_5h_bucket() {
        let mut q = crate::models::quota::QuotaData::new();
        q.subscription_tier = Some("Antigravity Starter Quota".into());
        q.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
            display_name: "Gemini Models".into(),
            description: None,
            buckets: vec![QuotaBucket {
                bucket_id: "gemini-weekly".into(),
                window: "weekly".into(),
                remaining_fraction: 1.0,
                remaining_fraction_known: Some(true),
                reset_time: "2026-11-23T12:00:00Z".into(),
                display_name: None,
                description: None,
            }],
        }]);
        q.models.push(crate::models::quota::ModelQuota {
            name: "gemini-3.8-flash".into(),
            percentage: 100,
            percentage_known: Some(true),
            observed_remaining_fraction: Some(1.0),
            primary_quota: None,
            quota_bucket_id: Some("gemini-weekly".into()),
            reset_time: "2026-11-23T12:00:00Z".into(),
            display_name: None,
            supports_images: None,
            supports_thinking: None,
            thinking_budget: None,
            recommended: None,
            max_tokens: None,
            max_output_tokens: None,
            supported_mime_types: None,
        });

        let now_ts = parse_rfc3339_timestamp("2026-11-16T12:00:00Z").unwrap();
        let buckets = get_account_effective_buckets(&q, now_ts);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].0.bucket_id, "gemini-weekly");
    }

    #[test]
    fn shared_ultra_account_strips_external_checkpoint_drops_without_diluting_total() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.50,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-14T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let window_start = reset_ts - 7 * 86400;
        let now_ts = reset_ts - 2 * 86400;

        // 用户不使用智能切号，单账号常驻，full_span_coverage = true
        let spans = vec![AccountUsageSpan {
            account_id: "acc_shared_ultra".into(),
            start_ts: window_start - 3600,
            end_ts: now_ts,
        }];

        // 周期采样点：
        // t1: 100% -> t2: 60%（期间本机 0 请求，合租人消耗了 40%）
        // t2: 60% -> t3: 50%（期间本机产生 $10 消耗，对应 10% 真实本机消耗）
        let t1 = window_start + 3600;
        let t2 = window_start + 86400;
        let t3 = window_start + 2 * 86400;
        let checkpoints = vec![
            CycleCheckpoint::new(t1, 1.0, false),
            CycleCheckpoint::new(t2, 0.60, false),
            CycleCheckpoint::new(t3, 0.50, false),
        ];

        // 本机仅在 [t2, t3] 之间产生 $10.00 消耗 (5M tokens @ $2.0/1M)
        let events = vec![GenerationEvent {
            model: "gemini-4-argon".into(), // 或 gemini-3.1-pro ($2 input)
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            total_tokens: 0,
            timestamp_seconds: t2 + 1800,
        }, GenerationEvent {
            model: "gemini-3.1-pro".into(),
            input_tokens: 5_000_000,
            output_tokens: 0,
            cached_tokens: 0,
            total_tokens: 5_000_000,
            timestamp_seconds: t2 + 1800,
        }];

        let prices = vec![ApiPricing {
            model: "gemini-3.1-pro".into(),
            input: 2.0,
            output: 12.0,
            cached: 0.2,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let config = AppConfig::default();

        let bv = valuate_bucket_with_checkpoints(
            &bucket,
            "Gemini Models",
            "acc_shared_ultra",
            "ultra",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
            1.0,
            &checkpoints,
        );

        assert_eq!(bv.provenance, "observed");
        assert!((bv.used_usd - 10.0).abs() < 1e-6);
        // 剥离合租人的 40% 外部消耗后，按本机 10% 消耗反推总额应为 $10 / 0.10 = $100（而非被稀释的 $20）
        assert!((bv.estimated_total_usd.unwrap() - 100.0).abs() < 1e-6);
        assert!((bv.estimated_remaining_usd.unwrap() - 50.0).abs() < 1e-6);
        assert!(!cal_dirty, "存在外部合租扣减的周期不得写入校准样本库");
    }

    #[test]
    fn shared_ultra_account_without_auto_switch_falls_back_to_reference_cap_when_diluted() {
        let bucket = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.50,
            remaining_fraction_known: Some(true),
            reset_time: "2026-11-14T12:00:00Z".into(),
            display_name: None,
            description: None,
        };
        let reset_ts = parse_rfc3339_timestamp(&bucket.reset_time).unwrap();
        let window_start = reset_ts - 7 * 86400;
        let now_ts = reset_ts - 86400;

        // 用户从不切号，full_span_coverage = true, cold_start_share = 1.0
        let spans = vec![AccountUsageSpan {
            account_id: "acc_shared_ultra".into(),
            start_ts: window_start - 86400,
            end_ts: now_ts,
        }];

        // 本机仅消耗了 $5.00 (2.5M tokens)，但云端与别人合租共消耗了 50% (raw_total_usd = $10.00 << Ultra $175 * 0.5)
        let events = vec![GenerationEvent {
            model: "gemini-3.1-pro".into(),
            input_tokens: 2_500_000,
            output_tokens: 0,
            cached_tokens: 0,
            total_tokens: 2_500_000,
            timestamp_seconds: now_ts - 3600,
        }];

        let prices = vec![ApiPricing {
            model: "gemini-3.1-pro".into(),
            input: 2.0,
            output: 12.0,
            cached: 0.2,
            ..Default::default()
        }];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let config = AppConfig::default();

        let val = valuate_bucket(
            &bucket,
            "Gemini Models",
            "acc_shared_ultra",
            "ultra",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &config,
            7.25,
        );

        // 本机真实消耗 $5.00 / 2.5M 必须原样保留，但总额与剩余必须回退到 Ultra 基准 ($175 / $87.5)，绝不缩水为 $10 / $5
        assert!((val.used_usd - 5.0).abs() < 1e-6);
        assert_eq!(val.used_tokens, 2_500_000);
        assert_eq!(val.provenance, "estimated_reference");
        assert_eq!(val.estimated_total_usd, Some(175.0));
        assert_eq!(val.estimated_remaining_usd, Some(87.5));
        assert!(!cal_dirty);
        assert!(cal_store.samples.is_empty());
    }

    #[test]
    fn slow_sub_half_percent_drift_is_never_swallowed_and_advances_rle_last_ts() {
        let _env_guard = AbvDataDirGuard::new();
        let account_id = "test_acc_slow_drift";
        let reset_time = "2026-11-30T16:00:00Z";
        let base_ts = 1_796_000_000;

        let mut q = crate::models::quota::QuotaData::new();
        q.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
            display_name: "Gemini Models".into(),
            description: None,
            buckets: vec![QuotaBucket {
                bucket_id: "gemini-5h".into(),
                window: "5h".into(),
                remaining_fraction: 1.0,
                remaining_fraction_known: Some(true),
                reset_time: reset_time.into(),
                display_name: None,
                description: None,
            }],
        }]);

        record_quota_cycle_refresh_at(account_id, &q, base_ts);
        // 连续 3 次满额无变化刷新：只应推进首点 last_ts，不膨胀数组
        record_quota_cycle_refresh_at(account_id, &q, base_ts + 300);
        record_quota_cycle_refresh_at(account_id, &q, base_ts + 600);

        // 随后每次仅微跌 0.2% (-0.002 < 旧版 0.005 阈值)，连续 10 次跌至 98.0%
        for step in 1..=10 {
            q.quota_groups.as_mut().unwrap()[0].buckets[0].remaining_fraction = 1.0 - (step as f64) * 0.002;
            record_quota_cycle_refresh_at(account_id, &q, base_ts + 600 + step * 300);
        }

        let store = load_cycle_history();
        let rec = store.buckets.get("test_acc_slow_drift:gemini:5h").unwrap().last().unwrap();
        assert_eq!(rec.checkpoints[0].ts, base_ts);
        assert_eq!(rec.checkpoints[0].effective_last_ts(), base_ts + 600);
        assert_eq!(rec.checkpoints.len(), 11, "每次 0.2% 步长跌落都必须记录，绝不可被吞噬");
        assert!((rec.consumed_fraction - 0.02).abs() < 1e-6);
    }

    #[test]
    fn standard_four_pool_account_folds_carbon_and_argon_events_into_gemini_without_phantom_fifth_pool() {
        let mut q = crate::models::quota::QuotaData::new();
        q.subscription_tier = Some("Google AI Ultra".into());
        q.quota_groups = Some(vec![
            crate::models::quota::QuotaGroup {
                display_name: "Gemini 模型".into(),
                description: None,
                buckets: vec![
                    QuotaBucket {
                        bucket_id: "gemini-weekly".into(),
                        window: "weekly".into(),
                        remaining_fraction: 0.186,
                        remaining_fraction_known: Some(true),
                        reset_time: "2026-12-03T12:00:00Z".into(),
                        display_name: None,
                        description: None,
                    },
                    QuotaBucket {
                        bucket_id: "gemini-5h".into(),
                        window: "5h".into(),
                        remaining_fraction: 0.971,
                        remaining_fraction_known: Some(true),
                        reset_time: "2026-11-30T15:00:00Z".into(),
                        display_name: None,
                        description: None,
                    },
                ],
            },
            crate::models::quota::QuotaGroup {
                display_name: "Claude 和 GPT 模型".into(),
                description: None,
                buckets: vec![
                    QuotaBucket {
                        bucket_id: "3p-weekly".into(),
                        window: "weekly".into(),
                        remaining_fraction: 1.0,
                        remaining_fraction_known: Some(true),
                        reset_time: "2026-12-03T18:00:00Z".into(),
                        display_name: None,
                        description: None,
                    },
                    QuotaBucket {
                        bucket_id: "3p-5h".into(),
                        window: "5h".into(),
                        remaining_fraction: 1.0,
                        remaining_fraction_known: Some(true),
                        reset_time: "2026-11-30T15:00:00Z".into(),
                        display_name: None,
                        description: None,
                    },
                ],
            },
        ]);
        // 即便 models 列表含 gemini-4-argon，标准 4 池下也不得合成第 5 个幽灵池
        q.models.push(crate::models::quota::ModelQuota {
            name: "gemini-4-argon-high".into(),
            percentage: 97,
            percentage_known: Some(true),
            observed_remaining_fraction: Some(0.971),
            primary_quota: None,
            quota_bucket_id: None,
            reset_time: "2026-11-30T15:00:00Z".into(),
            display_name: Some("Gemini 4 Argon".into()),
            supports_images: None,
            supports_thinking: None,
            thinking_budget: None,
            recommended: None,
            max_tokens: None,
            max_output_tokens: None,
            supported_mime_types: None,
        });

        let now_ts = parse_rfc3339_timestamp("2026-11-30T11:00:00Z").unwrap();
        let effective = get_account_effective_buckets(&q, now_ts);
        assert_eq!(effective.len(), 4, "权威 4 池返回时严禁合成第 5 个 Argon 桶");

        // 验证 gemini-4-carbon-high 事件完整计入 gemini-weekly 桶，且结合独享校准精确拆出 本机 29% / 他人 52.4%
        let reset_ts = parse_rfc3339_timestamp("2026-12-03T12:00:00Z").unwrap();
        let win_start = reset_ts - 7 * 86400;
        let spans = vec![AccountUsageSpan {
            account_id: "acc_4pool".into(),
            start_ts: win_start - 3600,
            end_ts: now_ts,
        }];
        let prices = vec![ApiPricing {
            model: "gemini-4-carbon".into(),
            input: 2.0,
            output: 10.0,
            cached: 0.2,
            ..Default::default()
        }];
        // 本机用 gemini-4-carbon-high 消耗 58.0u (29M input @ $2/M)
        let t1 = win_start + 3600;
        let t2 = win_start + 7200;
        let t3 = win_start + 14400;
        let events = vec![
            GenerationEvent {
                model: "gemini-4-carbon-high".into(),
                input_tokens: 10_000_000, // 20.0u -> solo 跌 10.0% => 100%池 = 200.0u
                output_tokens: 0,
                cached_tokens: 0,
                total_tokens: 10_000_000,
                timestamp_seconds: t1 + 60,
            },
            GenerationEvent {
                model: "gemini-4-carbon-high".into(),
                input_tokens: 19_000_000, // 38.0u (与家人并发混合区间跌 71.4%)
                output_tokens: 0,
                cached_tokens: 0,
                total_tokens: 19_000_000,
                timestamp_seconds: t2 + 60,
            },
        ];
        let checkpoints = vec![
            CycleCheckpoint::new(t1, 1.0, true),
            CycleCheckpoint::new(t2, 0.900, true),  // 独享校准段：20u 对应 10% => 100% 池 = 200u
            CycleCheckpoint::new(t3, 0.186, false), // 混合段：跌至 18.6%（总已用 81.4%）
        ];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let mut meter = SharedQuotaMeterStore::default();
        let mut meter_dirty = false;
        let config = AppConfig::default();

        let bv = valuate_bucket_full(
            &effective[0].0,
            "Gemini 模型",
            "acc_4pool",
            "ultra",
            true,
            None,
            None,
            now_ts,
            &spans,
            &events,
            &prices,
            &mut cal_store,
            &mut cal_dirty,
            &mut meter,
            &mut meter_dirty,
            &config,
            7.25,
            1.0,
            &checkpoints,
            false,
            false,
            None,
            false,
        );

        assert!(meter_dirty);
        assert!((bv.used_usd - 58.0).abs() < 1e-6);
        let attr = bv.attribution.expect("必须输出共享池拆分详情");
        assert_eq!(attr.state, "converged");
        assert!((attr.estimated_pool_capacity_u.unwrap() - 200.0).abs() < 0.5);
        assert!((attr.local_used_fraction.unwrap() - 0.29).abs() < 0.005);
        assert!((attr.external_used_fraction.unwrap() - 0.524).abs() < 0.005);
        assert!((attr.local_share_of_used.unwrap() - (0.29 / 0.814)).abs() < 0.01);
        assert_eq!(attr.request_count, 2);
    }

    #[test]
    fn two_solo_pro_accounts_average_same_tier_weekly_and_share_5h_capacity() {
        let now_ts = parse_rfc3339_timestamp("2026-11-30T14:00:00Z").unwrap();
        let reset_w = "2026-12-03T15:00:00Z";
        let reset_5h = "2026-11-30T16:00:00Z";
        let win_start_w = parse_rfc3339_timestamp(reset_w).unwrap() - 7 * 86400;
        let win_start_5h = parse_rfc3339_timestamp(reset_5h).unwrap() - 5 * 3600;

        let spans = vec![
            AccountUsageSpan {
                account_id: "pro_a".into(),
                start_ts: win_start_w,
                end_ts: win_start_5h + 3600,
            },
            AccountUsageSpan {
                account_id: "pro_b".into(),
                start_ts: win_start_5h + 3601,
                end_ts: now_ts,
            },
        ];
        let prices = vec![ApiPricing {
            model: "gemini-4-carbon".into(),
            input: 2.0,
            output: 10.0,
            cached: 0.2,
            ..Default::default()
        }];
        let events = vec![
            // pro_a: $9.60 (4.8M input @ $2/M) in 5h & weekly
            GenerationEvent {
                model: "gemini-4-carbon-high".into(),
                input_tokens: 4_800_000,
                output_tokens: 0,
                cached_tokens: 0,
                total_tokens: 4_800_000,
                timestamp_seconds: win_start_5h + 1800,
            },
            // pro_b: $11.23 (5.615M input @ $2/M) in weekly
            GenerationEvent {
                model: "gemini-4-carbon-high".into(),
                input_tokens: 5_615_000,
                output_tokens: 0,
                cached_tokens: 0,
                total_tokens: 5_615_000,
                timestamp_seconds: win_start_5h + 5400,
            },
        ];

        // 模拟 pro_b 中途才开始记录快照 (92.9% -> 86.8%)，个人独享 Pro 绝不可把前置 7.1% 误判为“他人”
        let pro_b_checkpoints = vec![
            CycleCheckpoint::new(win_start_5h + 4000, 0.929, false),
            CycleCheckpoint::new(win_start_5h + 7200, 0.868, false),
        ];

        let mut cal_store = QuotaCapacityCalibrationStore::default();
        let mut cal_dirty = false;
        let mut meter = SharedQuotaMeterStore::default();
        let mut meter_dirty = false;
        let config = AppConfig::default();

        let b_a_w = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.775,
            remaining_fraction_known: Some(true),
            reset_time: reset_w.into(),
            display_name: None,
            description: None,
        };
        let b_a_5h = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 0.16,
            remaining_fraction_known: Some(true),
            reset_time: reset_5h.into(),
            display_name: None,
            description: None,
        };
        let b_b_w = QuotaBucket {
            bucket_id: "gemini-weekly".into(),
            window: "weekly".into(),
            remaining_fraction: 0.868,
            remaining_fraction_known: Some(true),
            reset_time: reset_w.into(),
            display_name: None,
            description: None,
        };
        let b_b_5h = QuotaBucket {
            bucket_id: "gemini-5h".into(),
            window: "5h".into(),
            remaining_fraction: 1.0,
            remaining_fraction_known: Some(true),
            reset_time: reset_5h.into(),
            display_name: None,
            description: None,
        };

        let mut raw = vec![
            RawBucketCalc {
                account_idx: 0,
                tier_key: "pro".into(),
                pool_key: "gemini".into(),
                window_key: "weekly".into(),
                normalized_window: "weekly".into(),
                pool_opt: Some(QuotaPool::Gemini),
                fraction_known: true,
                effective_is_shared: false,
                valuation: valuate_bucket_full(
                    &b_a_w, "Gemini", "pro_a", "pro", false, None, None, now_ts, &spans, &events,
                    &prices, &mut cal_store, &mut cal_dirty, &mut meter, &mut meter_dirty, &config,
                    7.25, 1.0, &[], false, false, None, false,
                ),
            },
            RawBucketCalc {
                account_idx: 0,
                tier_key: "pro".into(),
                pool_key: "gemini".into(),
                window_key: "5h".into(),
                normalized_window: "5h".into(),
                pool_opt: Some(QuotaPool::Gemini),
                fraction_known: true,
                effective_is_shared: false,
                valuation: valuate_bucket_full(
                    &b_a_5h, "Gemini", "pro_a", "pro", false, None, None, now_ts, &spans, &events,
                    &prices, &mut cal_store, &mut cal_dirty, &mut meter, &mut meter_dirty, &config,
                    7.25, 1.0, &[], false, false, Some(0.775), false,
                ),
            },
            RawBucketCalc {
                account_idx: 1,
                tier_key: "pro".into(),
                pool_key: "gemini".into(),
                window_key: "weekly".into(),
                normalized_window: "weekly".into(),
                pool_opt: Some(QuotaPool::Gemini),
                fraction_known: true,
                effective_is_shared: false,
                valuation: valuate_bucket_full(
                    &b_b_w, "Gemini", "pro_b", "pro", true, None, None, now_ts, &spans, &events,
                    &prices, &mut cal_store, &mut cal_dirty, &mut meter, &mut meter_dirty, &config,
                    7.25, 1.0, &pro_b_checkpoints, false, false, None, false,
                ),
            },
            RawBucketCalc {
                account_idx: 1,
                tier_key: "pro".into(),
                pool_key: "gemini".into(),
                window_key: "5h".into(),
                normalized_window: "5h".into(),
                pool_opt: Some(QuotaPool::Gemini),
                fraction_known: true,
                effective_is_shared: false,
                valuation: valuate_bucket_full(
                    &b_b_5h, "Gemini", "pro_b", "pro", true, None, None, now_ts, &spans, &events,
                    &prices, &mut cal_store, &mut cal_dirty, &mut meter, &mut meter_dirty, &config,
                    7.25, 1.0, &[], false, false, Some(0.868), false,
                ),
            },
        ];

        unify_same_tier_solo_capacities(&mut raw, &config, &prices, 7.25);

        // 1. 两个 Pro 账号的周池总上限完全统一，且 86.8% 剩余 > 77.5% 剩余
        let cap_a = raw[0].valuation.estimated_total_usd.unwrap();
        let cap_b = raw[2].valuation.estimated_total_usd.unwrap();
        assert!((cap_a - cap_b).abs() < 1e-6);
        assert!(raw[2].valuation.estimated_remaining_usd.unwrap() > raw[0].valuation.estimated_remaining_usd.unwrap());

        // 2. Pro B 绝无假阳性“他人 7.1%”
        let attr_b = raw[2].valuation.attribution.as_ref().unwrap();
        assert!(!attr_b.is_shared_pool);
        assert_eq!(attr_b.external_used_fraction, Some(0.0));
        assert!((attr_b.local_used_fraction.unwrap() - 0.132).abs() < 1e-6);

        // 3. Pro A 实测出的 $11.43 5h 容量不被 $5*1.5 截断，且同步赋予满额未用的 Pro B 5h 池
        let cap_5h_a = raw[1].valuation.estimated_total_usd.unwrap();
        let cap_5h_b = raw[3].valuation.estimated_total_usd.unwrap();
        assert!((cap_5h_a - (9.60 / 0.84)).abs() < 0.05);
        assert!((cap_5h_b - cap_5h_a).abs() < 1e-6);
        assert_eq!(raw[3].valuation.provenance, "calibrated");
    }

    #[test]
    fn shared_family_pool_fingerprint_matches_synchronized_accounts_and_rejects_independent_ones() {
        let make_q = |gem_w: f64, gem_5h: f64, reset_w: &str| {
            let mut q = crate::models::quota::QuotaData::new();
            q.last_updated = 1_796_000_000;
            q.quota_groups = Some(vec![crate::models::quota::QuotaGroup {
                display_name: "Gemini".into(),
                description: None,
                buckets: vec![
                    QuotaBucket {
                        bucket_id: "gemini-weekly".into(),
                        window: "weekly".into(),
                        remaining_fraction: gem_w,
                        remaining_fraction_known: Some(true),
                        reset_time: reset_w.into(),
                        display_name: None,
                        description: None,
                    },
                    QuotaBucket {
                        bucket_id: "gemini-5h".into(),
                        window: "5h".into(),
                        remaining_fraction: gem_5h,
                        remaining_fraction_known: Some(true),
                        reset_time: "2026-11-30T15:00:00Z".into(),
                        display_name: None,
                        description: None,
                    },
                ],
            }]);
            q
        };

        let member_a = make_q(0.642, 0.971, "2026-12-03T14:00:00Z");
        let member_b = make_q(0.642, 0.971, "2026-12-03T14:00:02Z");
        let solo_c = make_q(0.880, 0.971, "2026-12-05T08:00:00Z");

        assert!(accounts_share_live_quota_pool(&member_a, &member_b));
        assert!(!accounts_share_live_quota_pool(&member_a, &solo_c));
    }
}
