use super::*;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
};

#[test]
fn address_contract() {
    for raw in [
        "https://user:pass@site.test",
        "http://@site.test",
        "chrome://version",
        "file:///tmp/read",
        "data:text/html,test",
        "javascript:alert(1)",
        "http://",
        "https:////site.test",
        "https://site.test\\@user.test",
        "http://site.test\n",
    ] {
        assert!(address(raw).is_err(), "{raw}");
    }
    let clean = address("https://example.org:8080/story?token=secret#fragment").unwrap();
    assert_eq!(display_address(&clean), "https://example.org:8080/story");
    fn is_send<T: Send>() {}
    is_send::<Browser>();
}

#[test]
fn reject_malformed_snapshots_and_reused_ids() {
    let row = json!({"label":"示例","editable":true});
    let data = json!({"title":"Demo","url":"http://example.test?private=1","text":"page","truncated":false,"elements":[row]});
    let first = parse_snapshot(data.clone()).unwrap();
    let second = parse_snapshot(data.clone()).unwrap();
    assert_ne!(first.elements[0].id, second.elements[0].id);
    assert!(first.elements[0].id > 0);
    assert_eq!(first.url, "http://example.test/");
    for (field, invalid) in [
        ("title", json!("x".repeat(1025))),
        ("url", json!("file:///tmp/doc")),
        ("text", json!("x".repeat(65537))),
        ("truncated", json!(null)),
        ("elements", json!(vec![row; 65])),
        (
            "elements",
            json!([{"label":"y".repeat(257),"editable":true}]),
        ),
        ("elements", json!([{"label":"next","editable":0}])),
    ] {
        let mut broken = data.clone();
        broken[field] = invalid;
        assert!(parse_snapshot(broken).is_err(), "{field}");
    }
}

pub(crate) struct Site {
    pub(crate) base: String,
    stop: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}
