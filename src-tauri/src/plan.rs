//! Today's plan: tasks found in the Obsidian daily note by Claude, plus any
//! added by hand, what was promised for each stretch between check-ins and
//! how it went, and the small bit of state an away (screen-locked) run needs.
//! Stored as one JSON file per calendar day, the whole thing rewritten on
//! every change (there is never more than a handful of tasks).
//! A new day starts empty on purpose: unfinished tasks are not carried over,
//! the next analysis repopulates the list straight from that day's note.

use crate::applog;
use crate::config::{self, Config};
use crate::journal;
use chrono::{DateTime, Local, Timelike};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskStatus {
    /// `queued` is what an earlier build saved for picked tasks; read back as
    /// Planned so such a file still loads.
    #[serde(alias = "queued")]
    Planned,
    /// An away run with the screen locked.
    Active,
    Done,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskSource {
    Extracted,
    Manual,
}

/// Whether a task is done at the computer or means getting up from it. Only
/// away tasks ever lock the screen: a timer on "buy tickets" would be absurd.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    #[default]
    Screen,
    Away,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    /// The note's own wording, kept verbatim: it is what de-duplication
    /// matches on, so it must never be reworded.
    pub text: String,
    pub status: TaskStatus,
    pub source: TaskSource,
    pub started_at: Option<DateTime<Local>>,
    pub duration_minutes: Option<u32>,
    /// A time budget read off the note (e.g. "≤30 хв"), never invented.
    #[serde(default)]
    pub suggested_minutes: Option<u32>,
    /// Short display name; empty for tasks saved before it existed, in which
    /// case `text` is shown.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: TaskKind,
    /// "HH:MM" when the note puts a time next to the item.
    #[serde(default)]
    pub scheduled_at: Option<String>,
    /// How many times the note itself says this was carried over.
    #[serde(default)]
    pub postponed: u32,
    /// The scheduled lock for this away task has already fired today.
    #[serde(default)]
    pub auto_locked: bool,
}

impl Task {
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.text
        } else {
            &self.title
        }
    }

    fn open(&self) -> bool {
        matches!(self.status, TaskStatus::Planned | TaskStatus::Active)
    }

    fn minute(&self) -> Option<u32> {
        self.scheduled_at.as_deref().and_then(parse_hm)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recommendation {
    pub task_id: String,
    pub reason: Option<String>,
    pub suggested_minutes: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Done,
    Partial,
    NotDone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOutcome {
    pub task_id: String,
    pub outcome: Outcome,
}

/// What was promised for one stretch between two check-ins, and (once the
/// next check-in has been answered) how it went.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commitment {
    pub started_at: DateTime<Local>,
    pub task_ids: Vec<String>,
    #[serde(default)]
    pub outcomes: Vec<TaskOutcome>,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DayPlan {
    pub date: String,
    next_id: u32,
    pub tasks: Vec<Task>,
    /// Up to three candidates Claude suggests right now.
    pub recommendations: Vec<Recommendation>,
    pub commitments: Vec<Commitment>,
    pub summary_written: bool,
}

impl DayPlan {
    fn next_task_id(&mut self) -> String {
        self.next_id += 1;
        format!("t{}", self.next_id)
    }

    pub fn find(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    fn add_manual(&mut self, text: String) {
        let id = self.next_task_id();
        self.tasks.push(Task {
            id,
            title: text.clone(),
            text,
            status: TaskStatus::Planned,
            source: TaskSource::Manual,
            started_at: None,
            duration_minutes: None,
            suggested_minutes: None,
            kind: TaskKind::Screen,
            scheduled_at: None,
            postponed: 0,
            auto_locked: false,
        });
    }

    /// The stretch being worked on right now: the last one not yet reported on.
    pub fn current(&self) -> Option<&Commitment> {
        self.commitments.iter().rev().find(|c| !c.resolved)
    }

    fn current_mut(&mut self) -> Option<&mut Commitment> {
        self.commitments.iter_mut().rev().find(|c| !c.resolved)
    }
}

fn plans_dir() -> PathBuf {
    config::data_dir().join("plans")
}

fn plan_path(day_key: &str) -> PathBuf {
    plans_dir().join(format!("{day_key}.json"))
}

fn load(day_key: &str) -> DayPlan {
    match std::fs::read_to_string(plan_path(day_key)) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| DayPlan {
            date: day_key.to_string(),
            ..Default::default()
        }),
        Err(_) => DayPlan {
            date: day_key.to_string(),
            ..Default::default()
        },
    }
}

pub fn save(plan: &DayPlan) -> Result<(), String> {
    std::fs::create_dir_all(plans_dir()).map_err(|e| format!("Cannot create the plans folder: {e}"))?;
    let json = serde_json::to_string_pretty(plan).map_err(|e| e.to_string())?;
    std::fs::write(plan_path(&plan.date), json).map_err(|e| format!("Cannot save today's plan: {e}"))
}

pub fn load_today() -> DayPlan {
    load(&crate::state::day_key())
}

/// The plan file is read-modified-written from commands, the analysis and
/// the auto-lock thread; holding this across each round trip keeps one
/// writer from silently undoing another's change.
static PLAN_LOCK: Mutex<()> = Mutex::new(());

pub fn lock() -> MutexGuard<'static, ()> {
    PLAN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn mutate<T>(change: impl FnOnce(&mut DayPlan) -> Result<T, String>) -> Result<(DayPlan, T), String> {
    let _guard = lock();
    let mut plan = load_today();
    let out = change(&mut plan)?;
    save(&plan)?;
    Ok((plan, out))
}

pub fn add_task(text: String) -> Result<DayPlan, String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("Write something first".into());
    }
    mutate(|plan| {
        plan.add_manual(text);
        Ok(())
    })
    .map(|(plan, _)| plan)
}

