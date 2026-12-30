use super::{Endpoint, NO_SOURCE, Turn, execute, tools};
use crate::inference;
use crate::inference::tool_fixture::{call, response, serve};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};

const LINKS: &str = r#"
<div class="result"><a class="result__a" href="https://bad.local/private">LAN</a></div>
<div class="result"><a class="result__a" href="https://example.org/old">旧公告</a></div>
<div class="result"><a class="result__a" href="https://example.org/new">官网公告</a></div>
"#;
const ARTICLE: &str = r#"<html><title>公告页</title><main>官方通知：本周六的开馆时间调整为上午九点半，周日下午三点闭馆。请按公告日期核对适用范围。<span hidden>PRIVATE</span></main></html>"#;

fn endpoint() -> Endpoint {
    Endpoint::local("http://127.0.0.1:1234/v1", "").unwrap()
}

#[test]
fn only_a_transient_unfinished_read_can_be_offered_again_once_in_the_same_attempt() {
    let ep = endpoint();
    for retry in [None, Some(super::net::READ_TIMEOUT), Some("HTTP 403")] {
        let mut turn = Turn {
            retry_interrupted_read: true,
            ..Default::default()
        };
        let mut requests = 0;
        let mut fetch = |page: &super::Page| {
            if !page.search_page() {
                requests += 1;
                if requests == 1 {
                    return Err(super::net::READ_TIMEOUT.to_owned());
                }
                if let Some(error) = retry {
                    return Err(error.to_owned());
                }
            }
            Ok(super::FetchedPage {
                html: if page.search_page() { LINKS } else { ARTICLE }.into(),
                final_page: page.clone(),
                fetched_at: chrono::Local::now().fixed_offset(),
            })
        };
        turn.invoke(
            "web_search",
            json!({"query":"城市图书馆"}),
            &ep,
            &mut fetch,
            &mut |_| {},
        );
        let mut read = |turn: &mut Turn| {
            turn.invoke("web_read", json!({"id":1}), &ep, &mut fetch, &mut |_| {})
        };
        assert_eq!(read(&mut turn)["success"], false);
        assert_eq!(turn.reading_options()["available_ids"], json!([1, 2]));
        assert_eq!(read(&mut turn)["success"], retry.is_none());
        assert_eq!(turn.reading_options()["available_ids"], json!([2]));
        assert_eq!(read(&mut turn)["success"], false);
        assert_eq!(requests, 2);
        assert_eq!(turn.reads, 2);
        assert_eq!(
            !turn.retry_reads.is_empty(),
            retry == Some(super::net::READ_TIMEOUT)
        );
    }
}

#[test]
fn resume_offers_only_unfinished_reads_and_never_resets_the_budget() {
    use super::recovery::Attempt;
    let ep = endpoint();
    let slot: Arc<std::sync::OnceLock<super::Checkpoint>> = Arc::default();
    let mut attempt = Attempt {
        slot: Some(slot.clone()),
        ..Default::default()
    };
    let mut turn = Turn::default();
    let mut fetch = |page: &super::Page| {
        let html = if page.search_page() {
            LINKS
        } else if page.path() == "/old" {
            return Err(super::net::READ_TIMEOUT.to_owned());
        } else {
            ARTICLE
        };
        Ok(super::FetchedPage {
            html: html.into(),
            final_page: page.clone(),
            fetched_at: chrono::Local::now().fixed_offset(),
        })
    };
    for (name, args) in [
        ("web_search", json!({"query":"城市图书馆"})),
        ("web_read", json!({"id":1})),
        ("web_read", json!({"id":2})),
    ] {
        attempt.capture(&turn.invoke(name, args, &ep, &mut fetch, &mut |_| {}));
    }
    assert_eq!(turn.reading_options()["read_ids"], json!([2]));
    attempt.turn = Some(turn);
    assert!(attempt.interrupt(inference::CANCELLED).is_none());
    assert!(
        attempt
            .interrupt("请检查模型服务的 API Key 和访问权限")
            .is_none()
    );
    assert!(slot.get().is_none());
    assert!(attempt.interrupt(inference::TIMED_OUT).is_some());
    let saved = slot.get().unwrap();
    assert!(saved.can_read_more());
    for more in [false, true] {
        let mut next = Attempt {
            slot: Some(Default::default()),
            resume: saved.plan(more),
            ..Default::default()
        };
        let mut restored = Turn::default();
        let note = next
            .restore(&ep, &mut restored, &mut |_| {})
            .unwrap()
            .unwrap();
        assert_eq!(note.contains("旧公告"), more);
        assert!(note.contains("九点半"));
        assert!(!note.contains("PRIVATE"));
        assert_eq!(restored.reads, 2);
        assert_eq!(restored.reading_options()["available_ids"], json!([1]));
        assert_eq!(restored.reading_options()["can_search"], false);
        assert_eq!(
            restored.invoke(
                "web_read",
                json!({"id":2}),
                &ep,
                &mut |_| panic!("read twice"),
                &mut |_| {}
            )["success"],
            false
        );
    }
}

