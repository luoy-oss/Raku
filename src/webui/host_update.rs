//! WebUI 宿主自更新：检查 GitHub Release、下载当前平台二进制并暂存等待重启替换。

use super::semver::version_cmp;
use super::*;

/// 宿主发布仓库（与 README 和构建 workflow 保持一致）。
pub(crate) const HOST_REPO: &str = "luo9-bot/luo9_bot";
/// 下载进度面板中宿主更新的分组名。
pub(crate) const HOST_UPDATE_PROGRESS: &str = "宿主更新";

lazy_static::lazy_static! {
    static ref HOST_UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::new(());
}

fn parse_host_releases(body: &str) -> Result<Vec<GitHubRelease>, String> {
    serde_json::from_str(body).map_err(|e| format!("解析宿主 Release 列表失败: {e}"))
}

async fn fetch_host_releases(state: &WebuiState) -> Result<Vec<GitHubRelease>, String> {
    let mirror_plan = raw_mirror_plan_for_state(state).await;
    let url = format!("https://api.github.com/repos/{HOST_REPO}/releases");
    let urls = mirror_plan.request_urls(&url);
    fetch_validated_with_fallback(&urls, "宿主更新", parse_host_releases).await
}

fn asset_of<'a>(release: &'a GitHubRelease, asset_name: &str) -> Option<&'a GitHubAsset> {
    release.assets.iter().find(|asset| asset.name == asset_name)
}

/// 在当前版本对应的通道里选择比当前更新的最高版本发布。
/// 预发布版本可以升级到任意更新的预发布/稳定版，稳定版只考虑非预发布发布。
fn select_host_release<'a>(
    releases: &'a [GitHubRelease],
    current_version: &str,
    asset_name: &str,
) -> Option<&'a GitHubRelease> {
    let current_is_prerelease = current_version.contains('-');
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter(|release| {
            current_is_prerelease || !(release.prerelease || release.tag_name.contains('-'))
        })
        .filter(|release| asset_of(release, asset_name).is_some())
        .filter(|release| {
            version_cmp(&release.tag_name, current_version) == std::cmp::Ordering::Greater
        })
        .max_by(|left, right| version_cmp(&left.tag_name, &right.tag_name))
}

fn release_version(release: &GitHubRelease) -> String {
    release.tag_name.trim_start_matches('v').to_string()
}

/// 检查宿主是否有可用更新。
pub(crate) async fn api_host_update_check(
    State(state): State<Arc<WebuiState>>,
) -> impl IntoResponse {
    let current_version = env!("CARGO_PKG_VERSION");
    let asset_name = match crate::self_update::release_asset_name() {
        Ok(name) => name,
        Err(error) => return json_err(StatusCode::BAD_REQUEST, &error).into_response(),
    };
    let releases = match fetch_host_releases(&state).await {
        Ok(releases) => releases,
        Err(error) => return json_err(StatusCode::BAD_GATEWAY, &error).into_response(),
    };
    match select_host_release(&releases, current_version, asset_name) {
        Some(release) => {
            let asset = asset_of(release, asset_name);
            Json(serde_json::json!({
                "ok": true,
                "has_update": true,
                "current_version": current_version,
                "latest_version": release_version(release),
                "latest_tag": release.tag_name,
                "published_at": release.published_at,
                "asset_name": asset_name,
                "download_size": asset.map(|item| item.size).unwrap_or(0),
            }))
            .into_response()
        }
        None => Json(serde_json::json!({
            "ok": true,
            "has_update": false,
            "current_version": current_version,
            "asset_name": asset_name,
        }))
        .into_response(),
    }
}

