//! 宿主二进制自更新：校验下载产物、暂存新版本并在重启时替换当前可执行文件。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 校验通过的最小二进制长度，避免把错误页或空文件当成更新包。
const MIN_BINARY_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinaryFormat {
    Windows,
    Linux,
}

impl BinaryFormat {
    fn current() -> Option<Self> {
        if cfg!(target_os = "windows") {
            Some(Self::Windows)
        } else if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else {
            None
        }
    }

    fn matches(self, bytes: &[u8]) -> bool {
        match self {
            Self::Windows => bytes.starts_with(b"MZ"),
            Self::Linux => bytes.starts_with(b"\x7fELF"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
        }
    }
}

/// 当前平台对应的 GitHub Release 资产名（发布 workflow 只构建 x86_64 Windows/Linux）。
pub fn release_asset_name() -> Result<&'static str, String> {
    if !cfg!(target_arch = "x86_64") {
        return Err(format!(
            "当前架构 {} 暂无宿主更新包",
            std::env::consts::ARCH
        ));
    }
    match BinaryFormat::current() {
        Some(BinaryFormat::Windows) => Ok("luo9_bot.exe"),
        Some(BinaryFormat::Linux) => Ok("luo9_bot"),
        None => Err(format!("当前平台 {} 暂无宿主更新包", std::env::consts::OS)),
    }
}

fn validate_binary_for(bytes: &[u8], format: BinaryFormat) -> Result<(), String> {
    if bytes.len() < MIN_BINARY_BYTES {
        return Err(format!(
            "更新包大小异常（{} 字节），已拒绝安装",
            bytes.len()
        ));
    }
    if !format.matches(bytes) {
        return Err(format!(
            "更新包不是有效的 {} 可执行文件，已拒绝安装",
            format.label()
        ));
    }
    Ok(())
}

/// 校验当前平台的更新包大小与可执行文件魔数。
pub fn validate_binary(bytes: &[u8]) -> Result<(), String> {
    let Some(format) = BinaryFormat::current() else {
        return Err(format!(
            "当前平台 {} 暂不支持宿主更新",
            std::env::consts::OS
        ));
    };
    validate_binary_for(bytes, format)
}

fn staged_path_for(exe: &Path) -> PathBuf {
    let file_name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("luo9_bot");
    exe.with_file_name(format!("{file_name}.new"))
}

#[cfg(windows)]
fn backup_path_for(exe: &Path) -> PathBuf {
    let file_name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("luo9_bot");
    exe.with_file_name(format!("{file_name}.old"))
}

/// 把已校验的更新包写入当前可执行文件同目录的暂存文件。
pub fn stage_update(bytes: &[u8]) -> Result<PathBuf, String> {
    validate_binary(bytes)?;
    let exe = std::env::current_exe().map_err(|e| format!("定位当前程序失败: {e}"))?;
    let staged = staged_path_for(&exe);
    let staged_name = staged
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("luo9_bot.new");
    let temp = exe.with_file_name(format!("{staged_name}.tmp-{}", std::process::id()));

    let write_result = (|| -> Result<(), String> {
        let mut file = fs::File::create(&temp).map_err(|e| format!("创建暂存文件失败: {e}"))?;
        file.write_all(bytes)
            .map_err(|e| format!("写入暂存文件失败: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("同步暂存文件失败: {e}"))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("设置暂存文件权限失败: {e}"))?;
        }
        if staged.exists() {
            fs::remove_file(&staged).map_err(|e| format!("清理旧暂存文件失败: {e}"))?;
        }
        fs::rename(&temp, &staged).map_err(|e| format!("保存暂存文件失败: {e}"))?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(staged)
}

/// 把暂存的更新包替换到当前可执行文件路径；没有暂存更新时返回 false。
pub fn apply_staged_update() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("定位当前程序失败: {e}"))?;
    let staged = staged_path_for(&exe);
    if !staged.exists() {
        return Ok(false);
    }
    let bytes = fs::read(&staged).map_err(|e| format!("读取暂存更新失败: {e}"))?;
    validate_binary(&bytes)?;

    #[cfg(unix)]
    {
        fs::rename(&staged, &exe).map_err(|e| format!("替换当前程序失败: {e}"))?;
        Ok(true)
    }
    #[cfg(windows)]
    {
        let backup = backup_path_for(&exe);
        let _ = fs::remove_file(&backup);
        fs::rename(&exe, &backup).map_err(|e| format!("备份当前程序失败: {e}"))?;
        if let Err(error) = fs::rename(&staged, &exe) {
            let _ = fs::rename(&backup, &exe);
            return Err(format!("替换当前程序失败: {error}"));
        }
        Ok(true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (&exe, &staged);
        Err("当前平台暂不支持自动替换可执行文件".to_string())
    }
}

/// 清理上次更新留下的旧程序备份（仅 Windows 需要，新进程启动后调用）。
pub fn cleanup_stale_files() {
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            let _ = fs::remove_file(backup_path_for(&exe));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_validation_checks_size_and_magic() {
        let mut elf = vec![0u8; MIN_BINARY_BYTES];
        elf[..4].copy_from_slice(b"\x7fELF");
        assert!(validate_binary_for(&elf, BinaryFormat::Linux).is_ok());
        assert!(validate_binary_for(&elf, BinaryFormat::Windows).is_err());

        let mut pe = vec![0u8; MIN_BINARY_BYTES];
        pe[..2].copy_from_slice(b"MZ");
        assert!(validate_binary_for(&pe, BinaryFormat::Windows).is_ok());
        assert!(validate_binary_for(&pe, BinaryFormat::Linux).is_err());

        let html = b"<html>proxy error</html>".repeat(100);
        assert!(validate_binary_for(&html, BinaryFormat::Windows).is_err());
        assert!(validate_binary_for(&html, BinaryFormat::Linux).is_err());

        assert!(validate_binary_for(b"MZ", BinaryFormat::Windows).is_err());
    }

    #[test]
    fn staged_path_uses_current_executable_name() {
        assert_eq!(
            staged_path_for(Path::new("/opt/luo9_bot")),
            PathBuf::from("/opt/luo9_bot.new")
        );
        assert_eq!(
            staged_path_for(Path::new("luo9_bot.exe")),
            PathBuf::from("luo9_bot.exe.new")
        );
    }
}
