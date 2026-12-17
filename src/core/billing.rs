//! Billable time: blocks of work with an exact start and end, and the tasks
//! done during each, kept apart from pomodoro sessions. A block's billed
//! hours are its length rounded to the nearest step (15 minutes by default).
//! A block belongs to the day it started on, and weeks run Monday to Sunday.

use super::dates;
use super::db::{Db, Result};
use super::model::Id;
use chrono::{Duration, NaiveDate, NaiveDateTime, Timelike};
use rusqlite::params;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: Id,
    pub started_at: NaiveDateTime,
    /// `None` while it is running.
    pub ended_at: Option<NaiveDateTime>,
    pub notified: bool,
    pub tasks: Vec<String>,
}

impl Block {
    pub fn running(&self) -> bool {
        self.ended_at.is_none()
    }

    /// Length in seconds; a running block counts up to `now`.
    pub fn duration_s(&self, now: NaiveDateTime) -> i64 {
        (self.ended_at.unwrap_or(now) - self.started_at)
            .num_seconds()
            .max(0)
    }

    pub fn day(&self) -> NaiveDate {
        self.started_at.date()
    }
}

/// Hours billed for a stretch of time: rounded to the nearest `step_min`
/// minutes, half a step rounding up. A step of 0 bills the exact time.
pub fn rounded_h(secs: i64, step_min: u32) -> f64 {
    let secs = secs.max(0) as f64;
    if step_min == 0 {
        return secs / 3600.0;
    }
    let step = step_min as f64 * 60.0;
    (secs / step).round() * step / 3600.0
}

/// What a set of blocks adds up to, both ways.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Totals {
    pub blocks: usize,
    /// The sum of each block's rounded hours: what counts toward the goal.
    pub rounded_h: f64,
    /// The exact time worked, before any rounding.
    pub exact_s: i64,
}

impl Totals {
    pub fn add(&mut self, b: &Block, now: NaiveDateTime, step_min: u32) {
        let s = b.duration_s(now);
        self.blocks += 1;
        self.exact_s += s;
        self.rounded_h += rounded_h(s, step_min);
    }

    /// The exact total, rounded once.
    pub fn exact_rounded_h(&self, step_min: u32) -> f64 {
        rounded_h(self.exact_s, step_min)
    }
}

pub fn totals<'a>(
    blocks: impl IntoIterator<Item = &'a Block>,
    now: NaiveDateTime,
    step_min: u32,
) -> Totals {
    let mut t = Totals::default();
    for b in blocks {
        t.add(b, now, step_min);
    }
    t
}

/// Totals per start day.
pub fn by_day(blocks: &[Block], now: NaiveDateTime, step_min: u32) -> BTreeMap<NaiveDate, Totals> {
    let mut m: BTreeMap<NaiveDate, Totals> = BTreeMap::new();
    for b in blocks {
        m.entry(b.day()).or_default().add(b, now, step_min);
    }
    m
}

/// Rounded hours per week, oldest first, for the `weeks` weeks ending with
/// the one holding `today`.
pub fn weekly_hours(
    db: &Db,
    today: NaiveDate,
    weeks: usize,
    now: NaiveDateTime,
    step_min: u32,
) -> Result<Vec<(NaiveDate, f64)>> {
    let last = dates::week_start(today);
    let first = last - Duration::weeks(weeks.saturating_sub(1) as i64);
    let blocks = blocks_between(db, first, last + Duration::days(6))?;
    Ok((0..weeks)
        .map(|i| {
            let ws = first + Duration::weeks(i as i64);
            let we = ws + Duration::days(6);
            let t = totals(
                blocks.iter().filter(|b| b.day() >= ws && b.day() <= we),
                now,
                step_min,
            );
            (ws, t.rounded_h)
        })
        .collect())
}

/// `1.25`, `0.5`, `3`: hours without trailing zeros.
pub fn fmt_h(h: f64) -> String {
    let s = format!("{h:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.to_string()
    }
}

