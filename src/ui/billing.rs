//! Billable time: the panel on Today and Timer, the Billing page, and the
//! editor for a block.

use super::app::{App, ConfirmAction, El, Field, Message, Modal, now};
use super::shell::{action, empty, field, icon_btn, labelled, meter, page, section, vscroll};
use super::style::{self, Btn, P, btn, chip, icon};
use crate::core::billing::{self, Block, Totals, fmt_h};
use crate::core::dates;
use crate::core::model::{Id, Phase};
use chrono::{Duration, NaiveDate, NaiveDateTime};
use iced::widget::{Space, button, column, container, row, space, text};
use iced::{Alignment, Fill, Length, Task};

/// What the billing views show, reloaded after changes.
pub struct BillUi {
    pub running: Option<Block>,
    /// Blocks of the current week (Monday to Sunday), for the goal.
    pub current: Vec<Block>,
    /// Monday of the week on the Billing page.
    pub week: NaiveDate,
    /// Blocks of that week.
    pub blocks: Vec<Block>,
    /// Task lines and card titles, for suggestions while typing.
    pub history: Vec<String>,
    /// Rounded hours of recent weeks, oldest first, for Analytics.
    pub weekly: Vec<(NaiveDate, f64)>,
    /// The task field under the running block.
    pub task: String,
    pub from: String,
    pub to: String,
    /// Folder the timesheet is written to.
    pub folder: String,
}

impl BillUi {
    pub fn new(today: NaiveDate) -> BillUi {
        let week = dates::week_start(today);
        BillUi {
            running: None,
            current: Vec::new(),
            week,
            blocks: Vec::new(),
            history: Vec::new(),
            weekly: Vec::new(),
            task: String::new(),
            from: week.to_string(),
            to: (week + Duration::days(6)).to_string(),
            folder: "~".into(),
        }
    }
}

/// The block being edited or added.
#[derive(Debug, Clone)]
pub struct BillEdit {
    /// `None` for a block added by hand.
    pub id: Option<Id>,
    pub running: bool,
    pub date: String,
    pub start: String,
    pub end: String,
    pub tasks: Vec<String>,
    pub new_task: String,
    /// Lines offered from the focus sessions during the block.
    pub suggested: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum BillMsg {
    Toggle,
    Week(i64),
    ThisWeek,
    New,
    Open(Id),
    Save,
    /// Take one task line out of the block being edited.
    RemoveTask(usize),
    /// Add a suggested line to the block being edited.
    EditPick(String),
    /// Add a suggested line to the running block.
    Pick(String),
    Export {
        html: bool,
    },
}

impl App {
    pub(super) fn bill_step(&self) -> u32 {
        self.cfg.billing.round_min
    }

    pub fn reload_billing(&mut self) {
        let db = &self.db;
        let today = self.today;
        let ws = dates::week_start(today);
        self.bill.running = billing::running(db).unwrap_or_default();
        self.bill.current =
            billing::blocks_between(db, ws, ws + Duration::days(6)).unwrap_or_default();
        let w = self.bill.week;
        self.bill.blocks =
            billing::blocks_between(db, w, w + Duration::days(6)).unwrap_or_default();
        self.bill.history = billing::task_history(db).unwrap_or_default();
        self.bill.weekly =
            billing::weekly_hours(db, today, 12, self.now, self.bill_step()).unwrap_or_default();
    }

    /// This week's totals, counting the running block up to now.
    pub fn bill_week_totals(&self) -> Totals {
        billing::totals(&self.bill.current, self.now, self.bill_step())
    }

    /// Asks once whether a long or overnight block is still going. Never
    /// stops it.
    pub(super) fn bill_check_running(&mut self) {
        let Some(b) = &self.bill.running else { return };
        if b.notified {
            return;
        }
        let long = b.duration_s(self.now) >= 3 * 3600;
        let overnight = self.now.date() > b.day();
        if !(long || overnight) {
            return;
        }
        let id = b.id;
        let since = self.time_text(b.started_at.time());
        if self.live && self.cfg.notifications.enabled {
            crate::notify::send(
                "Still billing?",
                format!(
                    "A billable block has been running since {since}{}. Stop it or fix its end under Billing.",
                    if overnight { " yesterday" } else { "" }
                ),
            );
        }
        let res = billing::set_notified(&self.db, id);
        self.check(res);
        if let Some(b) = &mut self.bill.running {
            b.notified = true;
        }
    }

