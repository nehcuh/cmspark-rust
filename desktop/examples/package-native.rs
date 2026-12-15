//! Build-time only. Package an already compiled standalone release. The host
//! never starts the input, so the same tool can also package a cross build.
#[path = "../src/audio_licenses.rs"]
mod audio_licenses;
use ring::digest::{SHA256, digest};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAX: u64 = 256 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const LABEL: &str = concat!("CMspark Native ", env!("CARGO_PKG_VERSION"), "\n");

fn platform(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x7fELF\x02\x01\x01") {
        return match bytes.get(18..20)? {
            [62, 0] => Some("linux-x64"),
            [183, 0] => Some("linux-arm64"),
            _ => None,
        };
    }
    if !bytes.starts_with(b"MZ") {
        return None;
    }
    let offset = u32::from_le_bytes(bytes.get(60..64)?.try_into().ok()?) as usize;
    if !bytes.get(offset..)?.starts_with(b"PE\0\0\x64\x86")
        || bytes.get(offset + 24..offset + 26)? != b"\x0b\x02"
    {
        return None;
    }
    // Empty GPUI shader placeholders compile, but cannot render a window.
    // Sixteen named inputs currently yield fifteen distinct shader blobs.
    let mut distinct = std::collections::HashSet::new();
    for (at, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'D') {
        let blob = &bytes[at..];
        if !blob.starts_with(b"DXBC") || blob.len() < 32 || blob[20..24] != [1, 0, 0, 0] {
            continue;
        }
        let length = u32::from_le_bytes(blob[24..28].try_into().ok()?) as usize;
        let count = u32::from_le_bytes(blob[28..32].try_into().ok()?) as usize;
        if (1..=64).contains(&count) && length >= 32 + 4 * count && length <= blob.len() {
            distinct.insert(&blob[..length]);
        }
    }
    (distinct.len() >= 15).then_some("windows-x64")
}

fn write_checksum(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let sha = hex::encode(digest(&SHA256, data).as_ref());
    let mut file = fs::File::create_new(dir.join(format!("{name}.sha256")))?;
    writeln!(file, "{sha}  {name}")?;
    file.sync_all()?;
    Ok(())
}

fn pack(binary: &Path, output: &Path) -> Result<PathBuf> {
    let version = VERSION;
    if version.split('.').count() != 3
        || !version
            .split('.')
            .all(|n| n.parse::<u32>().is_ok_and(|v| v.to_string() == n))
    {
        return Err("Invalid product version".into());
    }
    let metadata = binary.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > MAX {
        return Err("Expected a regular release binary".into());
    }
    let bytes = fs::read(binary)?;
    let system =
        platform(&bytes).ok_or("Unsupported ELF or PE release, or missing Windows shaders")?;
    for needle in [LABEL.as_bytes(), b"io.cmspark.Native/user/1"] {
        if !bytes.windows(needle.len()).any(|part| part == needle) {
            return Err(
                format!("Expected a standalone release stamped with version {version}").into(),
            );
        }
    }
    stage_package(&bytes, output, system)
}