/// A day for billable time, which is about the past: a weekday name means
/// the most recent such day, counting today. Anything else reads as in the
/// calendar (`2026-12-14`, `yesterday`, `Dec 14`, ...).
pub fn parse_day(s: &str, today: NaiveDate) -> Option<NaiveDate> {
    use chrono::Datelike;
    let t = s.trim().to_lowercase();
    if t == "yesterday" || t == "yday" {
        return today.pred_opt();
    }
    if t.len() >= 3
        && let Ok(wd) = t.parse::<chrono::Weekday>()
    {
        let back = (7 + today.weekday().num_days_from_monday() as i64
            - wd.num_days_from_monday() as i64)
            % 7;
        return Some(today - Duration::days(back));
    }
    dates::parse_date(&t, today)
}

fn whole_seconds(t: NaiveDateTime) -> NaiveDateTime {
    t.with_nanosecond(0).unwrap_or(t)
}

// ---- storage ----

fn read_block(
    db: &Db,
    id: Id,
    started_at: NaiveDateTime,
    ended_at: Option<NaiveDateTime>,
    notified: bool,
) -> Result<Block> {
    Ok(Block {
        id,
        started_at,
        ended_at,
        notified,
        tasks: tasks_of(db, id)?,
    })
}

fn tasks_of(db: &Db, id: Id) -> Result<Vec<String>> {
    let mut st = db
        .conn
        .prepare("SELECT text FROM bill_tasks WHERE block_id=?1 ORDER BY position,id")?;
    st.query_map([id], |r| r.get(0))?.collect()
}

