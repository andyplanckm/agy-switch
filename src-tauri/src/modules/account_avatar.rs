//! Cached profile photos and explicit, user-requested Google profile refresh.
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, io::Cursor, path::Path, sync::{Arc, Mutex}, time::Duration};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const CACHE_SECONDS: i64 = 30 * 86400;
static PHOTO_LOCKS: Lazy<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Serialize, Deserialize)]
struct CachedAvatar { email: String, data_url: String, fetched_at: i64 }

#[derive(Debug, Serialize)]
pub struct ProfileRefreshResult {
    pub account_id: String,
    pub name: Option<String>,
    pub avatar_updated: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
fn photo_lock(id: &str) -> Result<Arc<tokio::sync::Mutex<()>>, String> {
    Ok(PHOTO_LOCKS.lock().map_err(|_| "avatar_unavailable")?.entry(id.into())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone())
}
fn allowed_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| url.scheme() == "https" && url.username().is_empty()
        && url.password().is_none() && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| host.ends_with(".googleusercontent.com")))
}
fn picture_claim(token: Option<&str>) -> Option<String> {
    // An unverified claim is only a display hint; it never establishes identity.
    let part = token?.split('.').nth(1)?;
    let payload = URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    value.get("picture")?.as_str().filter(|value| allowed_url(value)).map(String::from)
}
fn cached(path: &Path, email: &str, now: i64) -> Option<Option<String>> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > (MAX_BYTES * 2) as u64 { return None; }
    let saved: CachedAvatar = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if saved.email != email || saved.fetched_at > now + 300 || now - saved.fetched_at >= CACHE_SECONDS { return None; }
    // An explicit empty photo prevents falling back to a removed ID-token photo.
    if saved.data_url.is_empty() { return Some(None); }
    saved.data_url.starts_with("data:image/png;base64,").then_some(Some(saved.data_url))
}
fn thumbnail(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_BYTES { return Err("avatar_unavailable".into()); }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| "avatar_unavailable")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096); limits.max_image_height = Some(4096); limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let photo = reader.decode().map_err(|_| "avatar_unavailable")?.thumbnail(128, 128);
    let mut png = Cursor::new(Vec::new());
    photo.write_to(&mut png, image::ImageFormat::Png).map_err(|_| "avatar_unavailable")?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(png.into_inner())))
}
async fn download_photo(picture: &str, force: bool) -> Result<String, String> {
    if !allowed_url(picture) { return Err("avatar_unavailable".into()); }
    let client = crate::utils::proxy::configure_reqwest(reqwest::Client::builder()).map_err(|_| "avatar_unavailable")?
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 3 && allowed_url(attempt.url().as_str()) { attempt.follow() } else { attempt.stop() }
        })).timeout(Duration::from_secs(15)).build().map_err(|_| "avatar_unavailable")?;
    let mut request = client.get(picture);
    // Google can replace the image without changing its picture URL.
    if force { request = request.header(reqwest::header::CACHE_CONTROL, "no-cache"); }
    let mut response = request.send().await.map_err(|_| "avatar_unavailable")?;
    if !response.status().is_success() || response.content_length().is_some_and(|length| length > MAX_BYTES as u64) {
        return Err("avatar_unavailable".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "avatar_unavailable")? {
        if bytes.len() + chunk.len() > MAX_BYTES { return Err("avatar_unavailable".into()); }
        bytes.extend_from_slice(&chunk);
    }
    thumbnail(&bytes)
}
fn save_photo(path: &Path, email: &str, photo: Option<&str>) -> Result<(), String> {
    let root = path.parent().ok_or("avatar_unavailable")?;
    std::fs::create_dir_all(root).map_err(|_| "avatar_unavailable")?;
    // Only the normalized photo, owner and timestamp are persisted here.
    let saved = CachedAvatar { email: email.into(), data_url: photo.unwrap_or_default().into(), fetched_at: chrono::Utc::now().timestamp() };
    let bytes = serde_json::to_vec(&saved).map_err(|_| "avatar_unavailable")?;
    crate::utils::fs::write_atomic(path, &bytes).map_err(|_| "avatar_unavailable".into())
}
fn verified_profile(info: super::oauth::UserInfo, email: &str) -> Result<(Option<String>, Option<String>), String> {
    if !info.email.eq_ignore_ascii_case(email) { return Err("profile_identity_mismatch".into()); }
    let name = info.get_display_name().map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
    Ok((name, info.picture))
}

#[tauri::command]
pub async fn get_account_avatar(account_id: String) -> Result<Option<String>, String> {
    if !valid_id(&account_id) { return Err("avatar_unavailable".into()); }
    let lock = photo_lock(&account_id)?; let _photo = lock.lock().await;
    let account = super::account::load_account(&account_id).map_err(|_| "avatar_unavailable")?;
    let path = super::account::get_data_dir().map_err(|_| "avatar_unavailable")?.join("account_avatars").join(format!("{account_id}.json"));
    if let Some(photo) = cached(&path, &account.email, chrono::Utc::now().timestamp()) { return Ok(photo); }
    let picture = match picture_claim(account.token.id_token.as_deref()) {
        Some(url) => Some(url),
        None => super::oauth::get_user_info(&account.token.access_token).await.ok().and_then(|info| info.picture).filter(|url| allowed_url(url)),
    };
    let Some(picture) = picture else { return Ok(None); };
    let Ok(data_url) = download_photo(&picture, false).await else { return Ok(None); };
    let _ = save_photo(&path, &account.email, Some(&data_url));
    Ok(Some(data_url))
}

