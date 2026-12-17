//! Mini translation deadlines are measured against visible model text.
//! Transport heartbeats and reasoning-only frames are not visible progress.
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub(crate) struct Progress(Arc<AtomicUsize>);
impl Progress {
    pub(super) fn add(&self, text: &str) {
        if !text.trim().is_empty() {
            self.0.fetch_add(text.chars().count(), Ordering::Release);
        }
    }
}

pub(crate) struct Watch {
    started: Instant,
    last: Duration,
    count: usize,
    mode: &'static str,
    pub(crate) progress: Progress,
}

pub(crate) fn total(mode: &str) -> Duration {
    Duration::from_secs(match mode {
        "ocr" => 40,
        "quick" => 60,
        "layout" => 180,
        _ => 300,
    })
}

impl Watch {
    pub(crate) fn new(mode: &'static str) -> Self {
        Self {
            started: Instant::now(),
            last: Duration::ZERO,
            count: 0,
            mode,
            progress: Progress::default(),
        }
    }

    pub(crate) fn timeout(&mut self) -> Option<&'static str> {
        self.poll(self.started.elapsed())
    }

    fn poll(&mut self, elapsed: Duration) -> Option<&'static str> {
        let received = self.progress.0.load(Ordering::Acquire);
        if received != self.count {
            self.count = received;
            self.last = elapsed;
        }
        if elapsed >= total(self.mode) {
            return Some(match self.mode {
                "quick" => "文字快译超过 60 秒，已停止。请检查截图翻译模型或缩小选区。",
                "layout" => "版式翻译超过 180 秒，已停止。请缩小选区或检查图片模型。",
                "ocr" => "本机识字超时，请重新框选清晰的文字。",
                _ => "快速操作已超时，请稍后重试。",
            });
        }
        match self.mode {
            "quick" if received == 0 && elapsed.as_secs() >= 30 => Some(
                "截图翻译模型 30 秒内未返回译文，已停止。请检查本机网关或在任务模型中选择响应更快的模型。",
            ),
            "layout" if received == 0 && elapsed.as_secs() >= 120 => {
                Some("图片模型 120 秒内未返回正文，已停止。请检查模型是否支持图片输入。")
            }
            "quick" | "layout"
                if received > 0 && elapsed.saturating_sub(self.last).as_secs() >= 30 =>
            {
                Some("模型连续 30 秒没有返回新内容，已停止。未采用不完整的译文。")
            }
            _ => None,
        }
    }

    pub(crate) fn status(&self) -> String {
        let s = self.started.elapsed().as_secs();
        match (self.mode, self.count) {
            ("ocr", _) => format!("正在本机识别文字 · {s} 秒"),
            ("layout", 0) => format!("正在等待图片模型还原版式 · {s} 秒"),
            (_, 0) => format!("正在等待模型返回译文 · {s} 秒"),
            ("layout", _) => format!("正在生成版式 · 已收到 {} 字符 · {s} 秒", self.count),
            _ => format!("正在接收译文 · 已收到 {} 字符 · {s} 秒", self.count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_visible_text_advances_idle_deadline_and_total_is_fixed() {
        let mut w = Watch::new("quick");
        w.progress.add(" \n");
        assert_eq!(w.poll(Duration::from_secs(29)), None);
        assert!(
            w.poll(Duration::from_secs(30))
                .unwrap()
                .contains("未返回译文")
        );
        let mut w = Watch::new("quick");
        w.progress.add("译");
        assert_eq!(w.poll(Duration::from_secs(5)), None);
        assert!(w.poll(Duration::from_secs(35)).unwrap().contains("不完整"));
        w.progress.add("文");
        assert!(w.poll(Duration::from_secs(60)).unwrap().contains("60 秒"));
        let mut w = Watch::new("layout");
        assert_eq!(w.poll(Duration::from_secs(65)), None);
        assert!(w.poll(Duration::from_secs(120)).is_some());
        assert_eq!(Watch::new("text").poll(Duration::from_secs(180)), None);
    }
}
