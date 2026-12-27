//! Civil date and time selection. Only explicit selections edit the draft.
//! Changing the zone keeps the typed wall time and updates the local preview.
use super::*;
use chrono::{Datelike, Days, Months, NaiveDate, Timelike};

pub(super) fn wall_time(epoch: i64, zone: Zone) -> String {
    zone.civil(epoch)
        .map(|t| t.format(FORMAT).to_string())
        .unwrap_or_else(|_| "日期无效".into())
}

pub(super) fn display_time(epoch: i64, zone: Zone) -> String {
    if zone.minutes().is_none() {
        return Local
            .timestamp_opt(epoch, 0)
            .single()
            .map(|t| t.format("%Y-%m-%d %H:%M · 本机 UTC%:z").to_string())
            .unwrap_or_else(|| "时间无效".into());
    }
    format!(
        "{} {}（本机 {}）",
        wall_time(epoch, zone),
        zone.label(),
        local_time(epoch)
    )
}

pub(super) fn preview(time: &str, zone: Zone, cadence: Cadence, now: i64) -> Result<String> {
    if time.trim().is_empty() {
        return Ok(format!("{} · 请选择首次起草时间", zone.label()));
    }
    let due = instant_in(time, zone)?;
    if due <= now {
        return Err("时间已过，请另选未来时间。不会补跑。".into());
    }
    cadence.start_in(due, zone)?;
    let first = display_time(due, zone);
    if cadence == Cadence::Once {
        return Ok(format!("仅一次 · {first}"));
    }
    let second = cadence.next_in(due, zone)?;
    Ok(format!(
        "首次 {first} · 下次 {} · 最多 {MAX_CYCLES} 次",
        wall_time(second, zone)
    ))
}

impl Workspace {
    fn choose_wall_time(
        &mut self,
        id: u64,
        time: NaiveDateTime,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.studio.schedules.confirming.is_some()
            || self.studio.plans.active.as_ref().map(|p| p.id) != Some(id)
        {
            return;
        }
        let state = &mut self.studio.schedules;
        state.picker = Some((id, time.date()));
        state.at.update(cx, |v, cx| {
            v.set_value(time.format(FORMAT).to_string(), w, cx)
        });
        self.save_prefill_edit(cx);
        cx.notify()
    }

    pub(super) fn schedule_picker(&self, id: u64, shown: NaiveDate, cx: &Context<Self>) -> Div {
        let state = &self.studio.schedules;
        let zone = state.zone(id);
        let parsed = NaiveDateTime::parse_from_str(state.at.read(cx).value().trim(), FORMAT).ok();
        let now = Local::now().timestamp();
        let today = zone.civil(now).expect("current date").date();
        let chosen = parsed.unwrap_or_else(|| zone.civil(now + 900).expect("today"));
        let first = shown.with_day(1).unwrap();
        let skip = first.weekday().num_days_from_monday() as usize;
        let weeks = (skip + usize::from(first.num_days_in_month())).div_ceil(7);
        let calendar = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .children(
                        [
                            (0, "上月", first.checked_sub_months(Months::new(1))),
                            (1, "今天", Some(today)),
                            (2, "下月", first.checked_add_months(Months::new(1))),
                        ]
                        .into_iter()
                        .map(|(i, label, date)| {
                            Button::new(("schedule-month", i as usize))
                                .small()
                                .ghost()
                                .label(label)
                                .disabled(date.is_none())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if let Some(target) = date {
                                        if i == 1 {
                                            s.choose_wall_time(
                                                id,
                                                target.and_time(chosen.time()),
                                                w,
                                                cx,
                                            )
                                        } else {
                                            s.studio.schedules.picker = Some((id, target));
                                            cx.notify();
                                        }
                                    }
                                }))
                        }),
                    )
                    .child(first.format("%Y 年 %m 月").to_string()),
            )
            .child(
                h_flex().gap_1().children(
                    ["一", "二", "三", "四", "五", "六", "日"]
                        .map(|d| div().w(px(35.)).text_center().child(d)),
                ),
            )
            .children((0..weeks).map(|week| {
                h_flex().gap_1().children((0..7).map(|column| {
                    let date = (week * 7 + column)
                        .checked_sub(skip)
                        .and_then(|n| first.checked_add_days(Days::new(n as u64)))
                        .filter(|d| d.month() == first.month());
                    div().w(px(35.)).when_some(date, |v, d| {
                        v.child(
                            Button::new(("schedule-day", d.day() as usize))
                                .small()
                                .w_full()
                                .label(d.day().to_string())
                                .accessibility_label(format!("选择 {d}"))
                                .when_else(
                                    parsed.is_some_and(|t| t.date() == d),
                                    |b| b.primary(),
                                    |b| b.ghost(),
                                )
                                .disabled(d < today)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.choose_wall_time(id, d.and_time(chosen.time()), w, cx)
                                })),
                        )
                    })
                }))
            }));
        let amount = zone.minutes().unwrap_or(0);
        let options = v_flex()
            .gap_2()
            .min_w(px(220.))
            .flex_1()
            .child(format!("时间  {:02}:{:02}", chosen.hour(), chosen.minute()))
            .child(
                h_flex().flex_wrap().gap_1().children(
                    [
                        ("−1 时", -60),
                        ("+1 时", 60),
                        ("−5 分", -5),
                        ("+5 分", 5),
                        ("−1 分", -1),
                        ("+1 分", 1),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (label, step))| {
                        Button::new(("schedule-shift", i))
                            .small()
                            .label(label)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let time = chosen.time() + chrono::Duration::minutes(step);
                                s.choose_wall_time(id, chosen.date().and_time(time), w, cx);
                            }))
                    }),
                ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children([9, 12, 14, 18].into_iter().map(|hour| {
                        Button::new(("schedule-hour", hour as usize))
                            .small()
                            .ghost()
                            .label(format!("{hour:02}:00"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.choose_wall_time(
                                    id,
                                    chosen.date().and_hms_opt(hour, 0, 0).unwrap(),
                                    w,
                                    cx,
                                )
                            }))
                    })),
            )
            .child(format!("时区  {}", zone.label()))
            .child(
                h_flex().gap_1().flex_wrap().children(
                    [
                        ("本机", Some(Zone::default())),
                        ("UTC", Zone::fixed(0)),
                        ("北京", Zone::fixed(480)),
                        ("−1 时", Zone::fixed(amount - 60)),
                        ("+1 时", Zone::fixed(amount + 60)),
                        ("−15 分", Zone::fixed(amount - 15)),
                        ("+15 分", Zone::fixed(amount + 15)),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (label, candidate))| {
                        Button::new(("schedule-zone", i))
                            .small()
                            .label(label)
                            .accessibility_label(format!("时区 {label}"))
                            .when(i < 3 && candidate == Some(zone), |b| b.primary())
                            .disabled(candidate.is_none() || (i >= 3 && zone.minutes().is_none()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(choice) = candidate {
                                    s.studio.schedules.zones.insert(id, choice);
                                    s.save_prefill_edit(cx);
                                    cx.notify()
                                }
                            }))
                    }),
                ),
            )
            .child(muted(
                "本机按系统时区。固定时差从 UTC 或北京时间调整，不随夏令时变化。",
                cx,
            ));
        h_flex()
            .items_start()
            .flex_wrap()
            .gap_3()
            .child(calendar)
            .child(options)
    }
}
