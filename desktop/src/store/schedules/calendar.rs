//! Advance a *civil* time, never a duration measured in seconds. Both DST
//! gaps and folds require new consent rather than silently changing the time.
use crate::Result;
use chrono::{Datelike, Local, NaiveDateTime, TimeZone, Weekday};

/// None follows the local civil clock and checks DST gaps and folds.
/// A fixed offset remains the same even when the user travels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Zone(Option<i32>);

impl Zone {
    pub fn fixed(minutes: i32) -> Option<Self> {
        ((-720..=840).contains(&minutes) && minutes % 15 == 0).then_some(Self(Some(minutes)))
    }

    pub(super) fn read(minutes: Option<i32>) -> rusqlite::Result<Self> {
        match minutes {
            None => Ok(Self::default()),
            Some(m) => Self::fixed(m).ok_or(rusqlite::Error::InvalidQuery),
        }
    }

    pub fn minutes(self) -> Option<i32> {
        self.0
    }

    pub fn civil(self, due: i64) -> Result<NaiveDateTime> {
        match self.0 {
            None => civil(due),
            Some(minutes) => chrono::DateTime::from_timestamp(due, 0)
                .and_then(|dt| {
                    dt.naive_utc()
                        .checked_add_signed(chrono::Duration::minutes(minutes.into()))
                })
                .ok_or_else(|| "日期超出范围。".into()),
        }
    }

    pub fn resolve(self, time: NaiveDateTime) -> Result<i64> {
        match self.0 {
            None => resolve(time),
            Some(minutes) => Ok(time.and_utc().timestamp() - 60 * i64::from(minutes)),
        }
    }

    pub fn label(self) -> String {
        match self.0 {
            None => "本机时区".to_owned(),
            Some(m) => format!(
                "UTC{}{:02}:{:02}",
                if m < 0 { "-" } else { "+" },
                m.abs() / 60,
                m.abs() % 60
            ),
        }
    }
}

pub(crate) const MAX_CYCLES: u8 = 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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

    #[cfg(test)]
    pub(super) fn start(self, due: i64) -> Result<NaiveDateTime> {
        self.start_in(due, Zone::default())
    }

    pub(crate) fn start_in(self, due: i64, zone: Zone) -> Result<NaiveDateTime> {
        let local = zone.civil(due)?;
        if self == Self::Weekdays && weekend(local) {
            return Err("首个工作日请设置在周一至周五。".into());
        }
        if zone.resolve(local)? != due {
            return Err("时区已变化，请再次核对时间。".into());
        }
        Ok(local)
    }

    #[cfg(test)]
    pub(crate) fn next(self, due: i64) -> Result<i64> {
        self.next_in(due, Zone::default())
    }
    pub(crate) fn next_in(self, due: i64, zone: Zone) -> Result<i64> {
        if self == Self::Once {
            return Err("单次预约已经结束。".into());
        }
        let last = self.start_in(due, zone)?;
        let interval = if self == Self::Weekly { 7 } else { 1 };
        let mut next = last
            .checked_add_days(chrono::Days::new(interval))
            .ok_or("无法计算下次运行时间。")?;
        while self == Self::Weekdays && weekend(next) {
            next = next
                .checked_add_days(chrono::Days::new(1))
                .ok_or("下个工作日无效。")?;
        }
        let next = zone.resolve(next)?;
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