    pub(super) fn update_billing(&mut self, m: BillMsg) -> Task<Message> {
        match m {
            BillMsg::Toggle => {
                let now = now();
                let res = billing::toggle(&self.db, now);
                match self.check(res) {
                    Some(billing::Toggled::Started(_)) => {
                        self.toast(
                            format!("Billing from {}", self.time_text(now.time())),
                            false,
                        );
                    }
                    Some(billing::Toggled::Stopped(b)) => {
                        let s = b.duration_s(now);
                        self.toast(
                            format!(
                                "Billed {} ({})",
                                dates::human(s),
                                hours(billing::rounded_h(s, self.bill_step()))
                            ),
                            false,
                        );
                        self.reload_billing();
                        // What was done: say it now, while it is fresh.
                        self.modal = Modal::Bill(self.bill_edit(&b, now));
                        self.publish_status();
                        return iced::widget::operation::focus("bill-new-task");
                    }
                    None => {}
                }
                self.reload_billing();
                self.publish_status();
            }
            BillMsg::Week(n) => {
                self.bill.week += Duration::weeks(n);
                self.bill_week_changed();
            }
            BillMsg::ThisWeek => {
                self.bill.week = dates::week_start(self.today);
                self.bill_week_changed();
            }
            BillMsg::New => {
                let day = if self.bill.week <= self.today
                    && self.today <= self.bill.week + Duration::days(6)
                {
                    self.today
                } else {
                    self.bill.week
                };
                self.modal = Modal::Bill(BillEdit {
                    id: None,
                    running: false,
                    date: day.to_string(),
                    start: String::new(),
                    end: String::new(),
                    tasks: Vec::new(),
                    new_task: String::new(),
                    suggested: Vec::new(),
                });
                return iced::widget::operation::focus("bill-start");
            }
            BillMsg::Open(id) => {
                let res = billing::block(&self.db, id);
                if let Some(Some(b)) = self.check(res) {
                    self.modal = Modal::Bill(self.bill_edit(&b, now()));
                }
            }
            BillMsg::Save => self.bill_save(),
            BillMsg::RemoveTask(i) => {
                if let Modal::Bill(e) = &mut self.modal
                    && i < e.tasks.len()
                {
                    e.tasks.remove(i);
                }
            }
            BillMsg::EditPick(t) => {
                if let Modal::Bill(e) = &mut self.modal {
                    if !e.tasks.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                        e.tasks.push(t);
                    }
                    e.new_task.clear();
                }
                return iced::widget::operation::focus("bill-new-task");
            }
            BillMsg::Pick(t) => {
                self.bill.task = t;
                self.bill_add_running_task();
                return iced::widget::operation::focus("bill-task");
            }
            BillMsg::Export { html } => self.bill_export(html),
        }
        Task::none()
    }

    fn bill_week_changed(&mut self) {
        let w = self.bill.week;
        self.bill.from = w.to_string();
        self.bill.to = (w + Duration::days(6)).to_string();
        self.reload_billing();
    }

    /// The editor for a block, with the cards focused on during it offered
    /// as tasks.
    fn bill_edit(&self, b: &Block, now: NaiveDateTime) -> BillEdit {
        let mut suggested = billing::suggest_tasks(&self.db, b, now).unwrap_or_default();
        // The pomodoro still running is not logged yet.
        if let Some(a) = &self.timer.active
            && a.phase == Phase::Focus
            && let Some(t) = a.card_id.and_then(|id| self.card_title(id))
        {
            suggested.push(t);
        }
        suggested.retain(|s| !b.tasks.iter().any(|t| t.eq_ignore_ascii_case(s)));
        suggested.dedup();
        BillEdit {
            id: Some(b.id),
            running: b.running(),
            date: b.day().to_string(),
            start: b.started_at.format("%H:%M").to_string(),
            end: b
                .ended_at
                .map(|e| e.format("%H:%M").to_string())
                .unwrap_or_default(),
            tasks: b.tasks.clone(),
            new_task: String::new(),
            suggested,
        }
    }