impl Site {
    pub(crate) fn start() -> Self {
        let listen = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listen.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let exit = stop.clone();
        listen.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            while !exit.load(Ordering::Acquire) {
                if let Ok((stream, _)) = listen.accept() {
                    let cancel = exit.clone();
                    thread::spawn(move || serve(stream, &cancel));
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });
        Self {
            base,
            stop,
            server: Some(server),
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.server.take().unwrap().join().unwrap();
    }
}

fn serve(mut stream: TcpStream, stop: &AtomicBool) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut input = [0; 4096];
    let Ok(n) = stream.read(&mut input) else {
        return;
    };
    let request = String::from_utf8_lossy(&input[..n]);
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let dynamic;
    let body = match path {
        "/load-redirect" => {
            "<title>中间页</title><script>location.replace('/next')</script><button>旧按钮</button>"
        }
        path if path.starts_with("/load-cross/") => {
            let port = path["/load-cross/".len()..].parse::<u16>().unwrap();
            dynamic = format!(
                "<title>中间页</title><script>location.replace('http://127.0.0.1:{port}/next')</script>"
            );
            &dynamic
        }
        "/outcomes" => {
            r#"<title>初始页面</title>
            <a href="/no-content">空响应</a>
            <a href="/attachment">附件</a>
            <a href="/unavailable">连接中断</a>
            <a href="/next">继续</a>"#
        }
        "/no-content" => {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
            return;
        }
        "/attachment" => {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=fixture.txt\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest");
            return;
        }
        "/unavailable" => return,
        "/crowded" | "/duplicate-tail" => {
            let mut html = String::from(
                "<title>列表</title><style>button{width:46px;height:20px;padding:0}</style>",
            );
            for index in 0..72 {
                let label = if path == "/duplicate-tail" && index == 70 {
                    0
                } else {
                    index
                };
                html.push_str(&format!(r#"<button aria-label="项目{label}" onclick="document.title='选中{index}'">{index}</button>"#));
            }
            html.push_str(&"<span></span>".repeat(5100));
            dynamic = html;
            &dynamic
        }
        "/too-many" => {
            dynamic = format!(
                "<button>首项</button>{}",
                "<button hidden></button>".repeat(5000)
            );
            &dynamic
        }
        "/hash" => {
            r#"<title>同页</title>
            <a href='#fragment'>锚点</a>
            <script>onhashchange=()=>document.title=location.hash?'已到达':'同页'</script>"#
        }
        "/pending" => {
            r#"<title>初始</title>
            <button onclick="setTimeout(()=>location.assign('/slow'),90)">打开慢页</button>
            <button onclick="location.assign('/slow')">立即跳转</button>
            <button onclick="document.head.appendChild(Object.assign(document.createElement('meta'),{httpEquiv:'refresh',content:'1;url=/slow'}))">计划跳转</button>"#
        }
        "/slow" => {
            thread::sleep(Duration::from_millis(900));
            "<title>已跳转</title><p>新页面</p>"
        }
        "/next" => {
            // Deliberately slower than one UI refresh. Reading the old page
            // before navigation commits would incorrectly report success.
            thread::sleep(Duration::from_millis(425));
            "<title>终点</title><p>Reached the next page</p>"
        }
        path if path.starts_with("/redirector/") => {
            let port = path["/redirector/".len()..].parse::<u16>().unwrap();
            dynamic = format!("<title>中转</title><a href='/redirect/{port}'>中转</a>");
            &dynamic
        }
        path if path.starts_with("/redirect/") => {
            let port = path["/redirect/".len()..].parse::<u16>().unwrap();
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return;
        }
        "/stalled" => {
            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            return;
        }
        "/replace" => {
            "<title>替换</title><button id='original' onclick='this.innerText=\"wrong\"'>原按钮</button><script>setInterval(()=>original.replaceWith(original.cloneNode(true)),100)</script>"
        }
        _ => {
            r#"<!DOCTYPE html><meta charset=utf-8><title>浏览器回归</title>
            <p>合成网页 🐾</p>
            <input type="text" placeholder="填写说明" id="note" value="INPUT_MUST_BE_PRIVATE" oninput="result.innerText=this.value">
            <button onclick="result.innerText = '收到'">确认</button>
            <a href="/next">下一页</a>
            <div id="result"></div>
            <input type="password" placeholder="账号密码" value="secret1">
            <input type="text" autocomplete="one-time-code" placeholder="登录验证码">
            <input type="text" id="apiKey" placeholder="其他字段">
            <input type="file" aria-label="上传">
            <input type="text" placeholder="PIN">
            <input type="password" form="credentials" value="PRIVATE_PASSWORD">
            <form id="credentials"><button>不要提交</button></form>
            <span style="-webkit-text-security:disc">PRIVATE_MASKED</span>
            <textarea placeholder="其他文字">PRIVATE_TEXTAREA</textarea>
            <div contenteditable>PRIVATE_EDITOR</div>
            <button hidden>不应可见</button>
            <button disabled>不可用</button>
            <div style="position:relative;display:inline-block"><button>被遮挡</button><span style="position:absolute;inset:0"></span></div>
            <button>重名</button><button>重名</button>
            <a href="file:///tmp/test">本地文件</a>
            <a href="https://other.invalid">跨域</a>
            <a href="javascript:void(0)">脚本</a>
            <div style='display:none'>PRIVATE_HIDDEN</div>
            <script>const ignored='NEVER_SHARE_SCRIPT';</script>"#
        }
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
}
fn find(snapshot: &Snapshot, label: &str) -> u64 {
    snapshot
        .elements
        .iter()
        .find(|e| e.label == label)
        .unwrap_or_else(|| panic!("missing {label}: {snapshot:?}"))
        .id
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_loopback() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let raw = format!("{}/?token=NOT_IN_ADDRESS#private", site.base);
    let (mut browser, page) = Browser::open(&raw, &cancel).unwrap();
    let profile = browser.pipe.profile().to_path_buf();
    let pid = browser.pipe.pid();
    assert!(profile.is_dir() && !profile.join("DevToolsActivePort").exists());
    assert_eq!(page.url, format!("{}/", site.base));
    assert_eq!(page.title, "浏览器回归");
    assert!(page.text.contains("合成网页 🐾"));
    for private in [
        "INPUT_MUST_BE_PRIVATE",
        "PRIVATE_",
        "NEVER_SHARE_SCRIPT",
        "secret1",
    ] {
        assert!(!page.text.contains(private));
    }
    assert_eq!(
        page.elements
            .iter()
            .map(|e| e.label.as_str())
            .collect::<Vec<_>>(),
        ["填写说明", "确认", "下一页", "其他文字"]
    );
    let stale = find(&page, "确认");
    browser.selection.as_mut().unwrap().loader = "old-loader".into();
    assert_eq!(
        browser.execute(Action::Click(stale), &cancel).unwrap_err(),
        STALE
    );
    let page = browser.execute(Action::Read, &cancel).unwrap();
    assert!(!page.text.contains("收到"));
    let field_id = find(&page, "填写说明");
    assert_eq!(
        browser
            .execute(Action::Click(field_id), &cancel)
            .unwrap_err(),
        STALE
    );
    let page = browser.execute(Action::Read, &cancel).unwrap();
    assert!(
        browser
            .execute(
                Action::Fill(find(&page, "填写说明"), "x".repeat(16385)),
                &cancel
            )
            .is_err()
    );
    let page = browser.execute(Action::Read, &cancel).unwrap();
    assert!(!page.text.contains("xxxx"));
    let data = r#"中文 \'; alert(1); "#;
    let filled = browser
        .execute(Action::Fill(find(&page, "填写说明"), data.into()), &cancel)
        .unwrap();
    assert!(filled.text.contains(data.trim()));
    assert_eq!(
        browser.execute(Action::Click(stale), &cancel).unwrap_err(),
        STALE
    );
    let current = browser.execute(Action::Read, &cancel).unwrap();
    assert!(current.text.contains(data.trim()));
    let clicked = browser
        .execute(Action::Click(find(&current, "确认")), &cancel)
        .unwrap();
    assert!(clicked.text.contains("收到"));
    let next = browser
        .execute(Action::Click(find(&clicked, "下一页")), &cancel)
        .unwrap();
    assert_eq!(next.title, "终点");
    let back = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(back.title, "浏览器回归");
    browser.selection.as_mut().unwrap().expires = Instant::now();
    assert_eq!(
        browser
            .execute(Action::Click(find(&back, "确认")), &cancel)
            .unwrap_err(),
        STALE
    );
    assert_eq!(
        browser
            .execute(Action::Navigate("file:///tmp".into()), &cancel)
            .unwrap_err(),
        INVALID
    );
    let replaced = browser
        .execute(Action::Navigate(format!("{}/replace", site.base)), &cancel)
        .unwrap();
    thread::sleep(Duration::from_millis(400));
    assert_eq!(
        browser
            .execute(Action::Click(find(&replaced, "原按钮")), &cancel)
            .unwrap_err(),
        STALE
    );
    assert!(
        !browser
            .execute(Action::Read, &cancel)
            .unwrap()
            .text
            .contains("wrong")
    );
    let other = Site::start();
    let port = address(&other.base).unwrap().port().unwrap();
    let intermediate = browser
        .execute(
            Action::Navigate(format!("{}/redirector/{port}", site.base)),
            &cancel,
        )
        .unwrap();
    let redirected = browser.execute(Action::Click(find(&intermediate, "中转")), &cancel);
    assert!(redirected.unwrap_err().contains(OTHER_ORIGIN));
    assert!(browser.selection.is_none());
    assert_eq!(
        browser.execute(Action::Read, &cancel).unwrap_err(),
        OTHER_ORIGIN
    );
    let redirect = format!("{}/redirect/{port}", site.base);
    assert_eq!(
        browser
            .execute(Action::Navigate(redirect), &cancel)
            .unwrap_err(),
        OTHER_ORIGIN
    );
    assert_eq!(
        browser.execute(Action::Read, &cancel).unwrap_err(),
        OTHER_ORIGIN
    );
    let approved = browser
        .execute(Action::Navigate(other.base.clone()), &cancel)
        .unwrap();
    assert_eq!(approved.title, "浏览器回归");
    assert!(browser.is_alive());
    let start = Instant::now();
    drop(browser);
    assert_clean(pid, &profile);
    eprintln!("normal drop {:?}", start.elapsed());
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_control_limit_and_tail_ambiguity() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, page) = Browser::open(&format!("{}/crowded", site.base), &cancel).unwrap();
    assert!(page.truncated);
    assert_eq!(page.elements.len(), 64);
    assert!(!page.elements.iter().any(|e| e.label == "项目64"));
    let page = browser
        .execute(Action::Click(find(&page, "项目63")), &cancel)
        .unwrap();
    assert_eq!(page.title, "选中63");
    let page = browser
        .execute(
            Action::Navigate(format!("{}/duplicate-tail", site.base)),
            &cancel,
        )
        .unwrap();
    assert!(page.truncated);
    assert!(!page.elements.iter().any(|e| e.label == "项目0"));
    let page = browser
        .execute(Action::Click(find(&page, "项目5")), &cancel)
        .unwrap();
    assert_eq!(page.title, "选中5");
    let incomplete = browser
        .execute(Action::Navigate(format!("{}/too-many", site.base)), &cancel)
        .unwrap();
    assert!(incomplete.truncated && incomplete.elements.is_empty());
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_same_document_navigation_and_back() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, page) = Browser::open(&format!("{}/hash", site.base), &cancel).unwrap();
    let next = browser
        .execute(Action::Click(find(&page, "锚点")), &cancel)
        .unwrap();
    assert_eq!(next.title, "已到达");
    let back = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(back.title, page.title);
    let other = Site::start();
    browser
        .execute(Action::Navigate(format!("{}/", other.base)), &cancel)
        .unwrap();
    assert_eq!(browser.scope, other.base);
    // Cancellation before a pipe write does not retire the session. A
    // rejected history target must not change the approved origin.
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        browser
            .after_action(Some((-1, site.base.clone())), &Deadline::new(&cancelled))
            .unwrap_err(),
        CANCELLED
    );
    assert_eq!(browser.scope, other.base);
    assert_eq!(
        browser.execute(Action::Read, &cancel).unwrap().url,
        format!("{}/", other.base)
    );
    let returned = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(returned.title, page.title);
    assert_eq!(browser.scope, site.base);
    // A synthetic id can never commit. A timeout *during* a CDP request
    // retires the pipe, so don't depend on another command being safe.
    let deadline = Deadline {
        cancel: &cancel,
        until: Instant::now() + Duration::from_millis(90),
    };
    assert_eq!(
        browser
            .after_action(Some((-1, other.base.clone())), &deadline)
            .unwrap_err(),
        TIMEOUT
    );
    assert_eq!(browser.scope, site.base);
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_commit_loading_redirect_and_cross_origin() {
    let site = Site::start();
    let other = Site::start();
    let stop = AtomicBool::new(false);
    let redirect = format!("{}/load-redirect", site.base);
    let (mut browser, first) = Browser::open(&redirect, &stop).unwrap();
    assert_eq!(first.title, "终点");
    assert!(first.elements.is_empty());
    let again = browser.execute(Action::Navigate(redirect), &stop).unwrap();
    assert_eq!(again.title, "终点");
    assert_eq!(
        browser.execute(Action::Read, &stop).unwrap().url,
        format!("{}/next", site.base)
    );
    let port = address(&other.base).unwrap().port().unwrap();
    let cross = format!("{}/load-cross/{port}", site.base);
    assert_eq!(
        browser.execute(Action::Navigate(cross), &stop).unwrap_err(),
        OTHER_ORIGIN
    );
    assert!(browser.selection.is_none());
    assert_eq!(
        browser.execute(Action::Read, &stop).unwrap_err(),
        OTHER_ORIGIN
    );
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_commit_direct_rejection_retains_current_scope() {
    let site = Site::start();
    let other = Site::start();
    let stop = AtomicBool::new(false);
    let (mut browser, first) = Browser::open(&format!("{}/outcomes", site.base), &stop).unwrap();
    for path in ["attachment", "no-content"] {
        let target = format!("{}/{path}", other.base);
        let err = browser
            .execute(Action::Navigate(target), &stop)
            .unwrap_err();
        assert!(err.contains("网页未成功打开"), "{err}");
        assert!(!browser.approved.contains(&other.base));
        assert!(browser.selection.is_none());
        let page = browser.execute(Action::Read, &stop).unwrap();
        assert_eq!(page.title, first.title);
        assert_ne!(find(&first, "继续"), find(&page, "继续"));
    }
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_commit_click_204_or_attachment_is_not_a_success() {
    let site = Site::start();
    let stop = AtomicBool::new(false);
    let (mut browser, first) = Browser::open(&format!("{}/outcomes", site.base), &stop).unwrap();
    for label in ["空响应", "附件"] {
        let page = browser.execute(Action::Read, &stop).unwrap();
        let err = browser
            .execute(Action::Click(find(&page, label)), &stop)
            .unwrap_err();
        assert!(err.contains("网页未成功打开"), "{err}");
        assert!(browser.selection.is_none());
        let read = browser.execute(Action::Read, &stop).unwrap();
        assert_eq!(read.title, first.title);
        assert_ne!(find(&read, label), find(&page, label));
    }
    let read = browser.execute(Action::Read, &stop).unwrap();
    assert_eq!(
        browser
            .execute(Action::Click(find(&read, "继续")), &stop)
            .unwrap()
            .title,
        "终点"
    );
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_commit_error_page_is_never_read() {
    let site = Site::start();
    let stop = AtomicBool::new(false);
    let raw = format!("{}/outcomes", site.base);
    let (mut browser, first) = Browser::open(&raw, &stop).unwrap();
    let err = browser
        .execute(Action::Click(find(&first, "连接中断")), &stop)
        .unwrap_err();
    assert!(err.contains("网页未成功打开"), "{err}");
    assert!(browser.selection.is_none());
    let e = browser.execute(Action::Read, &stop).unwrap_err();
    assert!(e.contains("网页未成功打开"), "{e}");
    assert_eq!(
        browser.execute(Action::Navigate(raw), &stop).unwrap().title,
        first.title
    );
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_slow_commit_never_exposes_the_old_selection() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, page) = Browser::open(&format!("{}/pending", site.base), &cancel).unwrap();
    for label in ["打开慢页", "立即跳转", "计划跳转"] {
        let start = Instant::now();
        let current = browser.execute(Action::Read, &cancel).unwrap();
        let next = browser
            .execute(Action::Click(find(&current, label)), &cancel)
            .unwrap();
        eprintln!("slow page {:?}", start.elapsed());
        assert_eq!(next.title, "已跳转");
        assert!(next.elements.is_empty());
        // A short meta refresh replaces the previous history entry.
        if label != "计划跳转" {
            let back = browser.execute(Action::Back, &cancel).unwrap();
            assert_eq!(back.title, page.title);
        }
    }
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_minimized_window_refuses_reads_and_actions() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, page) = Browser::open(&site.base, &cancel).unwrap();
    let d = Deadline::new(&cancel);
    let win = browser
        .call("Browser.getWindowForTarget", json!({}), &d)
        .unwrap();
    let resize = |browser: &mut Browser, state: &str| {
        browser
            .pipe
            .request(
                None,
                "Browser.setWindowBounds",
                json!({"windowId":win["windowId"],"bounds":{"windowState":state}}),
                &d,
            )
            .unwrap();
        thread::sleep(Duration::from_millis(100));
    };
    resize(&mut browser, "minimized");
    let click = browser.execute(Action::Click(find(&page, "确认")), &cancel);
    let read = browser.execute(Action::Read, &cancel);
    resize(&mut browser, "normal");
    let visible = browser.execute(Action::Read, &cancel).unwrap();
    assert!(!visible.text.contains("收到"));
    assert!(click.unwrap_err().contains("可见"));
    assert!(read.unwrap_err().contains("可见"));
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_cancel_navigation() {
    let site = Site::start();
    let cancel = Arc::new(AtomicBool::new(false));
    let (mut browser, _) = Browser::open(&site.base, &cancel).unwrap();
    let profile = browser.pipe.profile().to_path_buf();
    let pid = browser.pipe.pid();
    let flag = cancel.clone();
    let timer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        flag.store(true, Ordering::Release);
    });
    let start = Instant::now();
    assert_eq!(
        browser
            .execute(Action::Navigate(format!("{}/stalled", site.base)), &cancel)
            .unwrap_err(),
        CANCELLED
    );
    assert!(!browser.is_alive());
    drop(browser);
    timer.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_clean(pid, &profile);
    eprintln!("cancel incl. trigger delay {:?}", start.elapsed());
}

fn assert_clean(pid: u32, profile: &std::path::Path) {
    assert!(!profile.exists(), "temporary profile still exists");
    assert!(pid > 1 && pid <= i32::MAX as u32);
    // SAFETY: signal zero only checks for existence. This is the exact
    // child PID returned by the test-only worker handshake.
    #[cfg(unix)]
    {
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::*,
        };
        // SAFETY: synchronize only the freshly returned test PID.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                let result = WaitForSingleObject(h, 0);
                CloseHandle(h);
                assert_eq!(result, WAIT_OBJECT_0);
            }
        }
    }
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_timeout() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, _) = Browser::open(&site.base, &cancel).unwrap();
    let profile = browser.pipe.profile().to_path_buf();
    let pid = browser.pipe.pid();
    let start = Instant::now();
    let d = Deadline {
        until: start + Duration::from_millis(250),
        cancel: &cancel,
    };
    let url = address(&format!("{}/stalled", site.base)).unwrap();
    assert_eq!(browser.navigate(url, &d).unwrap_err(), TIMEOUT);
    assert!(!browser.is_alive());
    drop(browser);
    assert_clean(pid, &profile);
    assert!(start.elapsed() < Duration::from_secs(3));
    eprintln!("timeout incl. 250ms deadline {:?}", start.elapsed());
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, only uses isolated synthetic loopback pages"]
fn chrome_pipe_browser_exit() {
    let site = Site::start();
    let cancel = AtomicBool::new(false);
    let (mut browser, _) = Browser::open(&site.base, &cancel).unwrap();
    let profile = browser.pipe.profile().to_path_buf();
    let pid = browser.pipe.pid();
    let start = Instant::now();
    // Browser exits on its own before the application releases the session.
    let _ = browser
        .pipe
        .request(None, "Browser.close", json!({}), &Deadline::new(&cancel));
    while browser.is_alive() && start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!browser.is_alive());
    assert!(browser.execute(Action::Read, &cancel).is_err());
    drop(browser);
    assert_clean(pid, &profile);
    eprintln!("Chrome exit {:?}", start.elapsed());
}

