use chrono::{NaiveDate, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
const GEMINI_PRICING_URL: &str = "https://aistudio.google.com/docs/pricing.md.txt";
const AGENT_PLATFORM_PRICING_URL: &str =
    "https://platform.claude.com/docs/en/about-claude/pricing.md";
const EXCHANGE_RATE_API_URL: &str = "https://open.er-api.com/v6/latest/USD";
const CACHE_TTL_SECONDS: i64 = 24 * 60 * 60;
const PARSER_REVISION: u32 = 7;
const DEFAULT_USD_TO_CNY: f64 = 7.25;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeRateSnapshot {
    pub rate: f64,
    pub fetched_at: i64,
    pub stale: bool,
    pub source: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ApiPricing {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub input: f64,
    pub output: f64,
    pub cached: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelsDevSyncConfig {
    #[serde(default = "default_true")]
    pub auto_sync_enabled: bool,
    #[serde(default = "default_true")]
    pub include_common_models: bool,
    #[serde(default)]
    pub selected_models: Vec<String>,
    #[serde(default)]
    pub deleted_models: Vec<String>,
}

impl Default for ModelsDevSyncConfig {
    fn default() -> Self {
        Self {
            auto_sync_enabled: true,
            include_common_models: true,
            selected_models: Vec::new(),
            deleted_models: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiPricingSnapshot {
    #[serde(default)]
    pub parser_revision: u32,
    pub prices: Vec<ApiPricing>,
    pub fetched_at: i64,
    pub stale: bool,
    pub source: String,
    pub warning: Option<String>,
    #[serde(default)]
    pub sync_config: ModelsDevSyncConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelsDevCatalogItem {
    pub model: String,
    pub display_name: String,
    pub provider: String,
    pub input: f64,
    pub output: f64,
    pub cached: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevProvider {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    models: BTreeMap<String, ModelsDevModel>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevModel {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    cost: Option<ModelsDevCost>,
}

#[derive(Debug, Deserialize)]
struct ModelsDevCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
    #[serde(default)]
    cache_read: Option<f64>,
    #[serde(default)]
    cache_write: Option<f64>,
}

fn canonical_dedup_key(model: &str) -> String {
    let (exact, base) = super::menu_bar_usage::pricing_keys(model);
    base.unwrap_or(exact)
}

fn validate_entry(entry: &ApiPricing) -> Result<ApiPricing, String> {
    let model = entry.model.trim().to_string();
    if model.is_empty() {
        return Err("invalid_model_id".to_string());
    }
    for rate in [entry.input, entry.output, entry.cached] {
        if !rate.is_finite() || rate < 0.0 {
            return Err("invalid_model_rate".to_string());
        }
    }
    if let Some(cw) = entry.cache_write {
        if !cw.is_finite() || cw < 0.0 {
            return Err("invalid_model_rate".to_string());
        }
    }
    let display_name = entry
        .display_name
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(default_display_name(&model)));
    Ok(ApiPricing {
        model,
        display_name,
        input: entry.input,
        output: entry.output,
        cached: entry.cached,
        cache_write: entry.cache_write.filter(|v| *v > 0.0),
        custom: entry.custom,
    })
}

fn default_display_name(model: &str) -> String {
    match model.to_ascii_lowercase().as_str() {
        "gemini-4-argon" => "Gemini 4 Argon".to_string(),
        "gemini-4-hydrogen" => "Gemini 4 Hydrogen".to_string(),
        "gemini-4-carbon" => "Gemini 4 Carbon".to_string(),
        "gemini-4-neon" => "Gemini 4 Neon".to_string(),
        "gemini-3.8-flash" => "Gemini 3.8 Flash".to_string(),
        "gemini-3.7-flash" => "Gemini 3.7 Flash".to_string(),
        "gemini-3.6-flash" => "Gemini 3.6 Flash".to_string(),
        "gemini-3.5-flash" => "Gemini 3.5 Flash".to_string(),
        "gemini-3.5-flash-lite" => "Gemini 3.5 Flash Lite".to_string(),
        "gemini-3.1-pro" => "Gemini 3.1 Pro".to_string(),
        "gemini-3.1-flash-lite" => "Gemini 3.1 Flash Lite".to_string(),
        "gemini-3.1-flash-image" => "Gemini 3.1 Flash Image".to_string(),
        "gemini-3-flash" => "Gemini 3 Flash".to_string(),
        "gemini-3-pro-image" => "Gemini 3 Pro Image".to_string(),
        "gemini-2.5-pro" => "Gemini 2.5 Pro".to_string(),
        "gemini-2.5-flash" => "Gemini 2.5 Flash".to_string(),
        "gemini-2.5-flash-lite" => "Gemini 2.5 Flash Lite".to_string(),
        "claude-opus-5-5" => "Claude Opus 5.5".to_string(),
        "claude-sonnet-5-5" => "Claude Sonnet 5.5".to_string(),
        "claude-opus-5" => "Claude Opus 5".to_string(),
        "claude-sonnet-5" => "Claude Sonnet 5".to_string(),
        "claude-haiku-5-5" => "Claude Haiku 5.5".to_string(),
        "claude-fable-5-1" => "Claude Fable 5.1".to_string(),
        "claude-fable-5" => "Claude Fable 5".to_string(),
        "claude-opus-4-8" => "Claude Opus 4.8".to_string(),
        "claude-opus-4-7" => "Claude Opus 4.7".to_string(),
        "claude-opus-4-6" => "Claude Opus 4.6".to_string(),
        "claude-sonnet-4-6" => "Claude Sonnet 4.6".to_string(),
        "claude-opus-4-5" => "Claude Opus 4.5".to_string(),
        "claude-sonnet-4-5" => "Claude Sonnet 4.5".to_string(),
        "claude-haiku-4-5" => "Claude Haiku 4.5".to_string(),
        "gpt-oss-120b" => "GPT-OSS 120B".to_string(),
        _ => model.to_string(),
    }
}

/// Fetch or return cached pricing metadata. No account, prompt, or conversation data is sent.
pub async fn get_api_pricing() -> Result<ApiPricingSnapshot, String> {
    let now = Utc::now().timestamp();
    let today = Utc::now().date_naive();
    if let Some(mut cached) = read_cache() {
        let is_fresh = cached.parser_revision == PARSER_REVISION
            && now.saturating_sub(cached.fetched_at) < CACHE_TTL_SECONDS
            && !cached.prices.is_empty();
        if is_fresh || !cached.sync_config.auto_sync_enabled {
            cached.stale = !is_fresh;
            cached.warning = None;
            supplement_prices(&mut cached, today);
            return Ok(cached);
        }
    }
    sync_api_pricing().await
}

/// Force an immediate online sync from models.dev (with Google/Anthropic fallback),
/// while preserving custom user entries and deleted model exclusions.
pub async fn sync_api_pricing() -> Result<ApiPricingSnapshot, String> {
    let now = Utc::now().timestamp();
    let today = Utc::now().date_naive();
    let existing = read_cache();
    let sync_config = existing
        .as_ref()
        .map(|s| s.sync_config.clone())
        .unwrap_or_default();
    let custom_entries: Vec<ApiPricing> = existing
        .as_ref()
        .map(|s| {
            s.prices
                .iter()
                .filter(|p| p.custom == Some(true))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let client = crate::utils::proxy::configure_reqwest(reqwest::Client::builder())?
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("agy-switch local usage dashboard")
        .build()
        .map_err(|error| error.to_string())?;

    let mut prices = Vec::new();
    let mut warnings = Vec::new();
    let mut synced_models_dev = false;

    match fetch_page(&client, MODELS_DEV_API_URL).await {
        Ok(json_text) => {
            let parsed = parse_models_dev_common_prices(
                &json_text,
                sync_config.include_common_models,
                &sync_config.selected_models,
            );
            if !parsed.is_empty() {
                synced_models_dev = true;
                prices.extend(parsed);
            }
        }
        Err(error) => warnings.push(format!("models.dev: {}", error)),
    }

    if !synced_models_dev {
        let (gemini_result, agent_platform_result) = tokio::join!(
            fetch_page(&client, GEMINI_PRICING_URL),
            fetch_page(&client, AGENT_PLATFORM_PRICING_URL),
        );
        match gemini_result {
            Ok(html) => {
                let parsed = parse_gemini_prices(&html, today);
                if parsed.is_empty() {
                    warnings.push("Gemini 价格页：未解析到任何模型价格".to_string());
                }
                prices.extend(parsed);
            }
            Err(error) => warnings.push(format!("Gemini 价格页：{}", error)),
        }
        match agent_platform_result {
            Ok(html) => {
                let parsed = parse_agent_platform_prices(&html, today);
                if parsed.is_empty() {
                    warnings.push("Claude 价格页：未解析到任何模型价格".to_string());
                }
                prices.extend(parsed);
            }
            Err(error) => warnings.push(format!("Claude 价格页：{}", error)),
        }
    }

    if !prices.is_empty() {
        let mut snapshot = ApiPricingSnapshot {
            parser_revision: PARSER_REVISION,
            prices,
            fetched_at: now,
            stale: false,
            source: "models.dev / Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".to_string(),
            warning: (!warnings.is_empty()).then(|| warnings.join("；")),
            sync_config,
        };
        for custom in custom_entries {
            upsert_into_vec(&mut snapshot.prices, custom);
        }
        supplement_prices(&mut snapshot, today);
        write_cache(&snapshot);
        super::menu_bar_usage::warm();
        return Ok(snapshot);
    }

    if let Some(mut cached) = existing {
        cached.stale = true;
        cached.warning = Some(if warnings.is_empty() {
            "在线价格源暂时没有解析到可用价格，继续使用本地缓存".to_string()
        } else {
            format!("{}；继续使用本地缓存", warnings.join("；"))
        });
        supplement_prices(&mut cached, today);
        write_cache(&cached);
        return Ok(cached);
    }

    let mut fallback = ApiPricingSnapshot {
        parser_revision: PARSER_REVISION,
        prices: Vec::new(),
        fetched_at: now,
        stale: true,
        source: "Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".to_string(),
        warning: Some(if warnings.is_empty() {
            "在线价格源暂时不可用，已加载内置基准定价".to_string()
        } else {
            warnings.join("；")
        }),
        sync_config,
    };
    supplement_prices(&mut fallback, today);
    write_cache(&fallback);
    Ok(fallback)
}

pub fn set_api_pricing_sync_config(
    auto_sync_enabled: bool,
    include_common_models: Option<bool>,
) -> Result<ApiPricingSnapshot, String> {
    let today = Utc::now().date_naive();
    let mut snapshot = current_or_default_snapshot(today);
    snapshot.sync_config.auto_sync_enabled = auto_sync_enabled;
    if let Some(include_common) = include_common_models {
        snapshot.sync_config.include_common_models = include_common;
    }
    supplement_prices(&mut snapshot, today);
    write_cache(&snapshot);
    super::menu_bar_usage::warm();
    Ok(snapshot)
}

pub fn upsert_model_pricing(entry: ApiPricing) -> Result<ApiPricingSnapshot, String> {
    let mut validated = validate_entry(&entry)?;
    validated.custom = Some(true);
    let today = Utc::now().date_naive();
    let mut snapshot = current_or_default_snapshot(today);
    let key = canonical_dedup_key(&validated.model);
    snapshot
        .sync_config
        .deleted_models
        .retain(|deleted| canonical_dedup_key(deleted) != key && !deleted.eq_ignore_ascii_case(&validated.model));
    upsert_into_vec(&mut snapshot.prices, validated);
    supplement_prices(&mut snapshot, today);
    write_cache(&snapshot);
    super::menu_bar_usage::warm();
    Ok(snapshot)
}

pub fn delete_model_pricing(model: String) -> Result<ApiPricingSnapshot, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err("invalid_model_id".to_string());
    }
    let today = Utc::now().date_naive();
    let mut snapshot = current_or_default_snapshot(today);
    let key = canonical_dedup_key(trimmed);
    snapshot
        .prices
        .retain(|p| !p.model.eq_ignore_ascii_case(trimmed) && canonical_dedup_key(&p.model) != key);
    if !snapshot
        .sync_config
        .deleted_models
        .iter()
        .any(|d| canonical_dedup_key(d) == key)
    {
        snapshot.sync_config.deleted_models.push(trimmed.to_string());
    }
    snapshot
        .sync_config
        .selected_models
        .retain(|s| canonical_dedup_key(s) != key);
    sort_prices(&mut snapshot.prices);
    write_cache(&snapshot);
    super::menu_bar_usage::warm();
    Ok(snapshot)
}

pub fn import_models_dev_pricing(models: Vec<ApiPricing>) -> Result<ApiPricingSnapshot, String> {
    let today = Utc::now().date_naive();
    let mut snapshot = current_or_default_snapshot(today);
    for raw in models {
        let mut validated = validate_entry(&raw)?;
        validated.custom = Some(true);
        let key = canonical_dedup_key(&validated.model);
        snapshot
            .sync_config
            .deleted_models
            .retain(|deleted| canonical_dedup_key(deleted) != key);
        if !snapshot
            .sync_config
            .selected_models
            .iter()
            .any(|s| canonical_dedup_key(s) == key)
        {
            snapshot
                .sync_config
                .selected_models
                .push(validated.model.clone());
        }
        upsert_into_vec(&mut snapshot.prices, validated);
    }
    supplement_prices(&mut snapshot, today);
    write_cache(&snapshot);
    super::menu_bar_usage::warm();
    Ok(snapshot)
}

pub fn reset_api_pricing() -> Result<ApiPricingSnapshot, String> {
    let today = Utc::now().date_naive();
    let now = Utc::now().timestamp();
    let auto_sync_enabled = read_cache()
        .map(|s| s.sync_config.auto_sync_enabled)
        .unwrap_or(true);
    let mut snapshot = ApiPricingSnapshot {
        parser_revision: PARSER_REVISION,
        prices: Vec::new(),
        fetched_at: now,
        stale: false,
        source: "Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".to_string(),
        warning: None,
        sync_config: ModelsDevSyncConfig {
            auto_sync_enabled,
            include_common_models: true,
            selected_models: Vec::new(),
            deleted_models: Vec::new(),
        },
    };
    supplement_prices(&mut snapshot, today);
    write_cache(&snapshot);
    super::menu_bar_usage::warm();
    Ok(snapshot)
}

pub async fn get_models_dev_catalog() -> Result<Vec<ModelsDevCatalogItem>, String> {
    let today = Utc::now().date_naive();
    let client = crate::utils::proxy::configure_reqwest(reqwest::Client::builder())?
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("agy-switch local usage dashboard")
        .build()
        .map_err(|error| error.to_string())?;

    if let Ok(json_text) = fetch_page(&client, MODELS_DEV_API_URL).await {
        let catalog = parse_models_dev_catalog(&json_text);
        if !catalog.is_empty() {
            return Ok(catalog);
        }
    }

    Ok(default_baseline_prices(today)
        .into_iter()
        .map(|p| {
            let provider = if p.model.starts_with("claude") {
                "Anthropic"
            } else if p.model.starts_with("gemini") {
                "Google"
            } else {
                "OpenAI"
            };
            ModelsDevCatalogItem {
                display_name: p.display_name.unwrap_or_else(|| default_display_name(&p.model)),
                model: p.model,
                provider: provider.to_string(),
                input: p.input,
                output: p.output,
                cached: p.cached,
                cache_write: p.cache_write,
            }
        })
        .collect())
}

fn current_or_default_snapshot(today: NaiveDate) -> ApiPricingSnapshot {
    if let Some(mut cached) = read_cache() {
        supplement_prices(&mut cached, today);
        return cached;
    }
    let mut snapshot = ApiPricingSnapshot {
        parser_revision: PARSER_REVISION,
        prices: Vec::new(),
        fetched_at: Utc::now().timestamp(),
        stale: false,
        source: "Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".to_string(),
        warning: None,
        sync_config: ModelsDevSyncConfig::default(),
    };
    supplement_prices(&mut snapshot, today);
    snapshot
}

fn upsert_into_vec(prices: &mut Vec<ApiPricing>, entry: ApiPricing) {
    let target_key = canonical_dedup_key(&entry.model);
    prices.retain(|existing| {
        !existing.model.eq_ignore_ascii_case(&entry.model)
            && canonical_dedup_key(&existing.model) != target_key
    });
    prices.push(entry);
}

async fn fetch_page(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status));
    }
    response.text().await.map_err(|error| error.to_string())
}

fn cache_path() -> Option<PathBuf> {
    let root = std::env::var_os("ABV_DATA_DIR")
        .filter(|path| !path.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".antigravity_tools")))?;
    Some(root.join("api_pricing.json"))
}

fn exchange_rate_cache_path() -> Option<PathBuf> {
    let root = std::env::var_os("ABV_DATA_DIR")
        .filter(|path| !path.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".antigravity_tools")))?;
    Some(root.join("exchange_rate.json"))
}