fn query_blocks(db: &Db, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Block>> {
    let mut st = db.conn.prepare(sql)?;
    let rows: Vec<(Id, NaiveDateTime, Option<NaiveDateTime>, bool)> = st
        .query_map(p, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_>>()?;
    rows.into_iter()
        .map(|(id, s, e, n)| read_block(db, id, s, e, n))
        .collect()
}

pub fn block(db: &Db, id: Id) -> Result<Option<Block>> {
    Ok(query_blocks(
        db,
        "SELECT id,started_at,ended_at,notified FROM bill_blocks WHERE id=?1",
        [id],
    )?
    .pop())
}

pub fn running(db: &Db) -> Result<Option<Block>> {
    Ok(query_blocks(
        db,
        "SELECT id,started_at,ended_at,notified FROM bill_blocks WHERE ended_at IS NULL",
        [],
    )?
    .pop())
}

/// Blocks that started on a day in the inclusive range, oldest first.
pub fn blocks_between(db: &Db, from: NaiveDate, to: NaiveDate) -> Result<Vec<Block>> {
    query_blocks(
        db,
        "SELECT id,started_at,ended_at,notified FROM bill_blocks
         WHERE date(started_at) BETWEEN ?1 AND ?2 ORDER BY started_at,id",
        params![from, to],
    )
}

/// Starts a block. `None` if one is already running.
pub fn start(db: &Db, now: NaiveDateTime) -> Result<Option<Id>> {
    if running(db)?.is_some() {
        return Ok(None);
    }
    db.conn.execute(
        "INSERT INTO bill_blocks(started_at) VALUES(?1)",
        [whole_seconds(now)],
    )?;
    Ok(Some(db.conn.last_insert_rowid()))
}

/// Stops the running block and returns it. `None` if none was running.
pub fn stop(db: &Db, now: NaiveDateTime) -> Result<Option<Block>> {
    let Some(b) = running(db)? else {
        return Ok(None);
    };
    let end = whole_seconds(now).max(b.started_at);
    db.conn.execute(
        "UPDATE bill_blocks SET ended_at=?2 WHERE id=?1",
        params![b.id, end],
    )?;
    block(db, b.id)
}

pub enum Toggled {
    Started(Id),
    Stopped(Block),
}

pub fn toggle(db: &Db, now: NaiveDateTime) -> Result<Toggled> {
    match stop(db, now)? {
        Some(b) => Ok(Toggled::Stopped(b)),
        None => Ok(Toggled::Started(start(db, now)?.unwrap_or_default())),
    }
}

/// Appends a task line to a block. Blank lines are ignored.
pub fn add_task(db: &Db, block_id: Id, text: &str) -> Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    db.conn.execute(
        "INSERT INTO bill_tasks(block_id,text,position)
         VALUES(?1,?2,(SELECT COALESCE(MAX(position),0)+1 FROM bill_tasks WHERE block_id=?1))",
        params![block_id, text],
    )?;
    Ok(())
}

/// Replaces a block's task lines.
pub fn set_tasks(db: &Db, block_id: Id, tasks: &[String]) -> Result<()> {
    db.conn
        .execute("DELETE FROM bill_tasks WHERE block_id=?1", [block_id])?;
    for t in tasks {
        add_task(db, block_id, t)?;
    }
    Ok(())
}

/// Adds a finished block by hand.
pub fn insert(db: &Db, start: NaiveDateTime, end: NaiveDateTime, tasks: &[String]) -> Result<Id> {
    db.conn.execute(
        "INSERT INTO bill_blocks(started_at,ended_at,notified) VALUES(?1,?2,1)",
        params![whole_seconds(start), whole_seconds(end)],
    )?;
    let id = db.conn.last_insert_rowid();
    set_tasks(db, id, tasks)?;
    Ok(id)
}

/// Changes a block's times. A running block keeps running when `end` is
/// `None`.
pub fn set_times(db: &Db, id: Id, start: NaiveDateTime, end: Option<NaiveDateTime>) -> Result<()> {
    db.conn.execute(
        "UPDATE bill_blocks SET started_at=?2, ended_at=?3 WHERE id=?1",
        params![id, whole_seconds(start), end.map(whole_seconds)],
    )?;
    Ok(())
}

pub fn set_notified(db: &Db, id: Id) -> Result<()> {
    db.conn
        .execute("UPDATE bill_blocks SET notified=1 WHERE id=?1", [id])?;
    Ok(())
}

pub fn delete(db: &Db, id: Id) -> Result<()> {
    db.conn
        .execute("DELETE FROM bill_blocks WHERE id=?1", [id])?;
    Ok(())
}

/// Card titles of focus sessions that overlapped the block: likely tasks.
pub fn suggest_tasks(db: &Db, b: &Block, now: NaiveDateTime) -> Result<Vec<String>> {
    let end = b.ended_at.unwrap_or(now);
    let mut st = db.conn.prepare(
        "SELECT card_title FROM sessions
         WHERE kind='focus' AND card_title IS NOT NULL AND started_at < ?2 AND ended_at > ?1
         GROUP BY card_title ORDER BY MIN(started_at)",
    )?;
    st.query_map(params![b.started_at, end], |r| r.get(0))?
        .collect()
}

/// Task lines written before, most recently used first, then the titles of
/// cards not yet done: what the task field offers as you type.
pub fn task_history(db: &Db) -> Result<Vec<String>> {
    let mut st = db.conn.prepare(
        "SELECT t.text FROM bill_tasks t JOIN bill_blocks b ON b.id=t.block_id
         GROUP BY t.text ORDER BY MAX(b.started_at) DESC LIMIT 300",
    )?;
    let mut out: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
    let mut st = db.conn.prepare(
        "SELECT title FROM cards WHERE completed_at IS NULL ORDER BY created_at DESC LIMIT 200",
    )?;
    for t in st.query_map([], |r| r.get::<_, String>(0))? {
        let t = t?;
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Up to `n` entries of `history` that contain `query`, those starting with
/// it first, leaving out any already in `taken`.
pub fn matching<'a>(
    history: &'a [String],
    query: &str,
    taken: &[String],
    n: usize,
) -> Vec<&'a str> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut inside = Vec::new();
    for h in history {
        let l = h.to_lowercase();
        if l == q || taken.iter().any(|t| t.eq_ignore_ascii_case(h)) {
            continue;
        }
        if l.starts_with(&q) {
            starts.push(h.as_str());
        } else if l.contains(&q) {
            inside.push(h.as_str());
        }
    }
    starts.extend(inside);
    starts.truncate(n);
    starts
}

// ---- export ----

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// One row per block: date, start, end, exact minutes, billed hours, tasks.
pub fn export_csv(blocks: &[Block], now: NaiveDateTime, step_min: u32) -> String {
    let mut out = String::from("date,start,end,minutes,hours,tasks\n");
    for b in blocks {
        let s = b.duration_s(now);
        let end = b.ended_at.unwrap_or(now);
        out.push_str(&format!(
            "{},{},{},{},{},{}\n",
            b.day(),
            b.started_at.format("%H:%M"),
            if b.running() {
                "running".to_string()
            } else if end.date() != b.day() {
                end.format("%Y-%m-%d %H:%M").to_string()
            } else {
                end.format("%H:%M").to_string()
            },
            (s + 30) / 60,
            fmt_h(rounded_h(s, step_min)),
            csv_field(&b.tasks.join("; ")),
        ));
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A printable timesheet: blocks grouped by week and day, with each day's
/// and week's totals both ways.
pub fn export_html(
    blocks: &[Block],
    from: NaiveDate,
    to: NaiveDate,
    now: NaiveDateTime,
    step_min: u32,
) -> String {
    let both = |t: &Totals| {
        format!(
            "{} h <span class=\"dim\">(exact {} → {} h)</span>",
            fmt_h(t.rounded_h),
            dates::human(t.exact_s),
            fmt_h(t.exact_rounded_h(step_min))
        )
    };
    let mut body = String::new();
    let mut weeks: BTreeMap<NaiveDate, Vec<&Block>> = BTreeMap::new();
    for b in blocks {
        weeks.entry(dates::week_start(b.day())).or_default().push(b);
    }
    for (ws, wb) in &weeks {
        let wt = totals(wb.iter().copied(), now, step_min);
        body.push_str(&format!(
            "<h2>Week of {} <small>{}</small></h2>\n<table>\n<thead><tr><th>Time</th><th>Exact</th><th>Billed</th><th>Tasks</th></tr></thead>\n",
            ws.format("%a %-d %b %Y"),
            both(&wt)
        ));
        let mut days: BTreeMap<NaiveDate, Vec<&Block>> = BTreeMap::new();
        for b in wb {
            days.entry(b.day()).or_default().push(b);
        }
        for (d, db) in &days {
            let dt = totals(db.iter().copied(), now, step_min);
            body.push_str(&format!(
                "<tbody><tr class=\"day\"><td colspan=\"4\">{} — {}</td></tr>\n",
                d.format("%A %-d %B"),
                both(&dt)
            ));
            for b in db {
                let s = b.duration_s(now);
                let end = match b.ended_at {
                    None => "now".to_string(),
                    Some(e) if e.date() != b.day() => e.format("%H:%M (+1d)").to_string(),
                    Some(e) => e.format("%H:%M").to_string(),
                };
                let tasks = if b.tasks.is_empty() {
                    String::new()
                } else {
                    format!(
                        "<ul>{}</ul>",
                        b.tasks
                            .iter()
                            .map(|t| format!("<li>{}</li>", esc(t)))
                            .collect::<String>()
                    )
                };
                body.push_str(&format!(
                    "<tr><td class=\"t\">{}–{}</td><td>{}</td><td>{} h</td><td>{}</td></tr>\n",
                    b.started_at.format("%H:%M"),
                    end,
                    dates::human(s),
                    fmt_h(rounded_h(s, step_min)),
                    tasks
                ));
            }
            body.push_str("</tbody>\n");
        }
        body.push_str("</table>\n");
    }
    if blocks.is_empty() {
        body.push_str("<p class=\"dim\">No billable time in this range.</p>\n");
    }
    let all = totals(blocks, now, step_min);
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Timesheet {from} to {to}</title>
<style>
body {{ font: 14px/1.45 system-ui, sans-serif; color: #1d1d1f; background: #fff; max-width: 860px; margin: 2rem auto; padding: 0 16px; }}
h1 {{ font-size: 1.5rem; margin: 0 0 .25rem; }}
h2 {{ font-size: 1.05rem; margin: 2rem 0 .5rem; }}
h2 small {{ font-weight: normal; margin-left: .5rem; }}
.dim {{ color: #6e6e73; }}
table {{ width: 100%; border-collapse: collapse; }}
th, td {{ text-align: left; vertical-align: top; padding: 4px 8px; border-bottom: 1px solid #e5e5ea; }}
th {{ font-size: .8rem; color: #6e6e73; font-weight: 600; }}
tr.day td {{ background: #f5f5f7; font-weight: 600; }}
td.t {{ white-space: nowrap; font-variant-numeric: tabular-nums; }}
ul {{ margin: 0; padding-left: 1.1rem; }}
.total {{ margin-top: 2rem; font-size: 1.1rem; font-weight: 600; }}
@media print {{ body {{ margin: 0; max-width: none; }} tbody {{ break-inside: avoid; }} }}
</style></head><body>
<h1>Timesheet</h1>
<p class="dim">{from_l} – {to_l} · billed in {step_min}-minute steps, each block rounded to the nearest step</p>
{body}<p class="total">Total: {total}</p>
</body></html>
"#,
        from_l = from.format("%-d %B %Y"),
        to_l = to.format("%-d %B %Y"),
        total = both(&all),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(day: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    #[test]
    fn rounds_to_the_nearest_step() {
        let h = |m: i64| rounded_h(m * 60, 15);
        assert_eq!(h(6), 0.0);
        assert_eq!(h(7), 0.0);
        assert_eq!(h(8), 0.25);
        assert_eq!(h(22), 0.25);
        assert_eq!(h(23), 0.5);
        assert_eq!(h(45), 0.75);
        assert_eq!(rounded_h(7 * 60 + 30, 15), 0.25, "half a step rounds up");
        assert_eq!(h(38), 0.75);
        assert_eq!(h(37), 0.5);
        assert_eq!(rounded_h(5400, 0), 1.5);
        assert_eq!(fmt_h(0.75), "0.75");
        assert_eq!(fmt_h(4.0), "4");
        assert_eq!(fmt_h(0.5), "0.5");
        assert_eq!(fmt_h(0.0), "0");
    }

    #[test]
    fn days_are_read_as_past() {
        let thu = t(17, 0, 0).date();
        assert_eq!(parse_day("mon", thu), Some(t(14, 0, 0).date()));
        assert_eq!(parse_day("Thursday", thu), Some(thu));
        assert_eq!(parse_day("fri", thu), Some(t(11, 0, 0).date()));
        assert_eq!(parse_day("yesterday", thu), Some(t(16, 0, 0).date()));
        assert_eq!(parse_day("2026-12-01", thu), Some(t(1, 0, 0).date()));
        assert_eq!(parse_day("today", thu), Some(thu));
        assert_eq!(parse_day("nope", thu), None);
    }

    #[test]
    fn one_block_runs_at_a_time() {
        let db = Db::open_in_memory().unwrap();
        let id = start(&db, t(14, 9, 0)).unwrap().unwrap();
        assert_eq!(start(&db, t(14, 9, 5)).unwrap(), None);
        add_task(&db, id, "fix login").unwrap();
        add_task(&db, id, "  ").unwrap();
        add_task(&db, id, "review PR").unwrap();
        let b = stop(&db, t(14, 9, 38)).unwrap().unwrap();
        assert_eq!(b.duration_s(t(15, 0, 0)), 38 * 60);
        assert_eq!(b.tasks, ["fix login", "review PR"]);
        assert!(stop(&db, t(14, 10, 0)).unwrap().is_none());
        assert!(running(&db).unwrap().is_none());
        // Another block can start once the first has stopped.
        assert!(matches!(
            toggle(&db, t(14, 10, 0)).unwrap(),
            Toggled::Started(_)
        ));
        assert!(matches!(
            toggle(&db, t(14, 10, 10)).unwrap(),
            Toggled::Stopped(_)
        ));
    }

    #[test]
    fn the_database_refuses_a_second_running_block() {
        let db = Db::open_in_memory().unwrap();
        start(&db, t(14, 9, 0)).unwrap();
        let second = db.conn.execute(
            "INSERT INTO bill_blocks(started_at) VALUES(?1)",
            [t(14, 9, 1)],
        );
        assert!(second.is_err());
    }

    #[test]
    fn totals_by_day_and_both_ways() {
        let db = Db::open_in_memory().unwrap();
        let now = t(20, 12, 0);
        // Monday: 7 min + 7 min + 38 min = 52 exact.
        insert(&db, t(14, 9, 0), t(14, 9, 7), &[]).unwrap();
        insert(&db, t(14, 10, 0), t(14, 10, 7), &[]).unwrap();
        insert(&db, t(14, 11, 0), t(14, 11, 38), &["a".into()]).unwrap();
        // Late Tuesday into Wednesday: belongs to Tuesday.
        insert(&db, t(15, 23, 30), t(16, 0, 30), &[]).unwrap();
        // The Sunday before is another week.
        insert(&db, t(13, 9, 0), t(13, 10, 0), &[]).unwrap();

        let week = blocks_between(&db, t(14, 0, 0).date(), t(20, 0, 0).date()).unwrap();
        assert_eq!(week.len(), 4);
        let days = by_day(&week, now, 15);
        let mon = days[&t(14, 0, 0).date()];
        assert_eq!(mon.rounded_h, 0.75);
        assert_eq!(mon.exact_s, 52 * 60);
        assert_eq!(mon.exact_rounded_h(15), 0.75);
        assert_eq!(days[&t(15, 0, 0).date()].rounded_h, 1.0);
        assert!(!days.contains_key(&t(16, 0, 0).date()));

        let weeks = weekly_hours(&db, t(17, 0, 0).date(), 2, now, 15).unwrap();
        assert_eq!(
            weeks,
            vec![(t(7, 0, 0).date(), 1.0), (t(14, 0, 0).date(), 1.75)]
        );
    }

    #[test]
    fn exact_total_can_differ_from_the_sum_of_rounded_blocks() {
        let blocks: Vec<Block> = (0..3)
            .map(|i| Block {
                id: i,
                started_at: t(14, 9 + i as u32, 0),
                ended_at: Some(t(14, 9 + i as u32, 7)),
                notified: false,
                tasks: vec![],
            })
            .collect();
        let tot = totals(&blocks, t(14, 18, 0), 15);
        assert_eq!(tot.rounded_h, 0.0);
        assert_eq!(tot.exact_rounded_h(15), 0.25);
    }

    #[test]
    fn running_block_counts_up_to_now() {
        let db = Db::open_in_memory().unwrap();
        start(&db, t(14, 9, 0)).unwrap();
        let b = running(&db).unwrap().unwrap();
        assert_eq!(rounded_h(b.duration_s(t(14, 10, 20)), 15), 1.25);
    }

    #[test]
    fn suggests_cards_worked_on_during_the_block() {
        use crate::core::model::{Phase, SessionRecord};
        let db = Db::open_in_memory().unwrap();
        let board = db.add_board("Work").unwrap();
        let list = db.lists(board).unwrap()[0].id;
        let card = db.add_card(list, "Login bug", t(1, 8, 0)).unwrap();
        let other = db.add_card(list, "Before", t(1, 8, 0)).unwrap();
        let session = |card, s, e| SessionRecord {
            kind: Phase::Focus,
            card_id: Some(card),
            started_at: s,
            ended_at: e,
            duration_s: (e - s).num_seconds(),
            planned_s: 1500,
            completed: true,
            interruptions: vec![],
        };
        db.insert_session(&session(other, t(14, 8, 0), t(14, 8, 25)))
            .unwrap();
        db.insert_session(&session(card, t(14, 9, 10), t(14, 9, 35)))
            .unwrap();
        db.insert_session(&session(card, t(14, 9, 40), t(14, 10, 5)))
            .unwrap();
        let id = insert(&db, t(14, 9, 0), t(14, 10, 0), &[]).unwrap();
        let b = block(&db, id).unwrap().unwrap();
        assert_eq!(suggest_tasks(&db, &b, t(14, 12, 0)).unwrap(), ["Login bug"]);
        add_task(&db, id, "Client call").unwrap();
        let h = task_history(&db).unwrap();
        assert_eq!(h[0], "Client call");
        assert!(h.contains(&"Login bug".to_string()));
        assert_eq!(matching(&h, "log", &[], 5), ["Login bug"]);
        assert_eq!(matching(&h, "call", &[], 5), ["Client call"]);
        assert!(matching(&h, "call", &["client call".into()], 5).is_empty());
    }

    #[test]
    fn exports() {
        let db = Db::open_in_memory().unwrap();
        insert(
            &db,
            t(14, 9, 0),
            t(14, 9, 45),
            &["a, b".into(), "<c>".into()],
        )
        .unwrap();
        insert(&db, t(15, 23, 30), t(16, 0, 30), &[]).unwrap();
        let blocks = blocks_between(&db, t(14, 0, 0).date(), t(20, 0, 0).date()).unwrap();
        let now = t(20, 0, 0);
        let csv = export_csv(&blocks, now, 15);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "date,start,end,minutes,hours,tasks");
        assert_eq!(lines[1], "2026-12-14,09:00,09:45,45,0.75,\"a, b; <c>\"");
        assert_eq!(lines[2], "2026-12-15,23:30,2026-12-16 00:30,60,1,");
        let html = export_html(&blocks, t(14, 0, 0).date(), t(20, 0, 0).date(), now, 15);
        assert!(html.contains("<li>&lt;c&gt;</li>"));
        assert!(html.contains("1.75 h"));
    }
}
