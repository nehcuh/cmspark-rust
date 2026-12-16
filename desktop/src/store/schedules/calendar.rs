//! Advance a *civil* time, never a duration measured in seconds. Both DST
//! gaps and folds require new consent rather than silently changing the time.
use crate::Result;
use chrono::{Datelike, Local, NaiveDateTime, TimeZone, Weekday};

pub(crate) const MAX_CYCLES: u8 = 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Cadence {
    #[default]
    Once,
    Daily,
    Weekdays,
    Weekly,
}

impl Cadence {
    pub(crate) const ALL: [Self; 4] = [Self::Once, Self::Daily, Self::Weekdays, Self::Weekly];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Once => "一次",
            Self::Daily => "每天",
            Self::Weekdays => "周一至周五",
            Self::Weekly => "每周",
        }
    }

    pub(super) fn code(self) -> i64 {
        match self {
            Self::Once => 0,
            Self::Daily => 1,
            Self::Weekdays => 2,
            Self::Weekly => 3,
        }
    }

    pub(super) fn read(code: i64) -> rusqlite::Result<Self> {
        Self::ALL
            .get(code as usize)
            .copied()
            .filter(|v| v.code() == code)
            .ok_or(rusqlite::Error::InvalidQuery)
    }

    pub(super) fn start(self, due: i64) -> Result<NaiveDateTime> {
        let local = civil(due)?;
        if self == Self::Weekdays && weekend(local) {
            return Err("首个工作日请设置在周一至周五。".into());
        }
        if resolve(local)? != due {
            return Err("时区已变化，请再次核对时间。".into());
        }
        Ok(local)
    }

    pub(super) fn next(self, due: i64) -> Result<i64> {
        if self == Self::Once {
            return Err("单次预约已经结束。".into());
        }
        let last = self.start(due)?;
        let interval = if self == Self::Weekly { 7 } else { 1 };
        let mut next = last
            .checked_add_days(chrono::Days::new(interval))
            .ok_or("无法计算下次运行时间。")?;
        while self == Self::Weekdays && weekend(next) {
            next = next
                .checked_add_days(chrono::Days::new(1))
                .ok_or("下个工作日无效。")?;
        }
        let next = resolve(next)?;
        if next <= due {
            return Err("本地时间已跳变，请重新确认。".into());
        }
        Ok(next)
    }
}

fn weekend(date: NaiveDateTime) -> bool {
    matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

fn civil(due: i64) -> Result<NaiveDateTime> {
    let time = Local.timestamp_opt(due, 0).single().ok_or("时间无效")?;
    time.naive_utc()
        .checked_add_offset(*time.offset())
        .ok_or_else(|| "本地时间无效。".into())
}

pub(crate) fn resolve(time: NaiveDateTime) -> Result<i64> {
    Local
        .from_local_datetime(&time)
        .single()
        .map(|t| t.timestamp())
        .ok_or_else(|| "本地时间不存在或存在夏令时歧义，请重新预约。".into())
}