/// Toggles Done, so clicking an already-done task undoes it.
pub fn complete_task(id: &str) -> Result<DayPlan, String> {
    mutate(|plan| {
        if let Some(task) = plan.find_mut(id) {
            task.status = if task.status == TaskStatus::Done {
                TaskStatus::Planned
            } else {
                TaskStatus::Done
            };
            task.started_at = None;
            task.duration_minutes = None;
        }
        Ok(())
    })
    .map(|(plan, _)| plan)
}

/// Toggles Skipped, the same way.
pub fn skip_task(id: &str) -> Result<DayPlan, String> {
    mutate(|plan| {
        if let Some(task) = plan.find_mut(id) {
            task.status = if task.status == TaskStatus::Skipped {
                TaskStatus::Planned
            } else {
                TaskStatus::Skipped
            };
        }
        Ok(())
    })
    .map(|(plan, _)| plan)
}

/// Adds the task to "now" (the current commitment) or takes it out again.
pub fn commit_task(id: &str) -> Result<DayPlan, String> {
    mutate(|plan| {
        commit_toggle(plan, id, Local::now());
        Ok(())
    })
    .map(|(plan, _)| plan)
}

fn start_in(plan: &mut DayPlan, id: &str, minutes: u32, now: DateTime<Local>) -> Result<Task, String> {
    if plan.find(id).is_none() {
        return Err("That task is no longer on today's list".into());
    }
    // A run whose timer ran out stays Active until resolved; starting another
    // one supersedes it, or the lock would keep reading the expired run.
    for other in plan.tasks.iter_mut().filter(|t| t.status == TaskStatus::Active) {
        other.status = TaskStatus::Planned;
        other.started_at = None;
        other.duration_minutes = None;
    }
    let task = plan.find_mut(id).expect("checked above");
    task.status = TaskStatus::Active;
    task.started_at = Some(now);
    task.duration_minutes = Some(minutes.clamp(1, 180));
    Ok(task.clone())
}

pub fn start_task(id: &str, minutes: u32) -> Result<(DayPlan, Task), String> {
    mutate(|plan| start_in(plan, id, minutes, Local::now()))
}

/// The lock screen's quiet "повернувся раніше": back to Planned, no timer kept.
pub fn abort_task(id: &str) -> Result<DayPlan, String> {
    mutate(|plan| {
        if let Some(task) = plan.find_mut(id) {
            task.status = TaskStatus::Planned;
            task.started_at = None;
            task.duration_minutes = None;
        }
        Ok(())
    })
    .map(|(plan, _)| plan)
}

pub fn active_task() -> Option<Task> {
    load_today()
        .tasks
        .into_iter()
        .find(|t| t.status == TaskStatus::Active && t.started_at.is_some())
}