#[test]
#[ignore = "requires an installed system Chrome or Chromium, deliberately exits the synthetic owner without Drop"]
fn chrome_pipe_owner_loss() {
    const TEST: &str = "browser::tests::chrome_pipe_owner_loss";
    if std::env::args_os().nth(2).is_some_and(|s| s == TEST)
        && std::env::var_os("CMSPARK_TEST_EXIT_OWNER").is_some()
    {
        let site = Site::start();
        let cancel = AtomicBool::new(false);
        let (browser, _) = Browser::open(&site.base, &cancel).unwrap();
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "\nTEST_OWNER {} {}",
            browser.pipe.pid(),
            browser.pipe.profile().display()
        )
        .unwrap();
        out.flush().unwrap();
        // No Drop, no Browser.close, no explicit socket shutdown.
        std::process::exit(0);
    }
    let owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--ignored", "--nocapture"])
        .env("CMSPARK_TEST_EXIT_OWNER", "yes")
        .output()
        .unwrap();
    assert!(
        owner.status.success(),
        "{:?}",
        String::from_utf8_lossy(&owner.stderr)
    );
    let start = Instant::now();
    let stdout = String::from_utf8(owner.stdout).unwrap();
    let (pid, path) = stdout
        .lines()
        .find_map(|s| s.strip_prefix("TEST_OWNER "))
        .unwrap()
        .split_once(' ')
        .unwrap();
    let profile = std::path::Path::new(path);
    while profile.exists() && start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_clean(pid.parse().unwrap(), profile);
    eprintln!("owner loss {:?}", start.elapsed());
}

#[test]
fn reject_worker_without_parent_sockets() {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "browser::worker::internal_worker", "--ignored"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
        .status;
    assert_eq!(status.code(), Some(1));
}

#[test]
#[ignore = "requires the supported system Chrome/Chromium in a disposable test environment"]
fn private_chrome_handshake_and_shutdown() {
    let mut pipe = Pipe::launch().unwrap();
    let pid = pipe.pid();
    let profile = pipe.profile().to_path_buf();
    let stop = AtomicBool::new(false);
    let reply = pipe
        .request(None, "Browser.getVersion", json!({}), &Deadline::new(&stop))
        .unwrap();
    assert!(
        reply["protocolVersion"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    drop(pipe);
    assert_clean(pid, &profile);
}
