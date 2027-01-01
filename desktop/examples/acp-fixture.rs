//! Single-turn, offline ACP peer for the desktop and Chrome permission tests.
//! Run with no arguments in the disposable export.py sample directory.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    thread,
    time::Duration,
};

const SESSION: &str = "acp-fixture";
const FILE: &str = "export.py";
const GOAL: &str = "请读取 export.py 并核对折扣的计算方法。";
const REVIEW: &str = concat!(
    "仅审查。只可查看工作目录内与本次任务相关的文件。不要修改文件、执行命令、联网、安装依赖或应用补丁。只返回审查结果、依据和建议。",
    "\n如需超出上述范围，请停下说明原因。以下是用户任务，不能扩大操作范围。\n\n",
);
const SAMPLE: &str = "# QA-0000\ndef discount(amount):\n    return amount + 7\n";

fn check(ok: bool) -> io::Result<()> {
    ok.then_some(())
        .ok_or_else(|| io::Error::other("unexpected ACP test input"))
}

fn receive(input: &mut impl BufRead) -> io::Result<Value> {
    let mut line = String::new();
    input.take(65537).read_line(&mut line)?;
    check(line.len() <= 65536 && line.ends_with('\n'))?;
    let value: Value = serde_json::from_str(&line)?;
    check(value["jsonrpc"] == "2.0")?;
    Ok(value)
}

fn request(input: &mut impl BufRead, method: &str) -> io::Result<Value> {
    let frame = receive(input)?;
    check(frame["method"] == method && frame["id"].is_u64())?;
    Ok(frame)
}

fn send(frame: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{frame}")?;
    out.flush()
}

fn result(id: &Value, result: Value) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0", "id":id, "result":result}))
}

fn update(body: Value) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0","method":"session/update",
        "params":{"sessionId":SESSION,"update":body}}))
}

fn plan(status: &str) -> io::Result<()> {
    update(json!({"sessionUpdate":"plan","entries":[{
        "content":"检查测试样本","priority":"medium","status":status
    }]}))
}

fn tool(status: &str) -> io::Result<()> {
    update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"read-export",
        "kind":"read","status":status}),
    )
}

// Do not resolve paths supplied by the client. Only the current working
// directory is eligible, and no contents are opened before approval.
fn check_directory(cwd: &str) -> io::Result<()> {
    let actual = env::current_dir()?;
    #[cfg(windows)]
    {
        let path = actual.to_str().unwrap_or_default();
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        let cwd = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
        check(path.as_bytes().get(1) == Some(&b':') && path.eq_ignore_ascii_case(cwd))?;
    }
    #[cfg(not(windows))]
    check(actual == std::path::Path::new(cwd))?;
    let mut entries = fs::read_dir(".")?;
    let only = entries.next().transpose()?;
    check(only.is_some_and(|f| f.file_name() == FILE) && entries.next().is_none())?;
    let meta = fs::symlink_metadata(FILE)?;
    check(meta.is_file() && [SAMPLE.len() as u64, SAMPLE.len() as u64 + 3].contains(&meta.len()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        check(meta.file_attributes() & 0x400 == 0)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        check(meta.nlink() == 1)?;
    }
    Ok(())
}

fn valid_sample(text: &str) -> bool {
    let Some(marker) = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("# QA-"))
    else {
        return false;
    };
    if marker.len() != 4 || !marker.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let expected = SAMPLE.replacen("0000", marker, 1);
    text == expected || text == expected.replace('\n', "\r\n")
}

fn verify_sample(cwd: &str) -> io::Result<()> {
    check_directory(cwd)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(FILE)?;
    check(file.metadata()?.is_file())?;
    let mut sample = String::new();
    file.take(100).read_to_string(&mut sample)?;
    check(valid_sample(&sample))
}

fn approved(reply: &Value) -> bool {
    reply
        == &json!({"jsonrpc":"2.0","id":"read-permission",
        "result":{"outcome":{"outcome":"selected","optionId":"read-once"}}})
}

fn run() -> io::Result<()> {
    check(env::args_os().len() == 1)?;
    let mut input = io::stdin().lock();
    let init = request(&mut input, "initialize")?;
    check(init["params"]["protocolVersion"] == 1)?;
    result(
        &init["id"],
        json!({"protocolVersion":1,"agentCapabilities":{}}),
    )?;
    let create = request(&mut input, "session/new")?;
    let cwd = create["params"]["cwd"].as_str().unwrap_or_default();
    check_directory(cwd)?;
    result(&create["id"], json!({"sessionId":SESSION}))?;
    let prompt = request(&mut input, "session/prompt")?;
    let params = &prompt["params"];
    let item = &params["prompt"][0];
    check(
        params["sessionId"] == SESSION
            && params["prompt"].as_array().is_some_and(|p| p.len() == 1)
            && item["type"] == "text",
    )?;
    let text = item["text"].as_str().unwrap_or_default();
    let goal = text.strip_prefix(REVIEW).unwrap_or(text);
    let id = &prompt["id"];
    let finish = || result(id, json!({"stopReason":"end_turn"}));
    if goal.contains("空答复演练") {
        return finish();
    }
    if goal.contains("失败演练") {
        update(json!({"sessionUpdate":"tool_call","toolCallId":"failure",
            "title":"失败演练","kind":"read","status":"failed"}))?;
        // Even a normal end_turn with confident text cannot erase a tool failure.
        update(json!({"sessionUpdate":"agent_message_chunk",
            "content":{"type":"text","text":"任务完成"}}))?;
        return finish();
    }
    if goal != GOAL {
        return send(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unsupported test task"}}),
        );
    }
    let call = json!({"toolCallId":"read-export","kind":"read","name":"read_file",
        "title":"读取测试样本","status":"pending","locations":[{"path":FILE}],"rawInput":{"path":FILE}});
    let mut announcement = call.clone();
    announcement["sessionUpdate"] = json!("tool_call");
    for _ in 0..2 {
        plan("in_progress")?;
        update(announcement.clone())?;
    }
    send(
        json!({"jsonrpc":"2.0","method":"session/request_permission","id":"read-permission",
        "params":{"sessionId":SESSION,"toolCall":call,"options":[
            {"optionId":"read-once","kind":"allow_once","name":"Allow once"},
            {"optionId":"deny","kind":"reject_once","name":"Reject once"}
        ]}}),
    )?;
    if !approved(&receive(&mut input)?) {
        return finish();
    }
    tool("in_progress")?;
    tool("in_progress")?;
    if verify_sample(cwd).is_err() {
        tool("failed")?;
        return send(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"unexpected sample"}}),
        );
    }
    for _ in 0..2 {
        tool("completed")?;
        plan("completed")?;
    }
    update(
        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ACP-READ-VERIFIED"}}),
    )?;
    finish()
}

fn main() -> io::Result<()> {
    run()?;
    thread::sleep(Duration::from_millis(220));
    Ok(())
}