fn stage_package(bytes: &[u8], output: &Path, system: &str) -> Result<PathBuf> {
    let version = VERSION;
    let win = system == "windows-x64";
    let file = if win {
        "CMsparkNative.exe"
    } else {
        "cmspark-native"
    };
    let command = if win {
        r#"如需图形安装，请从同一版本的发布页下载 windows-x64-Setup.exe 结尾的文件，核对 SHA-256，保留原文件名并双击。也可在 PowerShell 中运行
$p = Start-Process -Wait -PassThru -FilePath '.\CMsparkNative.exe' -ArgumentList '--install-user'
$p.ExitCode
退出码为 0 表示成功。安装后可从开始菜单打开。请使用带系统 ICU 的 Windows 10 或 11 x64 和支持 AVX2、FMA、F16C、BMI2 的 CPU。"#
    } else {
        r#"在解压目录打开终端
chmod +x ./cmspark-native
./cmspark-native --install-user
安装后可从应用菜单打开。图形桌面需要可用的 Vulkan 或 EGL 图形驱动、系统字体和 ALSA。保存凭据需要 Secret Service 密钥环。"#
    };
    let guide = format!(
        "{LABEL}{system}\n\n此包未签名，仅供受控环境测试。请在可信发布页核对架构和 ZIP 的 SHA-256，再解压运行。\n\
        直接打开 {file} 即可试用。安装或升级前请先完全退出原生版，保留原安装包。\n\n{command}\n\n\
        同一条命令可以升级或重装。将 --install-user 换为 --rollback-user 可回退上一次安装，\
        换为 --uninstall-user 可删除应用和菜单入口。请从解压后的安装包运行这些命令。\n\
        无需管理员权限。不会自动启动、删除数据或停用旧版 Companion。回退不会回滚数据库，请另行备份。\n\
        如需连接已登录的 Chrome，请加载与此版本兼容的 CMspark 扩展，在桌面点击「配对」并将配对码粘贴到扩展。会议转写需要另外选择经过验证的本机 Whisper 权重。\n"
    );
    let licenses = format!("{}{}", audio_licenses::NOTICES, audio_licenses::PORTABLE);
    let name = format!("CMspark-Native-v{version}-{system}.zip");
    fs::create_dir_all(output)?;
    let stage = tempfile::Builder::new()
        .prefix(&format!("Native-{version}-{system}."))
        .tempdir_in(output)?;
    let path = stage.path().join(&name);
    let mut zip = ZipWriter::new(fs::File::create_new(&path)?);
    let files = [
        (file, bytes, 0o755),
        ("README.txt", guide.as_bytes(), 0o644),
        ("audio-licenses.txt", licenses.as_bytes(), 0o644),
    ];
    for (name, body, mode) in files {
        zip.start_file(name, SimpleFileOptions::default().unix_permissions(mode))?;
        zip.write_all(body)?;
    }
    zip.finish()?.sync_all()?;
    let compressed = fs::read(&path)?;
    {
        let mut archive = ZipArchive::new(std::io::Cursor::new(&compressed))?;
        if archive.len() != files.len() {
            return Err("Unexpected ZIP content".into());
        }
        for (name, expected, mode) in files {
            let mut entry = archive.by_name(name)?;
            let mut body = Vec::new();
            entry.read_to_end(&mut body)?;
            if expected != body || entry.unix_mode().unwrap_or(0) & 0o777 != mode {
                return Err("Packaged file or permissions changed".into());
            }
        }
    }
    write_checksum(stage.path(), &name, &compressed)?;
    if win {
        // The Windows install wizard is a launch mode of the reviewed program.
        // Use the same buffer that was compared with the portable ZIP entry.
        let setup = format!("CMspark-Native-v{version}-{system}-Setup.exe");
        let mut exe = fs::File::create_new(stage.path().join(&setup))?;
        exe.write_all(bytes)?;
        exe.sync_all()?;
        write_checksum(stage.path(), &setup, bytes)?;
    }
    Ok(stage.keep().join(name))
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if !(1..=2).contains(&args.len()) {
        return Err("Expected <binary> [output directory]".into());
    }
    let output = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../dist-package"));
    let archive = pack(Path::new(&args[0]), &output)?;
    println!("{}", archive.canonicalize()?.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_stages_a_matching_setup_beside_the_portable_zip() {
        let dir = tempfile::tempdir().unwrap();
        let version = env!("CARGO_PKG_VERSION");
        let input = b"inert fixture\x00\xff\r\n";
        for (system, executable, count) in [
            ("windows-x64", "CMsparkNative.exe", 4),
            ("linux-x64", "cmspark-native", 2),
        ] {
            let path = stage_package(input, dir.path(), system).unwrap();
            let base = format!("CMspark-Native-v{version}-{system}");
            let parent = path.parent().unwrap();
            assert_eq!(path, parent.join(format!("{base}.zip")));
            assert_eq!(fs::read_dir(parent).unwrap().count(), count);
            let mut zip = ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
            assert_eq!(zip.len(), 3);
            let mut payload = Vec::new();
            zip.by_name(executable)
                .unwrap()
                .read_to_end(&mut payload)
                .unwrap();
            assert_eq!(payload, input);
            let setup = format!("{base}-Setup.exe");
            if system == "windows-x64" {
                assert_eq!(fs::read(parent.join(&setup)).unwrap(), payload);
                let sha = hex::encode(digest(&SHA256, input).as_ref());
                assert_eq!(
                    fs::read_to_string(parent.join(format!("{setup}.sha256"))).unwrap(),
                    format!("{sha}  {setup}\n")
                );
            } else {
                assert!(!parent.join(setup).exists());
            }
        }
    }

    #[test]
    fn reject_non_native_files_missing_stamps_and_empty_shader_placeholders() {
        assert_eq!(platform(&[0; 256]), None);
        let mut b = [0u8; 128];
        b[..2].copy_from_slice(b"MZ");
        b[60] = 64;
        b[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        b[88..90].copy_from_slice(b"\x0b\x02");
        assert!(platform(&b).is_none());
        b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        b[18] = 183;
        assert_eq!(platform(&b), Some("linux-arm64"));
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("other");
        fs::write(&exe, b).unwrap();
        assert!(pack(&exe, dir.path()).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
