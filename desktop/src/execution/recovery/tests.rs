use super::*;

#[test]
fn launch_diagnostics_never_echo_stderr_or_turn_warnings_into_a_login_prompt() {
    for (reported, expected) in [
        ("ModuleNotFoundError", MODULE),
        ("Cannot find module", MODULE),
        ("command not found", PATH),
        ("Permission denied", ACCESS),
        ("unknown option", ARGUMENT),
        ("Error: Unknown option --cmspark-invalid-option", ARGUMENT),
        ("No such option", ARGUMENT),
        ("Authentication required", BROKEN),
    ] {
        let stderr = format!("{reported}: private fixture detail");
        let message = diagnose(BROKEN.into(), &stderr, true);
        assert_eq!(message, expected);
        let hint = agent_recovery(&message).unwrap();
        assert!(!hint.contains("private") && !hint.contains("密钥"));
        for primary in [TIMEOUT, ACP_AUTH, ACP_METHOD, ACP_VERSION, "未批准本次读取"] {
            assert_eq!(diagnose(primary.into(), &stderr, true), primary);
        }
    }
    assert_eq!(
        diagnose(BROKEN.into(), "Cannot find module private", false),
        format!("{BROKEN} 请检查程序的虚拟环境与模块依赖。")
    );
}

#[test]
fn credentialed_agent_only_exposes_fixed_labels_and_never_sensitive_suffixes() {
    assert_eq!(
        credential_failure(Mode::Agent, ACP_AUTH, "private"),
        ACP_AUTH
    );
    assert_eq!(credential_failure(Mode::Agent, ACP_VERSION, "ACP"), HIDDEN);
    assert_eq!(credential_failure(Mode::Call, ACP_AUTH, "private"), HIDDEN);
    let unknown = format!("{ACP_AUTH} private");
    assert_eq!(credential_failure(Mode::Agent, &unknown, "other"), HIDDEN);
    assert!(agent_recovery(&unknown).is_none());
    assert!(agent_recovery(HIDDEN).is_none());
}

#[test]
fn next_steps_distinguish_setup_execution_and_permission_expiry() {
    for (message, step) in [
        (ACP_AUTH, "临时主目录"),
        (ACP_METHOD, "适配器"),
        (BAD_LINE, "未按 ACP 协议响应"),
        (ARGUMENT, "启动参数"),
        (MODULE, "补齐依赖"),
        (ACP_VERSION, "ACP v1"),
        ("未找到所选程序", "可执行文件"),
        ("未找到工作目录", "项目文件夹"),
        (TIMEOUT, "未完成"),
        (HANDSHAKE_TIMEOUT, "登录"),
        (ACP_RESUME, "另开会话"),
        (CLOSED, "核对上轮结果"),
        #[cfg(windows)]
        (super::super::platform::INVALID_EXE, "可执行文件"),
        #[cfg(windows)]
        (super::super::platform::INVALID_ROOT, "项目文件夹"),
    ] {
        assert!(agent_recovery(message).unwrap().contains(step));
    }
    for message in [
        "已停止。",
        "确认已超时，请再次核对。",
        "未批准本次读取或确认已超时，已停止。请核对已执行的步骤。",
        "服务拒绝了请求或报告错误。",
    ] {
        assert!(agent_recovery(message).is_none());
    }
}
