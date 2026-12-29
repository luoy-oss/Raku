//! 语义化版本比较、测试版版本转换与平台检测。

use super::*;
use std::cmp::Ordering;

/// 按语义化版本比较两个版本号：`Greater` 表示 `left` 更新。
///
/// 支持 `v` 前缀、数字主版本段，以及 `beta.9` / `beta.11` 这类数字预发布段；
/// 稳定版高于同号预发布版，无法按数字解析的段按字符串比较。
pub(crate) fn version_cmp(left: &str, right: &str) -> Ordering {
    let (left_core, left_pre) = split_version(left);
    let (right_core, right_pre) = split_version(right);
    let core_order = compare_numeric_parts(left_core, right_core);
    if core_order != Ordering::Equal {
        return core_order;
    }
    match (left_pre.is_empty(), right_pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => compare_prerelease(left_pre, right_pre),
    }
}

fn split_version(version: &str) -> (&str, &str) {
    let version = version.trim();
    let version = version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version);
    let version = version.split('+').next().unwrap_or(version);
    match version.split_once('-') {
        Some((core, pre)) => (core, pre),
        None => (version, ""),
    }
}

fn compare_numeric_parts(left: &str, right: &str) -> Ordering {
    let left_parts: Vec<&str> = left.split('.').collect();
    let right_parts: Vec<&str> = right.split('.').collect();
    let len = left_parts.len().max(right_parts.len());
    for index in 0..len {
        let left_part = left_parts.get(index).copied().unwrap_or("0");
        let right_part = right_parts.get(index).copied().unwrap_or("0");
        let order = match (left_part.parse::<u64>(), right_part.parse::<u64>()) {
            (Ok(left_num), Ok(right_num)) => left_num.cmp(&right_num),
            _ => left_part.cmp(right_part),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_part), Some(right_part)) => {
                let order = compare_prerelease_part(left_part, right_part);
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

fn compare_prerelease_part(left: &str, right: &str) -> Ordering {
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(left_num), Ok(right_num)) => left_num.cmp(&right_num),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => left.cmp(right),
    }
}

/// 从 tag_name 解析版本号和通道类型
pub(crate) fn parse_version_channel(tag: &str) -> (String, String) {
    let version = tag.trim_start_matches('v').to_string();
    let channel = if version.contains("alpha") {
        "alpha".to_string()
    } else if version.contains("beta") {
        "beta".to_string()
    } else if version.contains("rc") {
        "rc".to_string()
    } else if version.contains("dev") {
        "dev".to_string()
    } else {
        "pre".to_string()
    };
    (version, channel)
}

/// 从 GitHub Release 转换为 BetaVersion
pub(crate) fn convert_to_beta_version(release: &GitHubRelease) -> BetaVersion {
    let (version, channel) = parse_version_channel(&release.tag_name);
    let assets = release
        .assets
        .iter()
        .filter_map(|asset| {
            let name = &asset.name;
            let architecture = if name.contains("aarch64") || name.contains("arm64") {
                "aarch64"
            } else {
                "x86_64"
            };
            let platform = if name.ends_with(".dll") {
                "windows"
            } else if name.ends_with(".so") {
                "linux"
            } else {
                return None;
            };

            Some((format!("{platform}-{architecture}"), name.clone()))
        })
        .collect();

    BetaVersion {
        version,
        tag: release.tag_name.clone(),
        channel,
        sdk_version: "unknown".to_string(),
        assets,
        published_at: release.published_at.clone(),
    }
}

pub(crate) fn detect_platform() -> String {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "macos"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "unknown"
    };
    format!("{os}-{arch}")
}