fn read_exchange_rate_cache() -> Option<ExchangeRateSnapshot> {
    let path = exchange_rate_cache_path()?;
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_exchange_rate_cache(snapshot: &ExchangeRateSnapshot) {
    let Some(path) = exchange_rate_cache_path() else { return; };
    let Some(parent) = path.parent() else { return; };
    if fs::create_dir_all(parent).is_err() { return; }
    if let Ok(bytes) = serde_json::to_vec_pretty(snapshot) {
        let _ = fs::write(path, bytes);
    }
}

/// 获取 USD -> CNY 汇率。支持 24 小时本地缓存与优雅回退，绝不阻塞应用运行。
pub async fn get_exchange_rate(config_rate: Option<f64>, auto_fetch: bool) -> ExchangeRateSnapshot {
    let fallback_rate = config_rate
        .filter(|r| r.is_finite() && (3.0..=20.0).contains(r))
        .unwrap_or(DEFAULT_USD_TO_CNY);
    let now = Utc::now().timestamp();

    if !auto_fetch {
        return ExchangeRateSnapshot {
            rate: fallback_rate,
            fetched_at: now,
            stale: false,
            source: "用户固定汇率配置".to_string(),
            warning: None,
        };
    }

    if let Some(mut cached) = read_exchange_rate_cache() {
        if now.saturating_sub(cached.fetched_at) < CACHE_TTL_SECONDS && (3.0..=20.0).contains(&cached.rate) {
            cached.stale = false;
            cached.warning = None;
            return cached;
        }
    }

    let client = match crate::utils::proxy::configure_reqwest(reqwest::Client::builder()) {
        Ok(builder) => builder
            .timeout(std::time::Duration::from_secs(8))
            .user_agent("agy-switch exchange rate fetcher")
            .build()
            .map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };

    let fetch_res = match client {
        Ok(cli) => fetch_open_exchange_rate(&cli).await,
        Err(e) => Err(e),
    };

    match fetch_res {
        Ok(parsed_rate) if (3.0..=20.0).contains(&parsed_rate) => {
            let snapshot = ExchangeRateSnapshot {
                rate: parsed_rate,
                fetched_at: now,
                stale: false,
                source: "open.er-api.com 实时汇率".to_string(),
                warning: None,
            };
            write_exchange_rate_cache(&snapshot);
            snapshot
        }
        Err(err) => {
            if let Some(mut cached) = read_exchange_rate_cache() {
                if (3.0..=20.0).contains(&cached.rate) {
                    cached.stale = true;
                    cached.warning = Some(format!("获取最新汇率失败（{}），使用本地缓存汇率", err));
                    return cached;
                }
            }
            ExchangeRateSnapshot {
                rate: fallback_rate,
                fetched_at: now,
                stale: true,
                source: "配置默认汇率兜底".to_string(),
                warning: Some(format!("汇率接口不可用（{}），使用配置兜底", err)),
            }
        }
        _ => {
            if let Some(mut cached) = read_exchange_rate_cache() {
                if (3.0..=20.0).contains(&cached.rate) {
                    cached.stale = true;
                    cached.warning = Some("最新汇率数值超出正常范围，使用本地缓存汇率".to_string());
                    return cached;
                }
            }
            ExchangeRateSnapshot {
                rate: fallback_rate,
                fetched_at: now,
                stale: true,
                source: "配置默认汇率兜底".to_string(),
                warning: Some("最新汇率数值异常，使用配置兜底".to_string()),
            }
        }
    }
}

async fn fetch_open_exchange_rate(client: &reqwest::Client) -> Result<f64, String> {
    let response = client
        .get(EXCHANGE_RATE_API_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    parse_exchange_rate_json(&body)
}

pub fn parse_exchange_rate_json(json_str: &str) -> Result<f64, String> {
    let val: serde_json::Value = serde_json::from_str(json_str).map_err(|e| e.to_string())?;
    let cny = val.get("rates").and_then(|r| r.get("CNY")).and_then(|v| v.as_f64())
        .ok_or_else(|| "rates.CNY not found in response".to_string())?;
    Ok(cny)
}

pub fn builtin_fallback_prices() -> Vec<ApiPricing> {
    default_baseline_prices(Utc::now().date_naive())
}

pub fn cached_pricing() -> Option<ApiPricingSnapshot> {
    if let Some(mut snapshot) = read_cache() {
        snapshot.stale = snapshot.parser_revision != PARSER_REVISION
            || (snapshot.sync_config.auto_sync_enabled
                && Utc::now().timestamp().saturating_sub(snapshot.fetched_at) >= CACHE_TTL_SECONDS);
        supplement_prices(&mut snapshot, Utc::now().date_naive());
        return Some(snapshot);
    }
    let today = Utc::now().date_naive();
    let mut fallback = ApiPricingSnapshot {
        parser_revision: PARSER_REVISION,
        prices: Vec::new(),
        fetched_at: Utc::now().timestamp(),
        stale: true,
        source: "Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".to_string(),
        warning: None,
        sync_config: ModelsDevSyncConfig::default(),
    };
    supplement_prices(&mut fallback, today);
    Some(fallback)
}

fn read_cache() -> Option<ApiPricingSnapshot> {
    let path = cache_path()?;
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_cache(snapshot: &ApiPricingSnapshot) {
    let Some(path) = cache_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(snapshot) {
        let _ = fs::write(path, bytes);
    }
}

fn normalize_models_dev_id(provider: &str, raw_id: &str) -> Option<String> {
    let id = raw_id.trim();
    if id.is_empty() {
        return None;
    }
    let lower = id.to_ascii_lowercase();
    if provider == "google" {
        if lower.contains("embedding")
            || lower.contains("tts")
            || lower.contains("live")
            || lower.contains("lyria")
            || lower.contains("gemma")
            || lower.contains("computer-use")
            || lower.contains("deep-research")
            || lower.contains("customtools")
            || lower.ends_with("-latest")
        {
            return None;
        }
        if let Some(stripped) = lower.strip_suffix("-preview") {
            return Some(stripped.to_string());
        }
        return Some(lower);
    }
    if provider == "openai" {
        if lower.contains("embedding")
            || lower.contains("realtime")
            || lower.contains("audio")
            || lower.contains("tts")
            || lower.contains("transcribe")
            || lower.contains("moderation")
        {
            return None;
        }
    }
    Some(id.strip_prefix("openai/").unwrap_or(id).to_string())
}

fn parse_models_dev_common_prices(
    json_text: &str,
    include_common_models: bool,
    selected_models: &[String],
) -> Vec<ApiPricing> {
    let Ok(providers) = serde_json::from_str::<BTreeMap<String, ModelsDevProvider>>(json_text) else {
        return Vec::new();
    };
    let selected_set: BTreeSet<String> = selected_models
        .iter()
        .map(|s| canonical_dedup_key(s))
        .collect();
    let priority_providers = [
        "anthropic",
        "google",
        "openai",
        "deepseek",
        "xai",
        "moonshotai",
        "zhipuai",
        "minimax",
    ];

    let mut by_key: BTreeMap<String, ApiPricing> = BTreeMap::new();

    for provider_id in priority_providers {
        let Some(provider) = providers.get(provider_id) else {
            continue;
        };
        let is_core_provider = matches!(provider_id, "anthropic" | "google" | "openai");
        for (raw_key, model_info) in &provider.models {
            let Some(cost) = &model_info.cost else {
                continue;
            };
            let input = cost.input.unwrap_or(0.0);
            let output = cost.output.unwrap_or(0.0);
            if !input.is_finite() || !output.is_finite() || (input <= 0.0 && output <= 0.0) {
                continue;
            }
            let raw_id = model_info.id.as_deref().unwrap_or(raw_key);
            let Some(normalized_id) = normalize_models_dev_id(provider_id, raw_id) else {
                continue;
            };
            let dedup_key = canonical_dedup_key(&normalized_id);
            let explicitly_selected = selected_set.contains(&dedup_key);
            if !explicitly_selected && !(include_common_models && is_core_provider) {
                continue;
            }
            let display_name = model_info
                .name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| default_display_name(&normalized_id));
            let entry = ApiPricing {
                model: normalized_id,
                display_name: Some(display_name),
                input,
                output,
                cached: cost.cache_read.unwrap_or(0.0).max(0.0),
                cache_write: cost.cache_write.filter(|v| v.is_finite() && *v > 0.0),
                custom: None,
            };
            by_key.entry(dedup_key).or_insert(entry);
        }
    }

    by_key.into_values().collect()
}

pub fn parse_models_dev_catalog(json_text: &str) -> Vec<ModelsDevCatalogItem> {
    let Ok(providers) = serde_json::from_str::<BTreeMap<String, ModelsDevProvider>>(json_text) else {
        return Vec::new();
    };
    let priority_order = [
        "anthropic",
        "google",
        "openai",
        "deepseek",
        "xai",
        "moonshotai",
        "zhipuai",
        "alibaba",
        "minimax",
        "mistral",
    ];

    let mut seen_keys = BTreeSet::new();
    let mut items = Vec::new();

    for provider_id in priority_order {
        let Some(provider) = providers.get(provider_id) else {
            continue;
        };
        let provider_label = provider
            .name
            .as_deref()
            .unwrap_or(provider_id)
            .to_string();
        for (raw_key, model_info) in &provider.models {
            let Some(cost) = &model_info.cost else {
                continue;
            };
            let input = cost.input.unwrap_or(0.0);
            let output = cost.output.unwrap_or(0.0);
            if !input.is_finite() || !output.is_finite() || (input <= 0.0 && output <= 0.0) {
                continue;
            }
            let raw_id = model_info.id.as_deref().unwrap_or(raw_key);
            let Some(model_id) = normalize_models_dev_id(provider_id, raw_id) else {
                continue;
            };
            let dedup_key = canonical_dedup_key(&model_id);
            if !seen_keys.insert(dedup_key) {
                continue;
            }
            let display_name = model_info
                .name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| default_display_name(&model_id));
            items.push(ModelsDevCatalogItem {
                model: model_id,
                display_name,
                provider: provider_label.clone(),
                input,
                output,
                cached: cost.cache_read.unwrap_or(0.0).max(0.0),
                cache_write: cost.cache_write.filter(|v| v.is_finite() && *v > 0.0),
            });
        }
    }

    items.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    items
}

fn parse_gemini_prices(content: &str, today: NaiveDate) -> Vec<ApiPricing> {
    if content.contains("<h2") {
        return parse_gemini_html_prices(content, today);
    }
    parse_gemini_markdown_prices(content, today)
}

fn parse_gemini_html_prices(html: &str, today: NaiveDate) -> Vec<ApiPricing> {
    let heading_regex = Regex::new(r#"(?is)<h2\b[^>]*\bid="(gemini-[^"]+)"[^>]*>.*?</h2>"#)
        .expect("valid Gemini heading regex");
    let mut headings = Vec::new();
    for capture in heading_regex.captures_iter(html) {
        let Some(full) = capture.get(0) else {
            continue;
        };
        let Some(model) = capture.get(1) else {
            continue;
        };
        headings.push((full.start(), full.end(), model.as_str().to_string()));
    }

    headings
        .iter()
        .enumerate()
        .filter_map(|(index, (_, end, model))| {
            let section_end = headings
                .get(index + 1)
                .map(|heading| heading.0)
                .unwrap_or(html.len());
            parse_gemini_section(&html[*end..section_end], model, today)
        })
        .collect()
}

fn parse_gemini_markdown_prices(content: &str, today: NaiveDate) -> Vec<ApiPricing> {
    let heading_regex = Regex::new(r#"(?m)^##\s+[^\n]*?\{%\s*id="(gemini-[^"]+)"\s*%\}"#)
        .expect("valid markdown heading regex");
    let mut headings = Vec::new();
    for capture in heading_regex.captures_iter(content) {
        let Some(full) = capture.get(0) else { continue; };
        let Some(model) = capture.get(1) else { continue; };
        headings.push((full.start(), full.end(), model.as_str().to_string()));
    }

    let mut results = Vec::new();
    for (index, (_, end, model)) in headings.iter().enumerate() {
        let section_end = headings.get(index + 1).map(|h| h.0).unwrap_or(content.len());
        let section = &content[*end..section_end];

        let tab_content = if let Some(std_start) = section.find(r#"{% tab title="Standard" %}"#) {
            let after_std = &section[std_start + r#"{% tab title="Standard" %}"#.len()..];
            if let Some(tab_end) = after_std.find("{% /tab %}") {
                &after_std[..tab_end]
            } else {
                after_std
            }
        } else {
            section
        };

        let table_content = if let Some(tbl_start) = tab_content.find("{% table %}") {
            let after_tbl = &tab_content[tbl_start + "{% table %}".len()..];
            if let Some(tbl_end) = after_tbl.find("{% /table %}") {
                &after_tbl[..tbl_end]
            } else {
                after_tbl
            }
        } else {
            tab_content
        };

        let rows = parse_markdown_table_rows(table_content);
        let mut input = None;
        let mut output = None;
        let mut cached = None;
        for cells in rows {
            if cells.len() < 3 {
                continue;
            }
            let label = cells[0].to_ascii_lowercase();
            if label.starts_with("input price") {
                input = parse_effective_price(&cells[2], today, false);
            } else if label.starts_with("output price") {
                output = parse_effective_price(&cells[2], today, model.contains("image"));
            } else if label.starts_with("context caching price") {
                cached = parse_effective_price(&cells[2], today, false);
            }
        }

        if let (Some(inp), Some(out)) = (input, output) {
            results.push(ApiPricing {
                model: model.clone(),
                display_name: Some(default_display_name(model)),
                input: inp,
                output: out,
                cached: cached.unwrap_or(0.0),
                cache_write: None,
                custom: None,
            });
        }
    }

    results
}

fn parse_markdown_table_rows(table_content: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let separator = Regex::new(r"(?m)^[ \t]*---[ \t]*$").expect("valid markdown separator regex");
    for block in separator.split(table_content) {
        let mut cells = Vec::new();
        let mut current_cell: Option<String> = None;
        for line in block.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("* ") {
                if let Some(c) = current_cell.take() {
                    cells.push(c);
                }
                current_cell = Some(trimmed[2..].trim().to_string());
            } else if let Some(ref mut c) = current_cell {
                if !trimmed.is_empty() {
                    c.push(' ');
                    c.push_str(trimmed);
                }
            }
        }
        if let Some(c) = current_cell {
            cells.push(c);
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    rows
}

fn parse_gemini_section(section: &str, model: &str, today: NaiveDate) -> Option<ApiPricing> {
    let standard_heading_regex = Regex::new(r#"(?is)<h3\b[^>]*\bid="standard(?:_\d+)?"[^>]*>.*?</h3>"#)
        .expect("valid Standard heading regex");
    let standard_heading = standard_heading_regex.find(section)?;
    let after_heading = &section[standard_heading.end()..];
    let table_start = after_heading.find("<table")?;
    let table = &after_heading[table_start..];
    let table_end = table.find("</table>")? + "</table>".len();
    let rows = parse_table_rows(&table[..table_end]);

    let mut input = None;
    let mut output = None;
    let mut cached = None;
    for cells in rows {
        if cells.len() < 3 {
            continue;
        }
        let label = cells[0].to_ascii_lowercase();
        if label.starts_with("input price") {
            input = parse_effective_price(&cells[2], today, false);
        } else if label.starts_with("output price") {
            output = parse_effective_price(&cells[2], today, model.contains("image"));
        } else if label.starts_with("context caching price") {
            cached = parse_effective_price(&cells[2], today, false);
        }
    }

    Some(ApiPricing {
        model: model.to_string(),
        display_name: Some(default_display_name(model)),
        input: input?,
        output: output?,
        cached: cached.unwrap_or(0.0),
        cache_write: None,
        custom: None,
    })
}

fn parse_agent_platform_prices(content: &str, today: NaiveDate) -> Vec<ApiPricing> {
    if content.contains("<table") || content.contains("<tr") {
        return parse_agent_platform_html_prices(content, today);
    }
    parse_agent_platform_markdown_prices(content, today)
}

fn parse_agent_platform_html_prices(html: &str, today: NaiveDate) -> Vec<ApiPricing> {
    let mut records: BTreeMap<String, ApiPricing> = BTreeMap::new();
    let mut current_model = None;

    for cells in parse_table_rows(html) {
        if cells.len() < 3 {
            continue;
        }
        if !cells[0].is_empty() {
            current_model = Some(cells[0].clone());
        }
        let Some(model) = current_model.as_ref() else {
            continue;
        };
        if !model.to_ascii_lowercase().contains("claude") {
            continue;
        }

        let kind = cells[1].to_ascii_lowercase();
        if !matches!(kind.as_str(), "input" | "output" | "cache hit") {
            continue;
        }
        let Some(value) = parse_effective_price(&cells[2], today, false) else {
            continue;
        };
        let entry = records.entry(model.clone()).or_insert_with(|| ApiPricing {
            model: model.clone(),
            display_name: Some(model.clone()),
            input: 0.0,
            output: 0.0,
            cached: 0.0,
            cache_write: None,
            custom: None,
        });
        match kind.as_str() {
            "input" if entry.input == 0.0 => entry.input = value,
            "output" if entry.output == 0.0 => entry.output = value,
            "cache hit" if entry.cached == 0.0 => entry.cached = value,
            _ => {}
        }
    }

    records
        .into_values()
        .filter(|price| price.input > 0.0 && price.output > 0.0)
        .collect()
}

fn parse_agent_platform_markdown_prices(content: &str, today: NaiveDate) -> Vec<ApiPricing> {
    let mut records: BTreeMap<String, ApiPricing> = BTreeMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let mut cells: Vec<String> = trimmed
            .split('|')
            .map(|s| s.trim().to_string())
            .collect();
        if cells.first().map(|s| s.is_empty()).unwrap_or(false) {
            cells.remove(0);
        }
        if cells.last().map(|s| s.is_empty()).unwrap_or(false) {
            cells.pop();
        }
        if cells.len() < 6 {
            continue;
        }

        let raw_name = &cells[0];
        let name_without_paren = match raw_name.find('(') {
            Some(idx) => &raw_name[..idx],
            None => raw_name.as_str(),
        };
        let clean_name = name_without_paren.replace("**", "").trim().to_string();
        let lower_name = clean_name.to_ascii_lowercase();

        if lower_name.starts_with("claude ")
            && (lower_name.contains("opus") || lower_name.contains("sonnet") || lower_name.contains("haiku"))
        {
            if !records.contains_key(&lower_name) {
                let input = parse_effective_price(&cells[1], today, false);
                let cached = parse_effective_price(&cells[4], today, false);
                let output = parse_effective_price(&cells[5], today, false);
                if let (Some(inp), Some(out)) = (input, output) {
                    if inp > 0.0 && out > 0.0 {
                        records.insert(lower_name, ApiPricing {
                            model: clean_name.clone(),
                            display_name: Some(clean_name),
                            input: inp,
                            output: out,
                            cached: cached.unwrap_or(0.0),
                            cache_write: None,
                            custom: None,
                        });
                    }
                }
            }
        }
    }
    records.into_values().collect()
}

fn parse_table_rows(table: &str) -> Vec<Vec<String>> {
    let row_regex = Regex::new(r"(?is)<tr\b[^>]*>(.*?)</tr>").expect("valid row regex");
    let cell_regex = Regex::new(r"(?is)<td\b[^>]*>(.*?)</td>").expect("valid cell regex");
    row_regex
        .captures_iter(table)
        .map(|row| {
            cell_regex
                .captures_iter(row.get(1).map(|value| value.as_str()).unwrap_or_default())
                .map(|cell| clean_text(cell.get(1).map(|value| value.as_str()).unwrap_or_default()))
                .collect()
        })
        .collect()
}

fn clean_text(value: &str) -> String {
    let tag_regex = Regex::new(r"(?is)<[^>]+>").expect("valid tag regex");
    let value = tag_regex.replace_all(value, " ");
    value
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_effective_price(value: &str, today: NaiveDate, prefer_image: bool) -> Option<f64> {
    let value = clean_text(value);
    let money_regex = Regex::new(r"\$(\d+(?:\.\d+)?)").expect("valid money regex");

    if prefer_image {
        let image_regex = Regex::new(r"(?i)\$(\d+(?:\.\d+)?)\s*\(\s*images?\s*\)")
            .expect("valid image price regex");
        if let Some(capture) = image_regex.captures(&value) {
            return capture.get(1)?.as_str().parse().ok();
        }
    }

    let matches: Vec<_> = money_regex.find_iter(&value).collect();
    let mut fallback = None;
    let date_regex = Regex::new(r"(?i)(through|starting)\s+([A-Za-z]+\s+\d{1,2},\s+\d{4})")
        .expect("valid price date regex");

    for (index, money) in matches.iter().enumerate() {
        let amount = money.as_str().trim_start_matches('$').parse::<f64>().ok()?;
        fallback.get_or_insert(amount);
        let next_start = matches
            .get(index + 1)
            .map(|next| next.start())
            .unwrap_or(value.len());
        let context = &value[money.end()..next_start];
        let Some(date_capture) = date_regex.captures(context) else {
            continue;
        };
        let Some(date_text) = date_capture.get(2).map(|date| date.as_str()) else {
            continue;
        };
        let Some(date) = parse_price_date(date_text) else {
            continue;
        };
        let kind = date_capture
            .get(1)
            .map(|kind| kind.as_str())
            .unwrap_or_default();
        if (kind.eq_ignore_ascii_case("through") && today <= date)
            || (kind.eq_ignore_ascii_case("starting") && today >= date)
        {
            return Some(amount);
        }
    }

    fallback
}

fn parse_price_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%B %d, %Y")
        .or_else(|_| NaiveDate::parse_from_str(value, "%B %-d, %Y"))
        .ok()
}

fn default_baseline_prices(today: NaiveDate) -> Vec<ApiPricing> {
    let argon = if today < NaiveDate::from_ymd_opt(2026, 12, 1).unwrap() {
        (2.0, 10.0, 0.1, None)
    } else {
        (4.0, 20.0, 0.2, None)
    };
    let flash_3_8 = if today < NaiveDate::from_ymd_opt(2027, 1, 1).unwrap() {
        (0.75, 3.75, 0.075, None)
    } else {
        (1.5, 7.5, 0.15, None)
    };
    let items: &[(&str, &str, (f64, f64, f64, Option<f64>))] = &[
        ("gemini-4-argon", "Gemini 4 Argon", argon),
        ("gemini-4-hydrogen", "Gemini 4 Hydrogen", (1.5, 7.5, 0.075, None)),
        ("gemini-4-carbon", "Gemini 4 Carbon", argon),
        ("gemini-4-neon", "Gemini 4 Neon", (3.0, 15.0, 0.15, None)),
        ("gemini-3.8-flash", "Gemini 3.8 Flash", flash_3_8),
        ("gemini-3.7-flash", "Gemini 3.7 Flash", (0.75, 3.75, 0.075, None)),
        ("gemini-3.6-flash", "Gemini 3.6 Flash", (0.75, 3.75, 0.075, None)),
        ("gemini-3.5-flash", "Gemini 3.5 Flash", (1.5, 9.0, 0.15, None)),
        ("gemini-3.5-flash-lite", "Gemini 3.5 Flash Lite", (0.3, 2.5, 0.03, None)),
        ("gemini-3.1-pro", "Gemini 3.1 Pro", (2.0, 12.0, 0.2, None)),
        ("gemini-3.1-flash-lite", "Gemini 3.1 Flash Lite", (0.25, 1.5, 0.025, None)),
        ("gemini-3.1-flash-image", "Gemini 3.1 Flash Image", (0.5, 60.0, 0.0, None)),
        ("gemini-3-flash", "Gemini 3 Flash", (0.5, 3.0, 0.05, None)),
        ("gemini-3-pro-image", "Gemini 3 Pro Image", (2.0, 120.0, 0.0, None)),
        ("gemini-2.5-pro", "Gemini 2.5 Pro", (1.25, 10.0, 0.125, None)),
        ("gemini-2.5-flash", "Gemini 2.5 Flash", (0.3, 2.5, 0.03, None)),
        ("gemini-2.5-flash-lite", "Gemini 2.5 Flash Lite", (0.1, 0.4, 0.01, None)),
        ("claude-opus-5-5", "Claude Opus 5.5", (4.0, 20.0, 0.2, Some(5.0))),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5", (2.0, 10.0, 0.1, Some(2.5))),
        ("claude-opus-5", "Claude Opus 5", (5.0, 25.0, 0.5, Some(6.25))),
        ("claude-sonnet-5", "Claude Sonnet 5", (2.0, 10.0, 0.2, Some(2.5))),
        ("claude-haiku-5-5", "Claude Haiku 5.5", (0.1, 0.5, 0.01, Some(0.125))),
        ("claude-fable-5-1", "Claude Fable 5.1", (10.0, 50.0, 0.25, Some(12.5))),
        ("claude-fable-5", "Claude Fable 5", (10.0, 50.0, 1.0, Some(12.5))),
        ("claude-opus-4-8", "Claude Opus 4.8", (5.0, 25.0, 0.5, Some(6.25))),
        ("claude-opus-4-7", "Claude Opus 4.7", (5.0, 25.0, 0.5, Some(6.25))),
        ("claude-opus-4-6", "Claude Opus 4.6", (5.0, 25.0, 0.5, Some(6.25))),
        ("claude-sonnet-4-6", "Claude Sonnet 4.6", (3.0, 15.0, 0.3, Some(3.75))),
        ("claude-opus-4-5", "Claude Opus 4.5", (5.0, 25.0, 0.5, Some(6.25))),
        ("claude-sonnet-4-5", "Claude Sonnet 4.5", (3.0, 15.0, 0.3, Some(3.75))),
        ("claude-haiku-4-5", "Claude Haiku 4.5", (1.0, 5.0, 0.1, Some(1.25))),
        ("gpt-oss-120b", "GPT-OSS 120B", (0.15, 0.6, 0.015, None)),
    ];
    items
        .iter()
        .map(|(model, display_name, (input, output, cached, cache_write))| ApiPricing {
            model: (*model).to_string(),
            display_name: Some((*display_name).to_string()),
            input: *input,
            output: *output,
            cached: *cached,
            cache_write: *cache_write,
            custom: None,
        })
        .collect()
}

fn sort_prices(prices: &mut [ApiPricing]) {
    prices.sort_by(|a, b| {
        let name_a = a
            .display_name
            .as_deref()
            .unwrap_or(&a.model)
            .to_ascii_lowercase();
        let name_b = b
            .display_name
            .as_deref()
            .unwrap_or(&b.model)
            .to_ascii_lowercase();
        name_a.cmp(&name_b).then_with(|| a.model.cmp(&b.model))
    });
}

fn add_verified_prices(prices: &mut Vec<ApiPricing>, today: NaiveDate) {
    let baseline = default_baseline_prices(today);
    let core_overrides: BTreeSet<String> = [
        "gemini-4-argon",
        "gemini-4-hydrogen",
        "gemini-4-carbon",
        "gemini-4-neon",
        "gemini-3.8-flash",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
    ]
    .iter()
    .map(|m| canonical_dedup_key(m))
    .collect();

    let mut deduped: BTreeMap<String, ApiPricing> = BTreeMap::new();
    for mut price in prices.drain(..) {
        if price.display_name.is_none() {
            price.display_name = Some(default_display_name(&price.model));
        }
        let key = canonical_dedup_key(&price.model);
        match deduped.get(&key) {
            Some(existing) if existing.custom == Some(true) && price.custom != Some(true) => {}
            Some(existing)
                if existing.custom == price.custom && existing.model.len() <= price.model.len() => {}
            _ => {
                deduped.insert(key, price);
            }
        }
    }

    for base in baseline {
        let key = canonical_dedup_key(&base.model);
        let is_custom = deduped
            .get(&key)
            .is_some_and(|existing| existing.custom == Some(true));
        if is_custom {
            continue;
        }
        if core_overrides.contains(&key) || !deduped.contains_key(&key) {
            deduped.insert(key, base);
        }
    }

    *prices = deduped.into_values().collect();
    sort_prices(prices);
}

fn supplement_prices(snapshot: &mut ApiPricingSnapshot, today: NaiveDate) {
    add_verified_prices(&mut snapshot.prices, today);
    if !snapshot.sync_config.deleted_models.is_empty() {
        let deleted_keys: BTreeSet<String> = snapshot
            .sync_config
            .deleted_models
            .iter()
            .map(|m| canonical_dedup_key(m))
            .collect();
        snapshot
            .prices
            .retain(|p| !deleted_keys.contains(&canonical_dedup_key(&p.model)));
    }
    if snapshot.source.is_empty() || snapshot.source == "内置价格兜底" {
        snapshot.source = "Google / Anthropic 标准 API 参考价格（2026-11-19 核对）".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_current_price_from_a_scheduled_change() {
        let value = "$0.75 through December 31, 2026. $1.50 starting January 1, 2027.";
        assert_eq!(
            parse_effective_price(value, NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(), false),
            Some(0.75)
        );
        assert_eq!(
            parse_effective_price(value, NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(), false),
            Some(1.5)
        );
    }

    #[test]
    fn picks_image_output_price_when_a_model_has_two_output_types() {
        let value = "$3 (text and thinking) $60.00 (images)";
        assert_eq!(
            parse_effective_price(value, NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(), true),
            Some(60.0)
        );
    }

    #[test]
    fn parses_numbered_standard_sections_without_using_batch_rates() {
        let html = r#"
            <h2 id="gemini-3.8-flash">Flash</h2>
            <h3 id="standard">Standard</h3><table>
              <tr><td>Input price</td><td>Free</td><td>$0.75</td></tr>
              <tr><td>Output price</td><td>Free</td><td>$3.75</td></tr>
              <tr><td>Context caching price</td><td>Free</td><td>$0.075</td></tr>
            </table>
            <h2 id="gemini-3.7-flash">Previous Flash</h2>
            <h3 id="batch_1">Batch</h3><table>
              <tr><td>Input price</td><td>Free</td><td>$0.375</td></tr>
              <tr><td>Output price</td><td>Free</td><td>$1.875</td></tr>
            </table>
            <h3 id="standard_1">Standard</h3><table>
              <tr><td>Input price</td><td>Free</td><td>$0.75</td></tr>
              <tr><td>Output price</td><td>Free</td><td>$3.75</td></tr>
              <tr><td>Context caching price</td><td>Free</td><td>$0.075</td></tr>
            </table>
        "#;
        let prices = parse_gemini_prices(html, NaiveDate::from_ymd_opt(2026, 10, 5).unwrap());
        assert_eq!(prices.len(), 2);
        assert_eq!(prices[1].model, "gemini-3.7-flash");
        assert_eq!((prices[1].input, prices[1].output, prices[1].cached), (0.75, 3.75, 0.075));
    }

    #[test]
    fn parses_claude_global_rates_without_batch_or_regional_overrides() {
        let html = r#"<table>
            <tr><td>Claude Opus 4.6</td><td>Input</td><td>$5.00</td></tr>
            <tr><td></td><td>Output</td><td>$25.00</td></tr>
            <tr><td></td><td>Batch Input</td><td>$2.50</td></tr>
            <tr><td></td><td>5m Cache Write</td><td>$6.25</td></tr>
            <tr><td></td><td>Cache Hit</td><td>$0.50</td></tr>
            </table><table>
            <tr><td>Claude Opus 4.6</td><td>Input</td><td>$5.50</td></tr>
            <tr><td></td><td>Output</td><td>$27.50</td></tr>
            <tr><td></td><td>Cache Hit</td><td>$0.55</td></tr>
            </table>"#;
        let prices = parse_agent_platform_prices(html, NaiveDate::from_ymd_opt(2026, 10, 9).unwrap());
        assert_eq!(prices.len(), 1);
        assert_eq!((prices[0].input, prices[0].output, prices[0].cached), (5.0, 25.0, 0.5));
    }
    #[test]
    fn parses_gemini_model_sections() {
        let html = r#"
            <h2 id="gemini-3.9-flash">Gemini 3.9 Flash</h2>
            <h3 id="standard">Standard</h3>
            <table>
              <tr><td>Input price</td><td>Free</td><td>$0.80</td></tr>
              <tr><td>Output price</td><td>Free</td><td>$4.00</td></tr>
              <tr><td>Context caching price</td><td>Free</td><td>$0.08</td></tr>
            </table>
        "#;
        let prices = parse_gemini_prices(html, NaiveDate::from_ymd_opt(2026, 9, 15).unwrap());
        assert_eq!(prices.len(), 1);
        assert_eq!(prices[0].model, "gemini-3.9-flash");
        assert_eq!(prices[0].output, 4.0);
    }

    #[test]
    fn parses_valid_and_invalid_exchange_rate_json() {
        let valid_json = r#"{"result":"success","rates":{"CNY":7.2345,"EUR":0.92}}"#;
        assert_eq!(parse_exchange_rate_json(valid_json).unwrap(), 7.2345);

        let missing_cny = r#"{"result":"success","rates":{"EUR":0.92}}"#;
        assert!(parse_exchange_rate_json(missing_cny).is_err());

        let invalid_json = "not a json";
        assert!(parse_exchange_rate_json(invalid_json).is_err());
    }

    /// The published template indents separators and wraps multi-line price cells, so the
    /// fixture keeps that shape: an unindented fixture hides the parser break.
    #[test]
    fn parses_gemini_markdown_format() {
        let md = r#"
## Gemini 4 Argon  {% id="gemini-4-argon" %}

{% tabs %}
  {% tab title="Standard" %}
  {% table %}
  * Feature
  * Free Tier
  * Paid Tier, per 1M tokens in USD

  ---

  * Input price
  * Not available
  * $2.00 through November 30, 2026.
  $4.00 starting December 1, 2026.

  ---

  * Output price (including thinking tokens)
  * Not available
  * $10.00 through November 30, 2026.
  $20.00 starting December 1, 2026.

  ---

  * Context caching price
  * Not available
  * $0.10 through November 30, 2026.
  $0.20 starting December 1, 2026.
  {% /table %}
  {% /tab %}
  {% tab title="Batch" %}
  {% table %}
  * Input price
  * Not available
  * $1.00
  {% /table %}
  {% /tab %}
{% /tabs %}

## Gemini 3.8 Flash  {% id="gemini-3.8-flash" %}

{% tabs %}
  {% tab title="Standard" %}
  {% table %}
  * Input price
  * Free of charge
  * $0.75

  ---

  * Output price (including thinking tokens)
  * Free of charge
  * $3.75

  ---

  * Context caching price
  * Free of charge
  * $0.075
  {% /table %}
  {% /tab %}
{% /tabs %}
        "#;
        let prices = parse_gemini_prices(md, NaiveDate::from_ymd_opt(2026, 10, 5).unwrap());
        assert_eq!(prices.len(), 2);
        assert_eq!(prices[0].model, "gemini-4-argon");
        assert_eq!((prices[0].input, prices[0].output, prices[0].cached), (2.0, 10.0, 0.10));
        assert_eq!(prices[1].model, "gemini-3.8-flash");
        assert_eq!((prices[1].input, prices[1].output, prices[1].cached), (0.75, 3.75, 0.075));
    }

    #[test]
    fn parses_gemini_4_carbon_and_hydrogen_with_the_published_cutover() {
        let md = r#"
## Gemini 4 Carbon  {% id="gemini-4-carbon" %}

{% tabs %}
  {% tab title="Standard" %}
  {% table %}
  * Input price
  * Not available
  * $2.00 through November 30, 2026.
  $4.00 starting December 1, 2026.

  ---

  * Output price (including thinking tokens)
  * Not available
  * $10.00 through November 30, 2026.
  $20.00 starting December 1, 2026.

  ---

  * Context caching price
  * Not available
  * $0.10 through November 30, 2026.
  $0.20 starting December 1, 2026.
  Implicit caching only (explicit caching is not supported).
  {% /table %}
  {% /tab %}
{% /tabs %}

## Gemini 4 Hydrogen  {% id="gemini-4-hydrogen" %}

{% tabs %}
  {% tab title="Standard" %}
  {% table %}
  * Input price
  * Not available
  * $1.50

  ---

  * Output price (including thinking tokens)
  * Not available
  * $7.50

  ---

  * Context caching price
  * Not available
  * $0.075
  {% /table %}
  {% /tab %}
{% /tabs %}
        "#;
        let before = parse_gemini_prices(md, NaiveDate::from_ymd_opt(2026, 11, 15).unwrap());
        assert_eq!(before.len(), 2);
        assert_eq!(before[0].model, "gemini-4-carbon");
        assert_eq!((before[0].input, before[0].output, before[0].cached), (2.0, 10.0, 0.10));
        assert_eq!(before[1].model, "gemini-4-hydrogen");
        assert_eq!((before[1].input, before[1].output, before[1].cached), (1.50, 7.50, 0.075));
        let after = parse_gemini_prices(md, NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        assert_eq!((after[0].input, after[0].output, after[0].cached), (4.0, 20.0, 0.20));
    }

    #[test]
    fn parses_gemini_4_neon_standard_rates_without_batch_rates() {
        let md = r#"
## Gemini 4 Neon  {% id="gemini-4-neon" %}

{% callout type="note" %}
  Gemini 4 Neon is not available on the Free tier.
{% /callout %}

{% tabs %}
  {% tab title="Standard" %}
  {% table %}
  * Feature
  * Free Tier
  * Paid Tier, per 1M tokens in USD
  ---
  * Input price
  * Not available
  * $3.00
  ---
  * Output price (including thinking tokens)
  * Not available
  * $15.00
  ---
  * Context caching price
  * Not available
  * $0.15   
  Implicit caching only (explicit caching is not supported).
  {% /table %}
  {% /tab %}
  {% tab title="Batch" %}
  {% table %}
  * Input price
  * Not available
  * $1.50
  ---
  * Output price (including thinking tokens)
  * Not available
  * $7.50
  {% /table %}
  {% /tab %}
{% /tabs %}
        "#;
        let prices = parse_gemini_prices(md, NaiveDate::from_ymd_opt(2026, 11, 29).unwrap());
        assert_eq!(prices.len(), 1);
        assert_eq!(prices[0].model, "gemini-4-neon");
        assert_eq!((prices[0].input, prices[0].output, prices[0].cached), (3.0, 15.0, 0.15));
        assert!(builtin_fallback_prices().iter().any(|price| price.model == "gemini-4-neon"
            && (price.input, price.output, price.cached) == (3.0, 15.0, 0.15)));
    }

    #[test]
    fn parses_anthropic_markdown_pricing_table() {
        let md = r#"
| Model | Base input tokens | 5m cache writes | 1h cache writes | Cache hits and refreshes | Output tokens |
|---|---|---|---|---|---|
| **Claude Opus 4.6** | $5.00 | $6.25 | $10.00 | $0.50 | $25.00 |
| **Claude Sonnet 4.6** | $3.00 | $3.75 | $6.00 | $0.30 | $15.00 |
| **Claude Haiku 5.5** (for prompts up to 100,000 tokens) | $0.10 | $0.125 | $0.20 | $0.01 | $0.50 |
        "#;
        let prices = parse_agent_platform_prices(md, NaiveDate::from_ymd_opt(2026, 10, 5).unwrap());
        assert_eq!(prices.len(), 3);
        let opus = prices.iter().find(|p| p.model == "Claude Opus 4.6").unwrap();
        assert_eq!((opus.input, opus.output, opus.cached), (5.0, 25.0, 0.50));
        let sonnet = prices.iter().find(|p| p.model == "Claude Sonnet 4.6").unwrap();
        assert_eq!((sonnet.input, sonnet.output, sonnet.cached), (3.0, 15.0, 0.30));
        let haiku = prices.iter().find(|p| p.model == "Claude Haiku 5.5").unwrap();
        assert_eq!((haiku.input, haiku.output, haiku.cached), (0.10, 0.50, 0.01));
    }
}