    /// Start and end as the editor has them, or why they cannot be read.
    fn bill_times(&self, e: &BillEdit) -> Result<(NaiveDateTime, Option<NaiveDateTime>), String> {
        let day = billing::parse_day(&e.date, self.today)
            .ok_or_else(|| format!("Could not read the date \"{}\".", e.date.trim()))?;
        let start = dates::parse_time(&e.start)
            .ok_or_else(|| "Enter a start time, e.g. 9:00.".to_string())?;
        let start = day.and_time(start);
        if e.running {
            if start > self.now {
                return Err("A running block cannot start in the future.".into());
            }
            return Ok((start, None));
        }
        let end =
            dates::parse_time(&e.end).ok_or_else(|| "Enter an end time, e.g. 9:45.".to_string())?;
        // An end before the start is the next morning.
        let mut end = day.and_time(end);
        if end <= start {
            end += Duration::days(1);
        }
        Ok((start, Some(end)))
    }

    fn bill_save(&mut self) {
        let Modal::Bill(e) = &self.modal else { return };
        let mut e = e.clone();
        let line = std::mem::take(&mut e.new_task);
        if !line.trim().is_empty() {
            e.tasks.push(line.trim().to_string());
        }
        let (start, end) = match self.bill_times(&e) {
            Ok(t) => t,
            Err(msg) => return self.toast(msg, true),
        };
        let res = match (e.id, end) {
            (Some(id), end) => billing::set_times(&self.db, id, start, end)
                .and_then(|_| billing::set_tasks(&self.db, id, &e.tasks)),
            (None, Some(end)) => billing::insert(&self.db, start, end, &e.tasks).map(|_| ()),
            (None, None) => Ok(()),
        };
        if self.check(res).is_some() {
            self.modal = Modal::None;
            self.reload_billing();
            self.publish_status();
        }
    }

    /// Adds what is in the task field to the running block.
    pub(super) fn bill_add_running_task(&mut self) {
        let text = std::mem::take(&mut self.bill.task);
        let Some(b) = &self.bill.running else {
            return self.toast(
                "Start billing first, or add the task to a block under Billing.",
                true,
            );
        };
        let res = billing::add_task(&self.db, b.id, &text);
        self.check(res);
        self.reload_billing();
    }

    pub(super) fn bill_new_task_submit(&mut self) {
        if let Modal::Bill(e) = &mut self.modal {
            let t = std::mem::take(&mut e.new_task);
            let t = t.trim();
            if !t.is_empty() {
                e.tasks.push(t.to_string());
            }
        }
    }