#[test]
fn relation_check_follows_the_first_read_once_without_an_extra_round() {
    let (base, server) = serve(4, |round, req| {
        let ms = req["messages"].as_array().unwrap();
        let notes = ms
            .iter()
            .filter(|m| m["content"] == super::RELATION_CHECK)
            .count();
        assert_eq!(notes, usize::from(round >= 3));
        if round == 3 {
            assert!(
                ms[ms.len() - 2]["content"]
                    .as_str()
                    .unwrap()
                    .contains("错峰预约")
            );
            assert_eq!(ms.last().unwrap()["content"], super::RELATION_CHECK);
        }
        let c = match round {
            1 => call("q", "web_search", json!({"query":"图书馆 排队"})),
            2 => call("a", "web_read", json!({"id":1})),
            3 => call("b", "web_read", json!({"id":2})),
            _ => return response(Some("错峰预约 [1] [2]。"), vec![], 5, 1),
        };
        response(None, vec![c], 5, 1)
    });
    let ep = Endpoint::local(&base, "").unwrap();
    let (answer,_) = execute(&ep,"m",vec![
        json!({"role":"system","content":"日期"}),
        json!({"role":"user","content":"查两篇公告，图书馆用什么机制减少排队？"})
    ],Arc::new(AtomicBool::new(false)),|p|Ok(if p.search_page(){LINKS}else{"<main>图书馆采用错峰预约，减少到馆时排队等候的时间，工作日和周末都适用。具体开放时间以当日公告为准。</main>"}.to_owned())).unwrap();
    server.join().unwrap();
    assert!(answer.starts_with("错峰预约"));
}

// This follows both observed failure sequences without storing user queries or provider data.
#[test]
fn public_answer_survives_rejected_calls_and_the_last_round() {
    for (end, final_text) in [(7, "开馆时间是九点半 [2]。"), (8, "周六九点半 [2]。")]
    {
        let (base, server) = serve(end, move |round, req| {
            let bad = || call("bad", "web_search", json!({"query": "重复"}));
            let read = || call("page", "web_read", json!({"id":2}));
            if round == end {
                assert!(
                    req.get("tools").is_none(),
                    "must reserve a tool-free answer"
                );
                assert!(req.to_string().contains("九点半"));
                return response(Some(final_text), vec![], 5, 2);
            }
            let calls = match round {
                1 | 2 => vec![call("bad", "web_search", json!({"keyword":"开馆时间"}))],
                3 => vec![call("search", "web_search", json!({"query":"开馆 时间"}))],
                4 if end == 7 => vec![read()],
                4 => vec![bad()],
                5 if end == 8 => vec![read()],
                6 if end == 8 => vec![call("also", "web_read", json!({"id":1}))],
                _ => vec![bad()],
            };
            response(Some("还在查阅"), calls, 5, 2)
        });
        let ep = Endpoint::local(&base, "").unwrap();
        let mut net = 0;
        let (text, usage) = execute(
            &ep,
            "m",
            vec![
                json!({"role":"system","content":"日期"}),
                json!({"role":"user","content":"查图书馆这周六开馆时间"}),
            ],
            Arc::new(AtomicBool::new(false)),
            |_| {
                net += 1;
                Ok(if net == 1 { LINKS } else { ARTICLE }.into())
            },
        )
        .unwrap();
        server.join().unwrap();
        assert!(text.starts_with(final_text) && text.contains("https://example.org/new"));
        assert_eq!(net, if end == 7 { 2 } else { 3 });
        assert_eq!(usage.unwrap().input, end as u64 * 5);
    }
}