/// Explicit mutation only: ordinary avatar reads never refresh credentials or
/// rewrite account names. No generation, quota call or live client switch occurs.
#[tauri::command]
pub async fn refresh_account_profile(account_id: String) -> Result<ProfileRefreshResult, String> {
    if !valid_id(&account_id) { return Err("profile_account_missing".into()); }
    let lock = photo_lock(&account_id).map_err(|_| "profile_save_failed")?;
    let _photo = lock.lock().await;
    let account = super::account::load_account(&account_id).map_err(|_| "profile_account_missing")?;
    let token = super::oauth::ensure_fresh_token(&account.token, Some(&account_id)).await.map_err(|_| "profile_refresh_failed")?;
    let info = super::oauth::get_user_info(&token.access_token).await.map_err(|_| "profile_fetch_failed")?;
    let (name, picture) = verified_profile(info, &account.email)?;
    // Fetch only the fresh userinfo picture, even when its URL has not changed.
    // A photo failure still permits a verified name update and preserves old cache.
    let photo = match picture {
        Some(url) => download_photo(&url, true).await.ok().map(Some),
        None => Some(None),
    };
    let latest = super::account::save_google_profile(&account, &token, name)?;
    let avatar_updated = if let Some(photo) = photo {
        super::account::get_data_dir().ok().is_some_and(|root| {
            save_photo(&root.join("account_avatars").join(format!("{account_id}.json")), &latest.email, photo.as_deref()).is_ok()
        })
    } else { false };
    Ok(ProfileRefreshResult { account_id, name: latest.name, avatar_updated })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn photo_hints_are_restricted_and_do_not_authenticate() {
        assert!(allowed_url("https://lh3.googleusercontent.com/photo"));
        for url in ["http://lh3.googleusercontent.com/a", "https://googleusercontent.com.evil.invalid/a", "https://evil.invalid/a", "https://user:pass@lh3.googleusercontent.com/a", "https://lh3.googleusercontent.com:8443/a"] { assert!(!allowed_url(url)); }
        let payload = URL_SAFE_NO_PAD.encode(br#"{"picture":"https://lh3.googleusercontent.com/photo"}"#);
        assert_eq!(picture_claim(Some(&format!("header.{payload}.unverified"))), Some("https://lh3.googleusercontent.com/photo".into()));
        assert!(picture_claim(Some("invalid")).is_none());
    }
    #[test] fn cached_photos_have_an_owner_and_expire_without_credentials() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("photo.json");
        let saved = CachedAvatar { email: "fixture@example.invalid".into(), data_url: "data:image/png;base64,fixture".into(), fetched_at: 1000 };
        let bytes = serde_json::to_vec(&saved).unwrap(); std::fs::write(&path, &bytes).unwrap();
        assert!(cached(&path, &saved.email, 1001).is_some()); assert!(cached(&path, "other@example.invalid", 1001).is_none());
        assert!(cached(&path, &saved.email, 1000 + CACHE_SECONDS).is_none());
        let text = String::from_utf8(bytes).unwrap(); assert!(!text.contains("access_token") && !text.contains("refresh_token") && !text.contains("id_token"));
    }
    #[test] fn only_bounded_decodable_images_become_cached_png() {
        assert!(thumbnail(b"not an image").is_err());
        assert!(thumbnail(&vec![0; MAX_BYTES + 1]).is_err());
        let image = image::DynamicImage::new_rgba8(256, 256); let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert!(thumbnail(&png.into_inner()).unwrap().starts_with("data:image/png;base64,"));
        let image = image::DynamicImage::new_rgb8(256, 256); let mut jpeg = Cursor::new(Vec::new());
        image.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let encoded = thumbnail(&jpeg.into_inner()).unwrap();
        let png = STANDARD.decode(encoded.trim_start_matches("data:image/png;base64,")).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (128, 128));
    }
    #[test]
    fn explicit_profile_refresh_requires_matching_google_identity() {
        let make = |email: &str| super::super::oauth::UserInfo {
            email: email.into(), name: Some(" New provider name ".into()), given_name: None, family_name: None,
            picture: Some("https://lh3.googleusercontent.com/fresh".into()),
        };
        assert_eq!(verified_profile(make("other@example.invalid"), "fixture@example.invalid").unwrap_err(), "profile_identity_mismatch");
        let (name, picture) = verified_profile(make("FIXTURE@example.invalid"), "fixture@example.invalid").unwrap();
        assert_eq!(name.as_deref(), Some("New provider name"));
        assert_eq!(picture.as_deref(), Some("https://lh3.googleusercontent.com/fresh"));
    }
    #[test]
    fn forced_cache_replacement_updates_same_owner_and_records_photo_removal() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("photo.json");
        save_photo(&path, "fixture@example.invalid", Some("data:image/png;base64,old")).unwrap();
        save_photo(&path, "fixture@example.invalid", Some("data:image/png;base64,new")).unwrap();
        let now = chrono::Utc::now().timestamp();
        assert_eq!(cached(&path, "fixture@example.invalid", now), Some(Some("data:image/png;base64,new".into())));
        save_photo(&path, "fixture@example.invalid", None).unwrap();
        assert_eq!(cached(&path, "fixture@example.invalid", now), Some(None));
        assert!(cached(&path, "other@example.invalid", now).is_none());
    }

}
