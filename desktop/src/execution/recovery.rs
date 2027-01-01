//! Translate only known host diagnostics. Never parse user prompts, provider
//! error text or a returned answer to decide that credentials are missing.
use super::{BROKEN, CHANGED, Mode, TIMEOUT, conversation::CLOSED};
use crate::protocol::{ACP_AUTH, ACP_CONFIG, ACP_METHOD, ACP_RESUME, ACP_VERSION, BAD};

pub(super) const HANDSHAKE_TIMEOUT: &str = "连接超时，助手未在 30 秒内完成初始化。本次问题未发送。";

const MODULE: &str = "子进程响应中断。程序报告缺少运行模块。";
const PATH: &str = "子进程响应中断。程序报告找不到文件或命令。";
const ACCESS: &str = "子进程响应中断。程序报告访问受限。";
const ARGUMENT: &str = "子进程响应中断。程序报告启动参数无效。";
pub(super) const BAD_LINE: &str = "服务未返回有效的 JSON 行";
const HIDDEN: &str = "已停止或服务未能完成，凭据相关诊断已隐藏。操作可能已生效，请先核对。";

// In ACP limit stderr interpretation to a broken pipe. A warning from the program
// cannot replace a refusal, a protocol error, a timeout, or a user stop.
pub(super) fn diagnose(error: String, diagnostic: &str, agent: bool) -> String {
    if agent && error != BROKEN {
        return error;
    }
    let (label, note) = if diagnostic.contains("ModuleNotFoundError")
        || diagnostic.contains("Cannot find module")
    {
        (MODULE, "请检查程序的虚拟环境与模块依赖。")
    } else if diagnostic.contains("No such file") || diagnostic.contains("command not found") {
        (PATH, "请检查文件路径与运行环境。")
    } else if diagnostic.contains("Permission denied")
        || diagnostic.contains("Operation not permitted")
    {
        (ACCESS, "请检查所选程序与文件的访问权限。")
    } else if [
        "unrecognized argument",
        "unknown option",
        "no such option",
        "unknown command",
        "unknown flag",
    ]
    .iter()
    .any(|needle| diagnostic.to_ascii_lowercase().contains(needle))
    {
        (ARGUMENT, "程序不接受当前启动参数。")
    } else {
        return error;
    };
    if agent {
        label.into()
    } else {
        format!("{error} {note}")
    }
}

// Credentials normally suppress every failure detail. Allow only a fixed
// host label, never the original string or any free-form suffix.
pub(super) fn credential_failure(mode: Mode, message: &str, token: &str) -> &'static str {
    if mode == Mode::Agent && !message.contains(token) {
        for label in [
            ACP_AUTH,
            ACP_METHOD,
            ACP_VERSION,
            ACP_RESUME,
            ACP_CONFIG,
            HANDSHAKE_TIMEOUT,
            TIMEOUT,
            BROKEN,
            CHANGED,
            MODULE,
            PATH,
            ACCESS,
            ARGUMENT,
            BAD_LINE,
            BAD,
            CLOSED,
        ] {
            if message == label {
                return label;
            }
        }
    }
    HIDDEN
}

pub(crate) fn agent_recovery(message: &str) -> Option<&'static str> {
    Some(match message {
        HANDSHAKE_TIMEOUT => {
            "初始化等待 30 秒后超时。请检查助手是否等待终端输入，并核对 ACP 启动参数和登录状态。"
        }
        ACP_RESUME => "请在本机核对上一轮，再选择需要引用的问答，另开会话。未自动重试。",
        ACP_CONFIG => "设置未获确认，已结束连接。请核对助手的默认设置后另开会话，草稿仍在。",
        ACP_AUTH => {
            "需要登录。临时主目录不会沿用终端登录。若助手支持环境变量，请在连接中配置凭据变量名和密钥。"
        }
        ACP_METHOD | BAD_LINE => {
            "程序未按 ACP 协议响应。请在「连接设置」核对启动参数，或选择对应的 ACP 适配器。"
        }
        ARGUMENT => "程序不接受当前参数。请在「连接设置」填写此版本支持的 ACP 启动参数。",
        ACP_VERSION => "请选择支持 ACP v1 的助手或适配器，并核对其启动参数。",
        BROKEN | BAD => {
            "请先核对文件和已执行步骤，再检查程序能否通过标准输入输出提供 ACP v1。需要适配器的助手应选择适配器程序。"
        }
        MODULE => "缺少运行模块。请补齐依赖，或在「连接设置」改选已安装依赖的程序或适配器。",
        PATH => "请检查启动参数中的文件路径和依赖程序。助手不会继承终端的自定义搜索路径。",
        ACCESS => "请核对程序能否启动、项目目录能否访问，或改选有权使用的程序和目录。",
        TIMEOUT => "请先检查文件和工具记录。若任务只完成了一部分，缩小范围后再发送未完成的步骤。",
        CLOSED => "请先核对上轮结果，再决定是否引用历史问答开启新会话。",
        CHANGED | "连接或程序已变化，请重新保存并授权。" => {
            "请重新选择程序和工作目录，核对连接后再保存。"
        }
        "未找到所选程序"
        | "无法启动已确认的本机程序。"
        | "进程启动失败，请核对系统授权与程序路径。" => {
            "请检查程序是否已安装或移动，并重新选择可执行文件。"
        }
        "未找到工作目录" => "请确认项目文件夹仍在本机，再重新选择工作目录。",
        #[cfg(windows)]
        super::platform::INVALID_EXE => {
            "请检查程序是否已安装或移动，重新选择助手或适配器的可执行文件。"
        }
        #[cfg(windows)]
        super::platform::INVALID_ROOT => "请确认项目文件夹仍可访问，再重新选择工作目录。",
        "未能访问系统凭据库中的工具凭据。请核对授权或重新保存连接。" => {
            "请检查系统凭据库是否可用。密钥应填在连接设置中，切勿粘贴到对话。"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