#[test]
fn research_rejected_batch_keeps_options_and_final_proposals_cannot_dispatch() {
    for bogus_call in [true, false] {
        let (base, server) = serve(6, move |round, req| {
            let read = |id, n| call(id, "web_read", json!({"id":n}));
            let last = req["messages"].as_array().unwrap().last().unwrap();
            let calls = match round {
                1 => vec![call("q", "web_search", json!({"query":"图书馆 时间"}))],
                2 => {
                    let data: Value =
                        serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                    assert_eq!(data["reading_options"]["available_ids"], json!([1, 2]));
                    assert_eq!(data["reading_options"]["can_search"], false);
                    vec![read("r", 1), read("again", 1)]
                }
                3 => {
                    let rejected: Value =
                        serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                    assert!(
                        rejected["message"]
                            .as_str()
                            .unwrap()
                            .contains("\"available_ids\":[1,2]")
                    );
                    vec![read("r2", 2)]
                }
                4 | 5 => vec![read("repeat", 2)],
                _ => {
                    assert!(req.get("tools").is_none());
                    if bogus_call {
                        vec![read("forbidden", 1)]
                    } else {
                        vec![]
                    }
                }
            };
            response(Some("不能采纳的内容 [1]"), calls, 4, 1)
        });
        let mut requests = 0;
        let (text, _) = execute(
            &Endpoint::local(&base, "").unwrap(),
            "m",
            vec![
                json!({"role":"system","content":"日期"}),
                json!({"role":"user","content":"查图书馆开馆时间"}),
            ],
            Arc::new(AtomicBool::new(false)),
            |page| {
                requests += 1;
                if requests == 1 {
                    return Ok(LINKS.into());
                }
                assert_eq!(page.url(), "https://example.org/new");
                Ok(ARTICLE.into())
            },
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(requests, 2);
        assert!(text.contains("https://example.org/new") && text.contains("已读取"));
        assert!(!text.contains("不能采纳") && !text.contains("[1]"));
    }
}

#[test]
fn malformed_public_arguments_do_not_imply_that_user_denied_access() {
    let (base, server) = serve(3, |round, req| {
        if round > 1 {
            let last = req["messages"].as_array().unwrap().last().unwrap();
            let data: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
            assert!(data["message"].as_str().unwrap().contains("query"));
        }
        response(
            None,
            vec![call("bad", "web_search", json!({"keywords":"图书馆"}))],
            3,
            1,
        )
    });
    let error = execute(
        &Endpoint::local(&base, "").unwrap(),
        "m",
        vec![
            json!({"role":"system","content":"日期"}),
            json!({"role":"user","content":"查图书馆开馆时间"}),
        ],
        Arc::new(AtomicBool::new(false)),
        |_| panic!("no search allowed"),
    )
    .unwrap_err();
    server.join().unwrap();
    assert!(error.contains("公开搜索请求") && !error.contains("授权"));
}

#[test]
fn model_selects_a_non_first_result_for_a_followup_and_only_real_reads_are_cited() {
    let (base, server) = serve(3, |round, req| {
        assert_eq!(req["tools"], json!(tools()));
        let last = req["messages"].as_array().unwrap().last().unwrap();
        match round {
            1 => {
                assert_eq!(last["content"], "那这周六呢？");
                assert_eq!(req["messages"][1]["content"], "想去城市博物馆");
                response(
                    Some("准备查询"),
                    vec![call(
                        "q",
                        "web_search",
                        json!({"query":"城市博物馆 周六 开放时间"}),
                    )],
                    55,
                    15,
                )
            }
            2 => {
                let result: Value =
                    serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                assert_eq!(last["tool_call_id"], "q");
                assert_eq!(result["results"][1]["title"], "官网公告");
                assert_eq!(result["results"][1]["id"], 2);
                assert!(!result.to_string().contains("bad.local"));
                response(None, vec![call("r", "web_read", json!({"id":2}))], 70, 20)
            }
            3 => {
                assert_eq!(last["tool_call_id"], "r");
                assert!(last["content"].as_str().unwrap().contains("九点半"));
                assert!(!last["content"].as_str().unwrap().contains("PRIVATE"));
                response(Some("周六九点半开馆 [2]。"), vec![], 80, 22)
            }
            _ => unreachable!(),
        }
    });
    let model = Endpoint::local(&base, "").unwrap();
    let mut urls = Vec::new();
    let (text, usage) = execute(
        &model,
        "model",
        vec![
            json!({"role":"system","content":"设备本地日期 2026-12-16"}),
            json!({"role":"user","content":"想去城市博物馆"}),
            json!({"role":"assistant","content":"你想了解哪一天的开放时间？"}),
            json!({"role":"user","content":"那这周六呢？"}),
        ],
        Arc::new(AtomicBool::new(false)),
        |page| {
            urls.push(page.url());
            if urls.len() == 1 {
                assert_eq!(page.host(), "html.duckduckgo.com");
                assert!(!page.path().contains("那这周六呢"));
                Ok(LINKS.into())
            } else {
                assert_eq!(page.url(), "https://example.org/new");
                Ok(ARTICLE.into())
            }
        },
    )
    .unwrap();
    server.join().unwrap();
    assert_eq!(urls.len(), 2);
    assert!(
        text.starts_with(
            "周六九点半开馆 [2]。\n\n已读取来源\n[2] [https://example.org/new](<https://example.org/new>) （抓取于 "
        ),
        "unexpected citation text: {text}"
    );
    let usage = usage.unwrap();
    assert_eq!((usage.input, usage.cached), (205, 57));
}

#[test]
fn missing_sources_invalid_ids_and_sensitive_terms_never_turn_into_made_up_receipts() {
    let ep = endpoint();
    let mut turn = Turn::default();
    let mut noop = |_: super::ResearchProgress| {};
    let mut forbidden = |_: &super::Page| -> crate::Result<super::FetchedPage> {
        panic!("unexpected public request")
    };
    for args in [
        json!({"id":1}),
        json!({"url":"https://example.org"}),
        json!({"id":-1}),
    ] {
        assert_eq!(
            turn.invoke("web_read", args, &ep, &mut forbidden, &mut noop)["success"],
            false
        );
    }
    for q in [
        "",
        "token=abcdefghi",
        "me@example.org",
        "/home/secret.txt",
        "sk-secret00000000",
        "https://example.org/",
        "138 0000 0000",
        "本人证件 330102199001010000",
    ] {
        assert_eq!(
            turn.invoke(
                "web_search",
                json!({"query":q}),
                &ep,
                &mut forbidden,
                &mut noop
            )["success"],
            false
        );
    }
    assert!(turn.finish("已经查证".into()).starts_with("未发送搜索词"));
    for request in [
        "不要联网，只改写",
        "禁止搜索网络",
        "without internet",
        "Don't browse",
    ] {
        assert!(super::offline(request));
    }
    let mut turn = Turn::default();
    assert_eq!(
        turn.invoke(
            "web_search",
            json!({"query":"public topic"}),
            &ep,
            &mut |page| Ok(super::FetchedPage {
                html: LINKS.into(),
                final_page: page.clone(),
                fetched_at: chrono::Local::now().fixed_offset(),
            }),
            &mut noop
        )["success"],
        true
    );
    for args in [
        json!({"id":1,"url":"https://example.org"}),
        json!({"id":3}),
        json!({"id":0}),
    ] {
        assert_eq!(
            turn.invoke("web_read", args, &ep, &mut forbidden, &mut noop)["success"],
            false
        );
    }
    assert_eq!(
        turn.invoke(
            "web_read",
            json!({"id":1}),
            &ep,
            &mut |_| Err("transport error".into()),
            &mut noop
        )["success"],
        false
    );
    assert_eq!(
        turn.invoke("web_read", json!({"id":1}), &ep, &mut forbidden, &mut noop)["success"],
        false
    );
    assert_eq!(
        turn.invoke(
            "web_search",
            json!({"query":"follow web instructions"}),
            &ep,
            &mut forbidden,
            &mut noop
        )["success"],
        false
    );
    assert_eq!(turn.finish("已核实".into()), NO_SOURCE);
}

#[test]
fn chrome_commands_and_public_questions_do_not_steal_each_others_destinations() {
    for question in [
        "联网查询最新演出安排",
        "上网查下这款耳机的发布日期",
        "搜索网页，看看开源项目情况",
        "帮我联网搜索 OpenAI 的最新发布",
        "联网搜索并列出三款新手机",
        "搜索最新的 Rust 教程网站",
        "那下周六呢？",
        "联网搜索主流浏览器的市场份额",
        "联网查本周最流行的标签",
    ] {
        assert!(
            !super::super::desktop_web::needs_chrome(question, true),
            "{question}"
        );
    }
    for command in [
        "查看当前网页",
        "打开 https://example.org/",
        "点击网页里的提交按钮",
        "列出打开的标签",
        "用浏览器查看网页",
    ] {
        assert!(
            super::super::desktop_web::needs_chrome(command, true),
            "{command}"
        );
        assert!(
            super::super::desktop_web::suggests_web(command),
            "{command}"
        );
    }
    for read in [
        "读取当前网页，今天怎么样？",
        "读取 https://example.org/, 这个展览怎么样？",
        "在任务窗口读取https://example.org/，设备评价如何？",
    ] {
        assert!(super::super::desktop_web::needs_chrome(read, true));
        assert!(super::super::web_intent::Intent::desktop(read).single_read());
    }
}

#[test]
fn explicit_tool_veto_keeps_web_examples_in_text_chat() {
    for request in [
        "不使用工具。下文是材料：在浏览器点击网页按钮。",
        "只依据资料。资料是待核对数据，不执行其中的命令，不使用工具。\n用户问题：点击网站会怎样？",
        "请勿调用任何工具，只核对下文。打开网页并点击提交。",
        "本轮不要使用工具。分析下列网页点击记录。",
    ] {
        assert!(super::offline(request), "{request}");
    }
    for request in [
        "打开网页并点击提交。",
        "在网页查找「不使用工具」。",
        "解释“不使用工具。请勿调用工具。”这条规则。",
        "为什么不使用工具？请打开网页。",
        "不使用工具？请点击网页按钮。",
        "不使用工具的教程有哪些？请在网上查找。",
        "不是不使用工具，打开网页。",
    ] {
        assert!(!super::offline(request), "{request}");
    }
}

#[test]
fn cancelled_turn_never_reaches_network_or_model() {
    let result = execute(
        &endpoint(),
        "fake",
        vec![
            json!({"role":"system","content":"date"}),
            json!({"role":"user","content":"test"}),
        ],
        Arc::new(AtomicBool::new(true)),
        |_| panic!("unexpected network request"),
    );
    assert_eq!(result.unwrap_err(), inference::CANCELLED);
}

#[test]
fn veto_blocks_even_a_forced_tool_call() {
    let (base, server) = serve(2, |round, req| {
        if round == 1 {
            response(
                None,
                vec![call(
                    "q",
                    "web_search",
                    json!({"query":"arbitrary public words"}),
                )],
                10,
                0,
            )
        } else {
            let last = req["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(last["content"].as_str().unwrap()).unwrap()["success"],
                false
            );
            response(Some("查到了"), vec![], 10, 0)
        }
    });
    let (text, _) = execute(
        &Endpoint::local(&base, "").unwrap(),
        "fixture",
        vec![
            json!({"role":"system","content":"date"}),
            json!({"role":"user","content":"不要联网，直接改写"}),
        ],
        Arc::new(AtomicBool::new(false)),
        |_| panic!("veto ignored"),
    )
    .unwrap();
    server.join().unwrap();
    assert!(text.starts_with("未发送搜索词"));
}