/// Fires a scheduled away task's lock once: claims it (so it never fires
/// twice) and starts its run. Returns the task when a lock should be shown.
pub fn claim_auto_lock(now: DateTime<Local>) -> Option<Task> {
    let _guard = lock();
    let mut plan = load_today();
    let id = due_auto_lock(&plan, now)?;
    let minutes = plan.find(&id).and_then(|t| t.suggested_minutes).unwrap_or(25);
    if let Some(task) = plan.find_mut(&id) {
        task.auto_locked = true;
    }
    let task = start_in(&mut plan, &id, minutes, now).ok()?;
    if let Err(error) = save(&plan) {
        applog::error(&format!("Cannot save today's plan: {error}"));
        return None;
    }
    Some(task)
}

/// There has to be a notes folder at all before a plan can mean anything; a
/// missing or empty note for today is still worth asking Claude about once
/// (it will just come back with an empty task list), so that is not checked
/// here.
pub fn eligible(cfg: &Config) -> bool {
    cfg.journal_root.as_deref().is_some_and(|root| !root.trim().is_empty())
}

// ---- the hour-by-hour logic (pure, tested below) --------------------------

fn parse_hm(text: &str) -> Option<u32> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn format_hm(minute: u32) -> String {
    let minute = minute.min(24 * 60 - 1);
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn minute_of(now: DateTime<Local>) -> u32 {
    now.hour() * 60 + now.minute()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PrimarySource {
    Schedule,
    Claude,
}

/// The one task the check-in puts first for the coming hour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Primary {
    pub task_id: String,
    pub source: PrimarySource,
    /// "15:00–16:00" when it comes from the schedule.
    pub window: Option<String>,
    pub reason: Option<String>,
}

/// The schedule wins when there is one: the latest unfinished timed task
/// that is due (or due within half an hour), else the next one within the
/// hour. Without a fitting timed task, Claude's first still-open pick.
pub fn primary_suggestion(plan: &DayPlan, now: DateTime<Local>) -> Option<Primary> {
    let now_m = minute_of(now);
    let mut timed: Vec<(u32, &Task)> = plan
        .tasks
        .iter()
        .filter(|t| t.open())
        .filter_map(|t| t.minute().map(|m| (m, t)))
        .collect();
    timed.sort_by_key(|(m, _)| *m);
    let pick = timed
        .iter()
        .rev()
        .find(|(m, _)| *m <= now_m + 30)
        .or_else(|| timed.iter().find(|(m, _)| *m <= now_m + 60));
    if let Some((m, task)) = pick {
        let end = plan
            .tasks
            .iter()
            .filter_map(Task::minute)
            .filter(|other| other > m)
            .min()
            .unwrap_or(m + 60);
        return Some(Primary {
            task_id: task.id.clone(),
            source: PrimarySource::Schedule,
            window: Some(format!("{}–{}", format_hm(*m), format_hm(end))),
            reason: None,
        });
    }
    plan.recommendations
        .iter()
        .find(|r| plan.find(&r.task_id).is_some_and(|t| t.status == TaskStatus::Planned))
        .map(|r| Primary {
            task_id: r.task_id.clone(),
            source: PrimarySource::Claude,
            window: None,
            reason: r.reason.clone(),
        })
}

/// How far behind the schedule: since the earliest timed task still not
/// done. Under a quarter of an hour is not worth saying.
const LAG_WINDOW_MINUTES: u32 = 180;

pub fn lag_minutes(plan: &DayPlan, now: DateTime<Local>) -> Option<u32> {
    let now_m = minute_of(now);
    let earliest = plan
        .tasks
        .iter()
        .filter(|t| t.status == TaskStatus::Planned)
        .filter_map(Task::minute)
        // Older misses are just ✗ on the timeline; counting them would turn
        // one untouched morning item into "5 hours behind" all afternoon.
        .filter(|m| *m < now_m && now_m - *m <= LAG_WINDOW_MINUTES)
        .min()?;
    let lag = now_m - earliest;
    (lag >= 15).then_some(lag)
}

/// Hours kept as promised, out of hours reported on. An hour counts as kept
/// when nothing promised was "ні" and at least one thing was done.
pub fn score(plan: &DayPlan) -> (u32, u32) {
    let (mut kept, mut total) = (0, 0);
    for c in plan.commitments.iter().filter(|c| c.resolved && !c.outcomes.is_empty()) {
        total += 1;
        let any_done = c.outcomes.iter().any(|o| o.outcome == Outcome::Done);
        let any_not = c.outcomes.iter().any(|o| o.outcome == Outcome::NotDone);
        if any_done && !any_not {
            kept += 1;
        }
    }
    (kept, total)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub kept: u32,
    pub total: u32,
    pub closed: u32,
    pub postponed: u32,
    pub avoided: Option<String>,
}

/// Shown (and written to the note) once, at the first check-in after 21:00.
pub fn evening_summary(plan: &DayPlan, now: DateTime<Local>) -> Option<Summary> {
    if now.hour() < 21 || plan.summary_written {
        return None;
    }
    let (kept, total) = score(plan);
    if total == 0 {
        return None;
    }
    let open: Vec<&Task> = plan.tasks.iter().filter(|t| t.status != TaskStatus::Done).collect();
    Some(Summary {
        kept,
        total,
        closed: plan.tasks.iter().filter(|t| t.status == TaskStatus::Done).count() as u32,
        postponed: open.iter().filter(|t| t.postponed > 0).count() as u32,
        avoided: open
            .iter()
            .filter(|t| t.postponed > 0)
            .max_by_key(|t| t.postponed)
            .map(|t| t.display_title().to_string()),
    })
}

/// Closes the stretch just reported on and opens the next one. Done marks
/// the task done; partly/not done leaves it open for later.
pub fn record_checkin(plan: &mut DayPlan, outcomes: &[TaskOutcome], next_ids: &[String], now: DateTime<Local>) {
    if let Some(current) = plan.current_mut() {
        current.outcomes = outcomes
            .iter()
            .filter(|o| current.task_ids.contains(&o.task_id))
            .cloned()
            .collect();
        current.resolved = true;
    }
    for o in outcomes {
        if let Some(task) = plan.find_mut(&o.task_id) {
            match o.outcome {
                Outcome::Done => task.status = TaskStatus::Done,
                Outcome::Partial | Outcome::NotDone => {
                    if task.status != TaskStatus::Skipped {
                        task.status = TaskStatus::Planned;
                    }
                }
            }
            task.started_at = None;
            task.duration_minutes = None;
        }
    }
    let mut ids: Vec<String> = Vec::new();
    for id in next_ids {
        if !ids.contains(id) && plan.find(id).is_some_and(Task::open) {
            ids.push(id.clone());
        }
    }
    ids.truncate(3);
    if !ids.is_empty() {
        plan.commitments.push(Commitment {
            started_at: now,
            task_ids: ids,
            outcomes: Vec::new(),
            resolved: false,
        });
    }
}

pub fn commit_toggle(plan: &mut DayPlan, id: &str, now: DateTime<Local>) {
    if plan.find(id).is_none() {
        return;
    }
    if plan.current().is_none() {
        plan.commitments.push(Commitment {
            started_at: now,
            task_ids: Vec::new(),
            outcomes: Vec::new(),
            resolved: false,
        });
    }
    let current = plan.current_mut().expect("just made sure there is one");
    if let Some(at) = current.task_ids.iter().position(|t| t == id) {
        current.task_ids.remove(at);
    } else {
        current.task_ids.push(id.to_string());
    }
}

/// The scheduled away task whose lock is due now (at its time, up to ten
/// minutes late — a computer switched on later does not lock out of the blue).
pub fn due_auto_lock(plan: &DayPlan, now: DateTime<Local>) -> Option<String> {
    let now_m = minute_of(now);
    plan.tasks
        .iter()
        .filter(|t| t.kind == TaskKind::Away && t.status == TaskStatus::Planned && !t.auto_locked)
        .find(|t| t.minute().is_some_and(|m| now_m >= m && now_m <= m + 10))
        .map(|t| t.id.clone())
}

// ---- Claude CLI analysis -------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendedTaskAnalysis {
    task: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    suggested_minutes: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtractedTask {
    text: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    postponed: Option<u32>,
    #[serde(default)]
    suggested_minutes: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Analysis {
    tasks: Vec<ExtractedTask>,
    #[serde(default)]
    recommended_tasks: Vec<RecommendedTaskAnalysis>,
}

const JSON_SCHEMA: &str = r#"{"type":"object","properties":{"tasks":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"title":{"type":"string"},"kind":{"type":"string","enum":["screen","away"]},"time":{"type":["string","null"]},"postponed":{"type":["integer","null"]},"suggestedMinutes":{"type":["integer","null"]}},"required":["text","title","kind"]}},"recommendedTasks":{"type":"array","items":{"type":"object","properties":{"task":{"type":"string"},"reason":{"type":["string","null"]},"suggestedMinutes":{"type":["integer","null"]}},"required":["task"]}}},"required":["tasks"]}"#;

fn build_prompt(note_text: &str, existing_tasks: &[String]) -> String {
    let known_section = if existing_tasks.is_empty() {
        String::new()
    } else {
        let list = existing_tasks.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n");
        format!(
            "\n\nTasks already tracked for today (do not list these again in `tasks` \
             under any rewording, even if the note's phrasing differs slightly — only \
             include tasks there that are genuinely not covered by anything below):\n{list}"
        )
    };
    format!(
        "You manage someone's day from their Obsidian daily note. Below is the full \
         text of today's note. Extract every distinct task or to-do mentioned \
         anywhere in it, each as an object with `text` (copy the task's own wording, \
         including any time budget it already mentions — do not strip it out) and \
         `suggestedMinutes` (an integer time budget ONLY if the note itself attaches \
         one to that specific item, e.g. \"30 хв\", \"≤15 хв\", \"5 хв\" written next \
         to it; otherwise null — never invent a number that is not in the note). \
         Each task also gets: `title` — a short display name (at most ~40 characters, \
         same language, no emoji, no clock times, no history like \"з 13.10, \
         переносилось двічі\"); `kind` — \"away\" when doing it means physically \
         leaving the computer (gym, stretching, a walk, reading a paper book, guitar, \
         cooking…), otherwise \"screen\" (anything done at the computer or phone: \
         work, buying tickets, messaging people); `time` — \"HH:MM\" only if the note \
         puts a clock time next to that item, else null; `postponed` — how many times \
         the note itself says the item was carried over (\"переносилось двічі\" = 2), \
         else 0. \
         Ignore timestamped log lines such as \"09:10 - did X\": those are an \
         already-completed activity log, not plan items.\n\n\
         Merge aggressively instead of listing near-duplicates as separate tasks:\n\
         - Generic work-session labels are not real tasks on their own and must always \
         collapse into a single \"Робота\" task, even if the note bullets them \
         separately: things like \"найважче з робочого\"/\"hardest work\", \"легкі \
         задачі\"/\"easy tasks\", \"блок 3\"/\"block 3\"/\"session 2\", or any other \
         generic difficulty/priority/session-number label for work in general. Keep a \
         work item separate only when it names something concrete: an actual \
         deliverable, a named person or client, a specific document.\n\
         - When several note items are just sub-steps of preparing for the same single \
         trip, event or errand (e.g. \"buy tickets to X\" and \"book housing for X\"), \
         merge them into one task naming that trip/event/errand, rather than one task \
         per sub-step — unless the note clearly treats them as independent actions to \
         be done separately at different times.{known_section}\n\n\
         Then recommend up to THREE distinct tasks worth considering right now — fewer, \
         or none, if there are not that many sensible candidates; do not invent \
         low-value ones just to fill three slots. A recommended task may be one of the \
         already-tracked tasks above (repeat its text exactly as given) or a new one \
         from `tasks` (repeat its `text` exactly). For each, give a short one-sentence \
         reason written in the same language as the note, and a suggested focus \
         duration in minutes between 5 and 90. If the note has no plan or no tasks at \
         all, return an empty tasks array and an empty recommendedTasks array. Respond \
         with nothing but the JSON.\n\n\
         NOTE TEXT:\n{note_text}"
    )
}

fn strip_code_fence(text: &str) -> &str {
    let text = text.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .unwrap_or(text);
    text.strip_suffix("```").unwrap_or(text).trim()
}

/// Runs the headless `claude` CLI off the caller's thread with a timeout, so a
/// missing binary, a hung process or a slow reply can never block the
/// check-in popup from showing. `--restricted` keeps this a pure text-in,
/// JSON-out call: no Bash/file/web tools, nothing for it to do but read the
/// prompt and answer. `--json-schema` makes the CLI itself validate the shape
/// and hand back a ready-parsed `structured_output` alongside the usual
/// `result` string, which is the primary thing read below.
fn run_claude(prompt: String) -> Result<Analysis, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = Command::new("claude")
            .args([
                "-p",
                &prompt,
                "--model",
                "sonnet",
                "--output-format",
                "json",
                "--restricted",
                "--json-schema",
                JSON_SCHEMA,
            ])
            .stdin(Stdio::null())
            .output();
        let _ = tx.send(result);
    });

    let output = rx
        .recv_timeout(Duration::from_secs(60))
        .map_err(|_| "Timed out waiting for claude".to_string())?
        .map_err(|e| format!("Cannot run the claude CLI: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "claude exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let envelope: serde_json::Value =
        serde_json::from_str(&stdout).map_err(|e| format!("Bad JSON envelope from claude: {e}"))?;

    if let Some(structured) = envelope.get("structured_output") {
        if let Ok(parsed) = serde_json::from_value(structured.clone()) {
            return Ok(parsed);
        }
    }
    let result_text = envelope
        .get("result")
        .and_then(|v| v.as_str())
        .ok_or("claude's response had no result text")?;
    serde_json::from_str(strip_code_fence(result_text))
        .map_err(|e| format!("Cannot parse claude's JSON reply: {e}"))
}

/// Matching extracted text against what is already stored has to ignore case
/// (Claude will not always repeat a task in exactly the same casing); `str`'s
/// `to_lowercase` is Unicode-aware, so this works for Ukrainian text too.
fn norm(text: &str) -> String {
    text.trim().to_lowercase()
}

fn reconcile(plan: &mut DayPlan, analysis: Analysis) {
    for item in analysis.tasks {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        // Claude is told about the existing list and asked not to repeat it, so
        // this exact-match check is just a cheap backstop, not the main defense.
        let known = plan.tasks.iter().any(|t| norm(&t.text) == norm(text));
        if !known {
            let id = plan.next_task_id();
            let title = item
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| t.chars().take(60).collect::<String>())
                .unwrap_or_else(|| text.to_string());
            plan.tasks.push(Task {
                id,
                text: text.to_string(),
                status: TaskStatus::Planned,
                source: TaskSource::Extracted,
                started_at: None,
                duration_minutes: None,
                suggested_minutes: item.suggested_minutes,
                title,
                kind: if item.kind.as_deref() == Some("away") {
                    TaskKind::Away
                } else {
                    TaskKind::Screen
                },
                scheduled_at: item.time.as_deref().and_then(parse_hm).map(format_hm),
                postponed: item.postponed.unwrap_or(0).min(99),
                auto_locked: false,
            });
        }
    }

    plan.recommendations = analysis
        .recommended_tasks
        .into_iter()
        .filter_map(|item| {
            let wanted = norm(&item.task);
            let task_id = plan
                .tasks
                .iter()
                .find(|t| norm(&t.text) == wanted || norm(&t.title) == wanted)?
                .id
                .clone();
            Some(Recommendation {
                task_id,
                reason: item.reason,
                suggested_minutes: item.suggested_minutes,
            })
        })
        .take(3)
        .collect();
}

