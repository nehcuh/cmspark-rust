//! Exercise the shipping supervisor path, never the cfg(test) headless worker.
//! Standalone example only. The site and all the page's resources are synthetic.
#[cfg(all(target_os = "macos", not(test)))]
pub mod browser;
#[cfg(all(target_os = "macos", not(test)))]
fn main() {
    use browser::{Action, Browser, Snapshot};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::atomic::AtomicBool,
        thread,
        time::Duration,
    };

    fn control(snapshot: &Snapshot, label: &str) -> u64 {
        snapshot
            .elements
            .iter()
            .find(|x| x.label == label)
            .expect("missing synthetic control")
            .id
    }

    browser::run_worker_if_requested();
    let site = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", site.local_addr().unwrap());
    thread::spawn(move || {
        for stream in site.incoming().flatten() {
            thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut request = BufReader::new(stream);
                let mut line = String::new();
                if request.read_line(&mut line).is_err() {
                    return;
                }
                let body = if line.starts_with("GET /end ") {
                    thread::sleep(Duration::from_millis(400));
                    "<title>End</title><p>done</p>"
                } else if line.starts_with("GET /?test=1 ") {
                    r#"<!doctype html><meta charset="utf-8"><title>CMspark Browser Test</title>
                       <input type="text" placeholder="说明" value="private" oninput="document.querySelector('p').textContent=this.value">
                       <input type="password" placeholder="password" value="private">
                       <p>local test</p><a href="/end">完成测试</a>"#
                } else {
                    ""
                };
                let _ = write!(
                    request.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    let stop = AtomicBool::new(false);
    let raw = format!("{origin}/?test=1#fragment");
    let (mut chrome, start) = Browser::open(&raw, &stop).unwrap();
    assert_eq!(start.url, format!("{origin}/"));
    assert_eq!(start.elements.len(), 2);
    assert!(!start.text.contains("private"));
    let read = chrome.execute(Action::Read, &stop).unwrap();
    let edited = chrome
        .execute(
            Action::Fill(control(&read, "说明"), "本机测试".into()),
            &stop,
        )
        .unwrap();
    assert!(edited.text.contains("本机测试"));
    let end = chrome
        .execute(Action::Click(control(&edited, "完成测试")), &stop)
        .unwrap();
    assert_eq!(end.title, "End");
    let back = chrome.execute(Action::Back, &stop).unwrap();
    assert_eq!(back.title, start.title);
    let again = chrome.execute(Action::Navigate(raw), &stop).unwrap();
    assert_eq!(again.title, start.title);
    drop(chrome);
    println!(
        "PASS visible Chrome, release supervisor, loopback query, bounded reads, fill, delayed navigation and back"
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {
    panic!("This check requires Google Chrome on macOS");
}