    fn bill_export(&mut self, html: bool) {
        let read = |s: &str| billing::parse_day(s, self.today);
        let (Some(from), Some(to)) = (read(&self.bill.from), read(&self.bill.to)) else {
            return self.toast("Could not read the export dates.", true);
        };
        if to < from {
            return self.toast("The export ends before it starts.", true);
        }
        let res = billing::blocks_between(&self.db, from, to);
        let Some(blocks) = self.check(res) else {
            return;
        };
        let (body, ext) = if html {
            (
                billing::export_html(&blocks, from, to, now(), self.bill_step()),
                "html",
            )
        } else {
            (billing::export_csv(&blocks, now(), self.bill_step()), "csv")
        };
        let dir = App::expand_path(&self.bill.folder);
        let path = dir.join(format!("timesheet-{from}-to-{to}.{ext}"));
        let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, body));
        match res {
            Ok(()) => self.toast(format!("Wrote {}", path.display()), false),
            Err(e) => self.toast(format!("Could not write {}: {e}", path.display()), true),
        }
    }

    // ---- views ----

    fn bill_goal_meter(&self, p: P, t: &Totals, label: &str) -> El<'_> {
        let goal = self.cfg.billing.weekly_goal_h;
        if goal > 0.0 {
            let left = (goal - t.rounded_h).max(0.0);
            meter(
                p,
                format!("{} of {} {label}", hours(t.rounded_h), hours(goal)),
                if left > 0.0 {
                    format!("{} to go", hours(left))
                } else {
                    "goal met".into()
                },
                (t.rounded_h / goal) as f32,
                p.success,
            )
        } else {
            meter(
                p,
                format!("{} {label}", hours(t.rounded_h)),
                String::new(),
                0.0,
                p.success,
            )
        }
    }

    /// Suggestion chips for what is typed, from earlier tasks and cards.
    fn bill_suggestions<'a>(
        &'a self,
        p: P,
        query: &str,
        taken: &[String],
        msg: impl Fn(String) -> Message,
    ) -> Option<El<'a>> {
        let hits = billing::matching(&self.bill.history, query, taken, 5);
        if hits.is_empty() {
            return None;
        }
        let mut r = row![].spacing(6);
        for h in hits {
            r = r.push(
                button(text(h.to_string()).size(12))
                    .padding([3.0, 8.0])
                    .style(btn(p, Btn::Soft))
                    .on_press(msg(h.to_string())),
            );
        }
        Some(r.wrap().vertical_spacing(6).into())
    }

    /// The running block, this week's progress and a field for tasks. Shown
    /// on Today and Timer.
    pub fn bill_panel(&self, p: P) -> El<'_> {
        let t = self.bill_week_totals();
        let mut col = column![self.bill_goal_meter(p, &t, "this week")].spacing(p.u * 1.25);
        match &self.bill.running {
            Some(b) => {
                col = col.push(
                    row![
                        container(Space::new().width(8).height(8))
                            .style(style::panel(p, p.success)),
                        text(format!(
                            "Billing since {}",
                            self.time_text(b.started_at.time())
                        ))
                        .size(13),
                        text(dates::clock(b.duration_s(self.now)))
                            .size(13)
                            .color(p.dim),
                        space::horizontal(),
                        icon_btn(p, Btn::Ghost, "edit", Message::Bill(BillMsg::Open(b.id))),
                        action(
                            p,
                            Btn::Tint(p.success),
                            Some("stop"),
                            "Stop",
                            Message::Bill(BillMsg::Toggle)
                        ),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
                for task in &b.tasks {
                    col = col.push(
                        row![text("·").size(13).color(p.dim), text(task).size(13)].spacing(6),
                    );
                }
                col = col.push(
                    field(
                        p,
                        "What are you working on? Enter adds it",
                        &self.bill.task,
                        Field::BillTask,
                    )
                    .id("bill-task"),
                );
                if let Some(s) = self.bill_suggestions(p, &self.bill.task, &b.tasks, |t| {
                    Message::Bill(BillMsg::Pick(t))
                }) {
                    col = col.push(s);
                }
            }
            None => {
                col = col.push(
                    row![
                        action(
                            p,
                            Btn::Primary,
                            Some("play"),
                            "Start billing",
                            Message::Bill(BillMsg::Toggle)
                        ),
                        style::dim(p, "Tasks can be added during the block or after it.").size(11),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                );
            }
        }
        section(p, "BILLABLE", col)
    }

    pub fn view_billing(&self, p: P) -> El<'_> {
        let step = self.bill_step();
        let week = self.bill.week;
        let this_week = week == dates::week_start(self.today);
        let t = billing::totals(&self.bill.blocks, self.now, step);

        let title = if this_week {
            "Billing · this week".to_string()
        } else {
            format!(
                "Billing · {} – {}",
                week.format("%-d %b"),
                (week + Duration::days(6)).format("%-d %b %Y")
            )
        };
        let toggle: El = match &self.bill.running {
            Some(_) => action(
                p,
                Btn::Tint(p.success),
                Some("stop"),
                "Stop billing",
                Message::Bill(BillMsg::Toggle),
            ),
            None => action(
                p,
                Btn::Primary,
                Some("play"),
                "Start billing",
                Message::Bill(BillMsg::Toggle),
            ),
        };
        let tools = row![
            icon_btn(p, Btn::Ghost, "left", Message::Bill(BillMsg::Week(-1))),
            action(
                p,
                Btn::Ghost,
                None,
                "This week",
                Message::Bill(BillMsg::ThisWeek)
            ),
            icon_btn(p, Btn::Ghost, "right", Message::Bill(BillMsg::Week(1))),
            action(
                p,
                Btn::Soft,
                Some("plus"),
                "Add block",
                Message::Bill(BillMsg::New)
            ),
            toggle,
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .wrap();

        let summary = column![
            self.bill_goal_meter(p, &t, if this_week { "this week" } else { "that week" }),
            text(format!(
                "Each block rounded to the nearest {step} min: {} · Exact total: {} → {}",
                hours(t.rounded_h),
                dates::human(t.exact_s),
                hours(t.exact_rounded_h(step))
            ))
            .size(12)
            .color(p.dim),
        ]
        .spacing(p.u);

        let mut days = column![].spacing(p.u * 1.5);
        let by_day = billing::by_day(&self.bill.blocks, self.now, step);
        if by_day.is_empty() {
            days = days.push(empty(p, "No billable time this week."));
        }
        for (d, dt) in &by_day {
            let mut rows = column![
                row![
                    text(dates::relative(*d, self.today)).size(15),
                    text(d.format("%-d %b").to_string()).size(12).color(p.dim),
                    space::horizontal(),
                    text(hours(dt.rounded_h)).size(14),
                    text(format!(
                        "exact {} → {}",
                        dates::human(dt.exact_s),
                        hours(dt.exact_rounded_h(step))
                    ))
                    .size(11)
                    .color(p.dim),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
            ]
            .spacing(4);
            for b in self.bill.blocks.iter().filter(|b| b.day() == *d) {
                rows = rows.push(self.block_row(p, b));
            }
            days = days.push(
                container(rows)
                    .padding(p.u * 1.5)
                    .width(Fill)
                    .style(style::card(p)),
            );
        }

        let export = column![
            row![
                labelled(
                    p,
                    "FROM",
                    field(p, "2026-12-01", &self.bill.from, Field::BillFrom).width(130)
                ),
                labelled(
                    p,
                    "TO",
                    field(p, "2026-12-31", &self.bill.to, Field::BillTo).width(130)
                ),
                labelled(
                    p,
                    "FOLDER",
                    field(p, "~", &self.bill.folder, Field::BillFolder)
                ),
            ]
            .spacing(p.u * 1.5),
            row![
                action(
                    p,
                    Btn::Soft,
                    None,
                    "Export CSV",
                    Message::Bill(BillMsg::Export { html: false })
                ),
                action(
                    p,
                    Btn::Soft,
                    None,
                    "Export HTML",
                    Message::Bill(BillMsg::Export { html: true })
                ),
                style::dim(p, "HTML prints cleanly to PDF from a browser.").size(11),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .wrap(),
        ]
        .spacing(p.u * 1.25);

        let body = column![
            section(p, "WEEK", summary),
            days,
            section(p, "TIMESHEET", export),
        ]
        .spacing(p.u * 2.0);
        page(p, self.wide(), title, Some(tools.into()), vscroll(p, body))
    }

    fn block_row<'a>(&'a self, p: P, b: &'a Block) -> El<'a> {
        let step = self.bill_step();
        let s = b.duration_s(self.now);
        let end = match b.ended_at {
            None => "now".to_string(),
            Some(e) if e.date() != b.day() => format!("{} +1d", self.time_text(e.time())),
            Some(e) => self.time_text(e.time()),
        };
        let tasks: El = if b.tasks.is_empty() {
            text("No tasks noted").size(12).color(p.dim).into()
        } else {
            text(b.tasks.join(" · ")).size(12).into()
        };
        let mut head = row![
            text(format!("{}–{end}", self.time_text(b.started_at.time())))
                .size(13)
                .width(Length::Fixed(130.0)),
            text(dates::human(s))
                .size(12)
                .color(p.dim)
                .width(Length::Fixed(64.0)),
            chip(p, hours(billing::rounded_h(s, step)), p.success),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if b.running() {
            head = head.push(chip(p, "running", p.success));
        }
        row![
            button(column![head, tasks].spacing(3))
                .width(Fill)
                .padding([5.0, 6.0])
                .style(btn(p, Btn::Ghost))
                .on_press(Message::Bill(BillMsg::Open(b.id))),
            icon_btn(
                p,
                Btn::Danger,
                "trash",
                Message::Ask(ConfirmAction::DeleteBlock(b.id))
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
    }

    pub(super) fn bill_editor<'a>(&'a self, p: P, e: &'a BillEdit) -> El<'a> {
        let step = self.bill_step();
        let preview = match self.bill_times(e) {
            Ok((s, end)) => {
                let secs = (end.unwrap_or(self.now) - s).num_seconds();
                let over = end.is_some_and(|x| x.date() != s.date());
                format!(
                    "{} → billed {}{}",
                    dates::human(secs),
                    hours(billing::rounded_h(secs, step)),
                    if over { " · ends the next day" } else { "" }
                )
            }
            Err(_) => String::new(),
        };
        let end_field: El = if e.running {
            labelled(
                p,
                "END",
                container(text("running").size(13).color(p.dim)).padding([7.0, 0.0]),
            )
        } else {
            labelled(
                p,
                "END",
                field(p, "9:45", &e.end, Field::BillEnd).width(100),
            )
        };
        let mut tasks = column![].spacing(4);
        if e.tasks.is_empty() {
            tasks = tasks.push(empty(p, "No tasks yet."));
        }
        for (i, t) in e.tasks.iter().enumerate() {
            tasks = tasks.push(
                row![
                    text("·").size(13).color(p.dim),
                    text(t).size(13).width(Fill),
                    icon_btn(p, Btn::Danger, "x", Message::Bill(BillMsg::RemoveTask(i))),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        let mut col = column![
            text(match e.id {
                None => "Add billable time",
                Some(_) if e.running => "Running block",
                Some(_) => "Billable block",
            })
            .size(17),
            row![
                labelled(
                    p,
                    "DATE",
                    field(p, "today", &e.date, Field::BillDate).width(130)
                ),
                labelled(
                    p,
                    "START",
                    field(p, "9:00", &e.start, Field::BillStart)
                        .id("bill-start")
                        .width(100)
                ),
                end_field,
            ]
            .spacing(p.u * 1.5),
            text(preview).size(12).color(p.dim),
            labelled(p, "TASKS", tasks),
            field(
                p,
                "Add a task, Enter adds it",
                &e.new_task,
                Field::BillNewTask
            )
            .id("bill-new-task"),
        ]
        .spacing(p.u * 1.5);
        if let Some(s) = self.bill_suggestions(p, &e.new_task, &e.tasks, |t| {
            Message::Bill(BillMsg::EditPick(t))
        }) {
            col = col.push(s);
        }
        let offered: Vec<&String> = e
            .suggested
            .iter()
            .filter(|s| !e.tasks.iter().any(|t| t.eq_ignore_ascii_case(s)))
            .collect();
        if !offered.is_empty() {
            let mut r = row![].spacing(6);
            for s in offered {
                r = r.push(
                    button(
                        row![icon("plus", 12.0, p.dim), text(s.clone()).size(12)]
                            .spacing(4)
                            .align_y(Alignment::Center),
                    )
                    .padding([3.0, 8.0])
                    .style(btn(p, Btn::Soft))
                    .on_press(Message::Bill(BillMsg::EditPick(s.clone()))),
                );
            }
            col = col.push(labelled(
                p,
                "FOCUSED ON DURING IT",
                r.wrap().vertical_spacing(6),
            ));
        }
        let mut buttons = row![].spacing(8);
        if let Some(id) = e.id {
            buttons = buttons.push(action(
                p,
                Btn::Danger,
                Some("trash"),
                "Delete",
                Message::Ask(ConfirmAction::DeleteBlock(id)),
            ));
        }
        buttons = buttons
            .push(space::horizontal())
            .push(action(p, Btn::Ghost, None, "Cancel", Message::CloseModal))
            .push(action(
                p,
                Btn::Primary,
                None,
                "Save",
                Message::Bill(BillMsg::Save),
            ));
        col.push(buttons).into()
    }

    /// A small bar chart of billed hours per week, for Analytics.
    pub fn bill_weekly_chart(&self, p: P) -> El<'_> {
        use super::widgets::Bars;
        let w = &self.bill.weekly;
        let goal = self.cfg.billing.weekly_goal_h;
        let chart = iced::widget::canvas(Bars {
            values: w.iter().map(|(_, h)| *h as f32).collect(),
            labels: w
                .iter()
                .enumerate()
                .map(|(i, (d, _))| {
                    if i % 2 == (w.len() - 1) % 2 {
                        d.format("%-d %b").to_string()
                    } else {
                        String::new()
                    }
                })
                .collect(),
            color: p.success,
            text: p.dim,
            grid: style::alpha(p.outline, 0.8),
            highlight: w.len().checked_sub(1),
            goal: (goal > 0.0).then_some(goal as f32),
        })
        .width(Fill)
        .height(140);
        let avg = if w.len() > 1 {
            // The current week is unfinished; leave it out of the average.
            let done = &w[..w.len() - 1];
            done.iter().map(|(_, h)| h).sum::<f64>() / done.len() as f64
        } else {
            0.0
        };
        let met = w[..w.len().saturating_sub(1)]
            .iter()
            .filter(|(_, h)| goal > 0.0 && *h >= goal)
            .count();
        let mut note = format!(
            "Average {} a week over the last {} weeks",
            hours(avg),
            w.len().saturating_sub(1)
        );
        if goal > 0.0 {
            note = format!("{note} · goal met {met} times");
        }
        section(
            p,
            "BILLABLE HOURS PER WEEK",
            column![chart, text(note).size(12).color(p.dim)].spacing(p.u),
        )
    }
}

/// `0.75 h`, `4 h`.
pub fn hours(h: f64) -> String {
    format!("{} h", fmt_h(h))
}