/// Re-reads today's note, asks Claude to extract tasks and recommend some, and
/// merges the result into the stored plan for today. Never fails loudly: any
/// problem (no notes folder, no CLI, timeout, bad reply) is logged and simply
/// leaves the previously stored plan as it was, so the check-in popup always
/// has *something* to show — even if that is nothing at all.
pub fn analyze_today(cfg: &Config) -> DayPlan {
    let plan = load_today();
    if !eligible(cfg) {
        return plan;
    }
    let note_text = match journal::read_note_for(cfg, &Local::now()) {
        Ok(text) => text,
        Err(error) => {
            applog::warn(&format!("Day plan: cannot read today's note: {error}"));
            return plan;
        }
    };
    if note_text.trim().is_empty() {
        return plan;
    }

    let existing_tasks: Vec<String> = plan.tasks.iter().map(|t| t.text.clone()).collect();
    match run_claude(build_prompt(&note_text, &existing_tasks)) {
        Ok(analysis) => {
            // The call takes a while; anything ticked off meanwhile is kept by
            // merging into a fresh read rather than the copy from before it.
            let _guard = lock();
            let mut fresh = load_today();
            reconcile(&mut fresh, analysis);
            if let Err(error) = save(&fresh) {
                applog::error(&format!("Cannot save today's plan: {error}"));
            }
            fresh
        }
        Err(error) => {
            applog::warn(&format!("Day plan analysis skipped: {error}"));
            plan
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(h: u32, m: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 10, 27, h, m, 0).unwrap()
    }

    fn task(id: &str, title: &str, time: Option<&str>) -> Task {
        Task {
            id: id.into(),
            text: title.into(),
            status: TaskStatus::Planned,
            source: TaskSource::Extracted,
            started_at: None,
            duration_minutes: None,
            suggested_minutes: None,
            title: title.into(),
            kind: TaskKind::Screen,
            scheduled_at: time.map(Into::into),
            postponed: 0,
            auto_locked: false,
        }
    }

    fn plan(tasks: Vec<Task>) -> DayPlan {
        DayPlan {
            date: "2026-10-27".into(),
            tasks,
            ..Default::default()
        }
    }

    fn resolved(outcomes: &[(&str, Outcome)]) -> Commitment {
        Commitment {
            started_at: at(10, 0),
            task_ids: outcomes.iter().map(|(id, _)| id.to_string()).collect(),
            outcomes: outcomes
                .iter()
                .map(|(id, o)| TaskOutcome { task_id: id.to_string(), outcome: *o })
                .collect(),
            resolved: true,
        }
    }

    #[test]
    fn primary_is_the_latest_due_timed_task_with_its_window() {
        let p = plan(vec![
            task("a", "Пінг", Some("10:15")),
            task("b", "Робота", Some("15:00")),
            task("c", "Квитки", Some("17:30")),
        ]);
        let primary = primary_suggestion(&p, at(15, 20)).unwrap();
        assert_eq!(primary.task_id, "b");
        assert_eq!(primary.source, PrimarySource::Schedule);
        assert_eq!(primary.window.as_deref(), Some("15:00–17:30"));
    }

    #[test]
    fn primary_looks_ahead_within_the_hour_then_falls_back_to_claude() {
        let mut p = plan(vec![task("a", "Зал", Some("16:00")), task("b", "Книга", None)]);
        assert_eq!(primary_suggestion(&p, at(15, 10)).unwrap().task_id, "a");
        assert_eq!(primary_suggestion(&p, at(15, 10)).unwrap().window.as_deref(), Some("16:00–17:00"));

        p.tasks[0].status = TaskStatus::Done;
        p.recommendations = vec![Recommendation {
            task_id: "b".into(),
            reason: Some("бо так".into()),
            suggested_minutes: None,
        }];
        let primary = primary_suggestion(&p, at(15, 10)).unwrap();
        assert_eq!(primary.task_id, "b");
        assert_eq!(primary.source, PrimarySource::Claude);
        assert_eq!(primary.reason.as_deref(), Some("бо так"));
    }

    #[test]
    fn primary_is_none_without_schedule_or_open_recommendation() {
        let p = plan(vec![task("a", "Книга", None)]);
        assert!(primary_suggestion(&p, at(12, 0)).is_none());
    }

    #[test]
    fn lag_counts_from_the_earliest_unfinished_timed_task() {
        let mut p = plan(vec![task("a", "Пінг", Some("14:40")), task("b", "Робота", Some("15:00"))]);
        assert_eq!(lag_minutes(&p, at(15, 20)), Some(40));
        p.tasks[0].status = TaskStatus::Done;
        assert_eq!(lag_minutes(&p, at(15, 20)), Some(20));
        assert_eq!(lag_minutes(&p, at(15, 10)), None, "under 15 minutes is not reported");
    }

    #[test]
    fn lag_ignores_misses_older_than_three_hours() {
        let p = plan(vec![task("a", "Ранок", Some("09:00")), task("b", "Робота", Some("14:40"))]);
        assert_eq!(lag_minutes(&p, at(15, 20)), Some(40));
    }

    #[test]
    fn score_keeps_hours_with_a_done_and_no_not_done() {
        let mut p = plan(vec![]);
        p.commitments = vec![
            resolved(&[("a", Outcome::Done), ("b", Outcome::Partial)]),
            resolved(&[("a", Outcome::Done), ("b", Outcome::NotDone)]),
            resolved(&[("a", Outcome::Partial)]),
            resolved(&[]),
        ];
        assert_eq!(score(&p), (1, 3));
    }

    #[test]
    fn evening_summary_only_after_nine_once_and_with_reports() {
        let mut p = plan(vec![task("a", "Пінг", None), task("b", "Спіч", None)]);
        p.tasks[0].status = TaskStatus::Done;
        p.tasks[1].postponed = 2;
        assert!(evening_summary(&p, at(21, 30)).is_none(), "nothing reported yet");
        p.commitments = vec![resolved(&[("a", Outcome::Done)])];
        assert!(evening_summary(&p, at(20, 59)).is_none());
        let s = evening_summary(&p, at(21, 30)).unwrap();
        assert_eq!((s.kept, s.total, s.closed, s.postponed), (1, 1, 1, 1));
        assert_eq!(s.avoided.as_deref(), Some("Спіч"));
        p.summary_written = true;
        assert!(evening_summary(&p, at(22, 0)).is_none());
    }

    #[test]
    fn record_checkin_resolves_current_and_opens_the_next() {
        let mut p = plan(vec![task("a", "Робота", None), task("b", "Квитки", None), task("c", "Зал", None)]);
        commit_toggle(&mut p, "a", at(14, 0));
        commit_toggle(&mut p, "b", at(14, 0));
        let outcomes = vec![
            TaskOutcome { task_id: "a".into(), outcome: Outcome::Done },
            TaskOutcome { task_id: "b".into(), outcome: Outcome::NotDone },
        ];
        record_checkin(&mut p, &outcomes, &["c".into(), "a".into(), "c".into()], at(15, 0));
        assert_eq!(p.tasks[0].status, TaskStatus::Done);
        assert_eq!(p.tasks[1].status, TaskStatus::Planned);
        assert!(p.commitments[0].resolved);
        assert_eq!(p.commitments[0].outcomes.len(), 2);
        let current = p.current().unwrap();
        assert_eq!(current.task_ids, vec!["c".to_string()], "done tasks and repeats are dropped");
        assert_eq!(current.started_at, at(15, 0));
        assert_eq!(score(&p), (0, 1));
    }

    #[test]
    fn record_checkin_with_nothing_next_leaves_no_current() {
        let mut p = plan(vec![task("a", "Робота", None)]);
        commit_toggle(&mut p, "a", at(14, 0));
        record_checkin(&mut p, &[], &[], at(15, 0));
        assert!(p.current().is_none());
    }

    #[test]
    fn commit_toggle_adds_and_removes() {
        let mut p = plan(vec![task("a", "Робота", None)]);
        commit_toggle(&mut p, "a", at(14, 0));
        assert_eq!(p.current().unwrap().task_ids, vec!["a".to_string()]);
        commit_toggle(&mut p, "a", at(14, 5));
        assert!(p.current().unwrap().task_ids.is_empty());
        assert_eq!(p.commitments.len(), 1);
        commit_toggle(&mut p, "missing", at(14, 5));
        assert!(p.current().unwrap().task_ids.is_empty());
    }

    #[test]
    fn auto_lock_is_due_only_for_away_tasks_in_their_ten_minutes() {
        let mut p = plan(vec![task("a", "Гітара", Some("19:00")), task("b", "Робота", Some("19:00"))]);
        assert!(due_auto_lock(&p, at(19, 2)).is_none(), "screen tasks never lock");
        p.tasks[0].kind = TaskKind::Away;
        assert!(due_auto_lock(&p, at(18, 59)).is_none());
        assert_eq!(due_auto_lock(&p, at(19, 2)).as_deref(), Some("a"));
        assert!(due_auto_lock(&p, at(19, 11)).is_none());
        p.tasks[0].auto_locked = true;
        assert!(due_auto_lock(&p, at(19, 2)).is_none());
    }

    #[test]
    fn old_plan_files_still_load() {
        let json = r#"{"date":"2026-10-27","nextId":1,"tasks":[{"id":"t1","text":"Робота","status":"queued","source":"extracted","startedAt":null,"durationMinutes":null}],"recommendations":[]}"#;
        let p: DayPlan = serde_json::from_str(json).unwrap();
        assert_eq!(p.tasks[0].status, TaskStatus::Planned);
        assert_eq!(p.tasks[0].display_title(), "Робота");
        assert_eq!(p.tasks[0].kind, TaskKind::Screen);
        assert!(p.commitments.is_empty());
    }

    #[test]
    fn times_parse_and_format() {
        assert_eq!(parse_hm("9:05"), Some(545));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("ранок"), None);
        assert_eq!(format_hm(545), "09:05");
    }
}