/// 下载并暂存最新宿主更新；替换与重启由现有重启流程完成。
pub(crate) async fn api_host_update_apply(
    State(state): State<Arc<WebuiState>>,
) -> impl IntoResponse {
    let _guard = HOST_UPDATE_LOCK.lock().await;
    let current_version = env!("CARGO_PKG_VERSION");
    let asset_name = match crate::self_update::release_asset_name() {
        Ok(name) => name,
        Err(error) => return json_err(StatusCode::BAD_REQUEST, &error).into_response(),
    };
    let releases = match fetch_host_releases(&state).await {
        Ok(releases) => releases,
        Err(error) => {
            super::update::announce_progress(
                &state,
                HOST_UPDATE_PROGRESS,
                ProgressStatus::Error,
                &error,
                Some(1.0),
            );
            return json_err(StatusCode::BAD_GATEWAY, &error).into_response();
        }
    };
    let Some(release) = select_host_release(&releases, current_version, asset_name) else {
        return json_err(StatusCode::BAD_REQUEST, "当前已是最新版本").into_response();
    };
    let Some(asset) = asset_of(release, asset_name) else {
        let message = format!("发布 {} 缺少当前平台产物 {asset_name}", release.tag_name);
        return json_err(StatusCode::BAD_REQUEST, &message).into_response();
    };
    let version = release_version(release);
    let primary_url = format!(
        "https://github.com/{HOST_REPO}/releases/download/{}/{}",
        release.tag_name, asset.name
    );
    let mirror_plan = resolve_mirror_plan(
        &state.mirror_cache,
        &state.user_selected_mirror,
        MirrorKind::Release,
    )
    .await;
    let urls = mirror_plan.request_urls(&primary_url);

    super::update::announce_progress(
        &state,
        HOST_UPDATE_PROGRESS,
        ProgressStatus::Downloading,
        &format!("正在下载宿主更新 v{version}..."),
        Some(0.0),
    );
    let download = download_with_ranking(
        &urls,
        &state.progress_tx,
        HOST_UPDATE_PROGRESS,
        &state.download_ranking,
    )
    .await;
    let (bytes, _used_url) = match download {
        Ok(result) => result,
        Err(error) => {
            let message = format!("下载宿主更新失败: {error}");
            super::update::announce_progress(
                &state,
                HOST_UPDATE_PROGRESS,
                ProgressStatus::Error,
                &message,
                Some(1.0),
            );
            return json_err(StatusCode::BAD_GATEWAY, &message).into_response();
        }
    };

    match crate::self_update::stage_update(&bytes) {
        Ok(path) => {
            let message = format!("宿主更新 v{version} 已下载并暂存，重启后生效");
            info!("{}（暂存于 {}）", message, path.display());
            super::update::announce_progress(
                &state,
                HOST_UPDATE_PROGRESS,
                ProgressStatus::Success,
                &message,
                Some(1.0),
            );
            json_ok(&message).into_response()
        }
        Err(error) => {
            let message = format!("宿主更新安装失败: {error}");
            warn!("{}", message);
            super::update::announce_progress(
                &state,
                HOST_UPDATE_PROGRESS,
                ProgressStatus::Error,
                &message,
                Some(1.0),
            );
            json_err(StatusCode::INTERNAL_SERVER_ERROR, &message).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_string(),
            name: tag.to_string(),
            prerelease,
            draft: false,
            published_at: String::new(),
            assets: assets
                .iter()
                .map(|name| GitHubAsset {
                    name: (*name).to_string(),
                    browser_download_url: format!("https://example.invalid/{name}"),
                    size: 2048,
                })
                .collect(),
        }
    }

    #[test]
    fn beta_channel_picks_highest_newer_release_with_platform_asset() {
        let mut draft = release("v0.1.0-beta.30", true, &["luo9_bot.exe"]);
        draft.draft = true;
        let releases = vec![
            release("v0.1.0-beta.26", true, &["luo9_bot.exe", "luo9_bot"]),
            release("v0.1.0-beta.27", true, &["luo9_bot.exe"]),
            release("v0.1.0-beta.28", true, &[]),
            release("v0.1.0-beta.29", true, &["luo9_bot"]),
            draft,
        ];
        let picked = select_host_release(&releases, "0.1.0-beta.26", "luo9_bot.exe")
            .expect("应当选中含 Windows 产物的最新预发布版");
        assert_eq!(picked.tag_name, "v0.1.0-beta.27");
        let linux = select_host_release(&releases, "0.1.0-beta.26", "luo9_bot")
            .expect("应当选中含 Linux 产物的最新预发布版");
        assert_eq!(linux.tag_name, "v0.1.0-beta.29");
    }

    #[test]
    fn stable_channel_skips_prerelease_and_same_version() {
        let releases = vec![
            release("v0.1.0", false, &["luo9_bot"]),
            release("v0.2.0-beta.1", false, &["luo9_bot"]),
        ];
        assert!(select_host_release(&releases, "0.1.0", "luo9_bot").is_none());
        let with_stable = vec![
            release("v0.1.0", false, &["luo9_bot"]),
            release("v0.2.0", false, &["luo9_bot"]),
        ];
        let picked = select_host_release(&with_stable, "0.1.0", "luo9_bot")
            .expect("稳定版应选中更新的稳定发布");
        assert_eq!(picked.tag_name, "v0.2.0");
        assert_eq!(release_version(picked), "0.2.0");
    }
}
