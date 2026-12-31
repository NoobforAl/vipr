//! A project's change log and metrics (`<project>.history.jsonl`), and the in-memory undo stack.
//!
//! The log is append-only, one JSON object per line, so writing an entry never rewrites the file and a
//! crash can at worst cut off the last line, which reading then skips. Editors keep undo in memory
//! only, and so does ViPr ([`Undo`]); the log is the lasting record of what happened and how long the
//! heavy steps took.

use std::collections::{BTreeMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::workspace::same_path;
use crate::{Error, Result, io_err};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Created,
    Opened,
    Saved,
    ClipAdded,
    ClipRemoved,
    ClipRelinked,
    Reordered,
    SequenceAdded,
    SequenceChanged,
    SequenceRemoved,
    CutsChanged,
    MarksChanged,
    Undone,
    Redone,
    Transcribed,
    Translated,
    Exported,
    Failed,
    /// Written by a newer ViPr.
    #[serde(other)]
    Unknown,
}

impl Kind {
    /// A few words for the History list.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Created => "Project created",
            Kind::Opened => "Opened",
            Kind::Saved => "Saved",
            Kind::ClipAdded => "Recording added",
            Kind::ClipRemoved => "Recording removed",
            Kind::ClipRelinked => "Recording found again",
            Kind::Reordered => "Order changed",
            Kind::SequenceAdded => "Combination added",
            Kind::SequenceChanged => "Combination changed",
            Kind::SequenceRemoved => "Combination removed",
            Kind::CutsChanged => "Cuts changed",
            Kind::MarksChanged => "Marks changed",
            Kind::Undone => "Undone",
            Kind::Redone => "Redone",
            Kind::Transcribed => "Transcribed",
            Kind::Translated => "Translated",
            Kind::Exported => "Exported",
            Kind::Failed => "Failed",
            Kind::Unknown => "Change",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Seconds since 1970.
    pub t: u64,
    pub kind: Kind,
    /// The clip it is about, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<u64>,
    /// What it was about in words: a file name, a language, an export target.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Measurements, such as `audio_seconds`, `elapsed_seconds`, `bytes`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metrics: BTreeMap<String, f64>,
}

impl Entry {
    pub fn new(kind: Kind, detail: impl Into<String>) -> Entry {
        Entry {
            t: crate::workspace::now(),
            kind,
            clip: None,
            detail: detail.into(),
            metrics: BTreeMap::new(),
        }
    }

    pub fn clip(mut self, id: u64) -> Entry {
        self.clip = Some(id);
        self
    }

    /// Adds a measurement. NaN and infinity can't be written as JSON, so they are left out.
    pub fn metric(mut self, name: &str, value: f64) -> Entry {
        if value.is_finite() {
            self.metrics.insert(name.to_string(), value);
        }
        self
    }
}

/// The change log of one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryLog {
    pub path: PathBuf,
}

impl HistoryLog {
    pub fn new(path: impl Into<PathBuf>) -> HistoryLog {
        HistoryLog { path: path.into() }
    }

    /// Appends one entry as one line.
    pub fn append(&self, entry: &Entry) -> Result<()> {
        let mut line = serde_json::to_string(entry).map_err(|e| Error::Json {
            path: self.path.display().to_string(),
            msg: e.to_string(),
        })?;
        line.push('\n');
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(io_err(dir))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(io_err(&self.path))?;
        file.write_all(line.as_bytes()).map_err(io_err(&self.path))
    }

    /// The last `n` entries, oldest first. A missing file is an empty log; damaged lines are skipped.
    pub fn tail(&self, n: usize) -> Vec<Entry> {
        read_entries(&self.path, n)
    }

    /// Moves the log along with its project (Save As of a temporary project). A missing log is fine. A log already at
    /// `path` is never replaced: this one's lines are added to its end.
    pub fn move_to(&mut self, path: &Path) -> Result<()> {
        let old = std::mem::replace(&mut self.path, path.to_path_buf());
        if !old.exists() || same_path(&old, path) {
            return Ok(());
        }
        make_parent(path)?;
        if path.exists() {
            let text = std::fs::read(&old).map_err(io_err(&old))?;
            let mut file = OpenOptions::new()
                .append(true)
                .open(path)
                .map_err(io_err(path))?;
            // a new line first, in case the last one there was cut short; blank lines are skipped
            file.write_all(b"\n")
                .and_then(|()| file.write_all(&text))
                .map_err(io_err(path))?;
        } else if std::fs::rename(&old, path).is_ok() {
            return Ok(());
        } else {
            // another drive: copy, then keep appending to the copy
            std::fs::copy(&old, path).map_err(io_err(path))?;
        }
        let _ = std::fs::remove_file(&old);
        Ok(())
    }

    /// Gives a named project saved under another name its own copy of the log; the old one stays where it is. A log
    /// already at `path` is left as it is and continued.
    pub fn copy_to(&mut self, path: &Path) -> Result<()> {
        let old = std::mem::replace(&mut self.path, path.to_path_buf());
        if old.exists() && !path.exists() {
            make_parent(path)?;
            std::fs::copy(&old, path).map_err(io_err(path))?;
        }
        Ok(())
    }
}

fn make_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    }
    Ok(())
}

fn read_entries(path: &Path, n: usize) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let entries: Vec<Entry> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let skip = entries.len().saturating_sub(n);
    entries.into_iter().skip(skip).collect()
}

/// Numbers every recorded change in the whole app, so where two stacks share one Ctrl+Z (cuts and marks
/// in the player) the newest change can be found: see [`Undo::undo_order`].
static ORDER: AtomicU64 = AtomicU64::new(1);

/// One step: what it was called, the state on the other side of it, and when it was first made.
#[derive(Debug, Clone)]
struct Step<T> {
    what: String,
    state: T,
    order: u64,
}

/// Undo and redo by snapshots: before each change the caller [`record`](Undo::record)s the state it
/// had. Snapshots of a project are a few kilobytes, so this is simpler and safer than inverse steps.
#[derive(Debug, Clone)]
pub struct Undo<T> {
    past: VecDeque<Step<T>>,
    future: Vec<Step<T>>,
    limit: usize,
}

impl<T> Default for Undo<T> {
    fn default() -> Undo<T> {
        Undo::new(100)
    }
}

impl<T> Undo<T> {
    pub fn new(limit: usize) -> Undo<T> {
        Undo {
            past: VecDeque::new(),
            future: Vec::new(),
            limit: limit.max(1),
        }
    }

    /// Remembers `before`, the state just before a change called `what`. Clears redo.
    pub fn record(&mut self, what: impl Into<String>, before: T) {
        self.future.clear();
        self.past.push_back(Step {
            what: what.into(),
            state: before,
            order: ORDER.fetch_add(1, Ordering::Relaxed),
        });
        while self.past.len() > self.limit {
            self.past.pop_front();
        }
    }

    /// The state to go back to, given the `current` one, and what the change was.
    pub fn undo(&mut self, current: T) -> Option<(String, T)> {
        let step = self.past.pop_back()?;
        self.future.push(Step {
            what: step.what.clone(),
            state: current,
            order: step.order,
        });
        Some((step.what, step.state))
    }

    pub fn redo(&mut self, current: T) -> Option<(String, T)> {
        let step = self.future.pop()?;
        self.past.push_back(Step {
            what: step.what.clone(),
            state: current,
            order: step.order,
        });
        Some((step.what, step.state))
    }

    /// What Undo would take back, for its tooltip.
    pub fn next_undo(&self) -> Option<&str> {
        self.past.back().map(|s| s.what.as_str())
    }

    pub fn next_redo(&self) -> Option<&str> {
        self.future.last().map(|s| s.what.as_str())
    }

    /// When the change Undo would take back was made. Of two stacks, undo the higher one first.
    pub fn undo_order(&self) -> Option<u64> {
        self.past.back().map(|s| s.order)
    }

    /// When the change Redo would make again was first made. Of two stacks, redo the lower one first,
    /// since undoing went from newest to oldest.
    pub fn redo_order(&self) -> Option<u64> {
        self.future.last().map(|s| s.order)
    }

    pub fn clear(&mut self) {
        self.past.clear();
        self.future.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vipr-history-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("p.vipr.history.jsonl")
    }

    #[test]
    fn entries_append_and_read_back_in_order_with_their_metrics() {
        let path = temp_file("append");
        let log = HistoryLog::new(&path);
        assert!(log.tail(10).is_empty(), "no file yet");
        log.append(&Entry::new(Kind::Created, "Meeting")).unwrap();
        let done = Entry::new(Kind::Transcribed, "a.mp4")
            .clip(3)
            .metric("audio_seconds", 1082.0)
            .metric("elapsed_seconds", 57.5)
            .metric("broken", f64::NAN);
        log.append(&done).unwrap();
        let back = log.tail(10);
        assert_eq!(back.len(), 2);
        assert_eq!(
            back[1],
            Entry {
                metrics: done.metrics.clone(),
                ..done.clone()
            }
        );
        assert!(!back[1].metrics.contains_key("broken"));
        assert_eq!(log.tail(1), vec![done]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_damaged_or_newer_line_does_not_lose_the_rest() {
        let path = temp_file("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "{\"t\":1,\"kind\":\"saved\"}\n{\"t\":2,\"ki\n\n{\"t\":3,\"kind\":\"teleported\",\"new\":true}\n",
        )
        .unwrap();
        let back = HistoryLog::new(&path).tail(10);
        assert_eq!(back.iter().map(|e| e.t).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(back[1].kind, Kind::Unknown);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_log_moves_with_its_project() {
        let from = temp_file("move-from");
        let to = temp_file("move-to");
        let mut log = HistoryLog::new(&from);
        log.append(&Entry::new(Kind::Created, "")).unwrap();
        log.move_to(&to).unwrap();
        log.append(&Entry::new(Kind::Saved, "")).unwrap();
        assert!(!from.exists());
        assert_eq!(log.tail(5).len(), 2);
        for p in [from, to] {
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        }
    }

    #[test]
    fn a_log_that_is_already_there_is_never_replaced() {
        let kinds =
            |log: &HistoryLog| -> Vec<Kind> { log.tail(9).iter().map(|e| e.kind).collect() };
        let [own, taken, fresh] = ["keep-own", "keep-taken", "keep-fresh"].map(temp_file);
        let target = HistoryLog::new(&taken);
        target.append(&Entry::new(Kind::Opened, "")).unwrap();

        // a named project saved under another name keeps its log
        let mut log = HistoryLog::new(&own);
        log.append(&Entry::new(Kind::Created, "")).unwrap();
        log.copy_to(&taken).unwrap();
        assert_eq!(log.path, taken);
        assert_eq!(kinds(&target), [Kind::Opened]);
        let mut log = HistoryLog::new(&own);
        log.copy_to(&fresh).unwrap();
        log.append(&Entry::new(Kind::Saved, "")).unwrap();
        assert_eq!(kinds(&log), [Kind::Created, Kind::Saved]);
        assert_eq!(kinds(&HistoryLog::new(&own)), [Kind::Created]);

        // a temporary project's log moves, after what is already there
        let mut log = HistoryLog::new(&own);
        log.move_to(&taken).unwrap();
        assert!(!own.exists());
        assert_eq!(kinds(&log), [Kind::Opened, Kind::Created]);

        for p in [own, taken, fresh] {
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        }
    }

    #[test]
    fn undo_and_redo_walk_the_snapshots() {
        let mut u: Undo<i32> = Undo::new(3);
        let mut state = 0;
        for next in 1..=5 {
            u.record(format!("set {next}"), state);
            state = next;
        }
        assert_eq!(u.next_undo(), Some("set 5"));
        // only the last 3 changes can be undone
        for expected in [4, 3, 2] {
            let (_, back) = u.undo(state).unwrap();
            state = back;
            assert_eq!(state, expected);
        }
        assert!(u.undo(state).is_none());
        let (what, again) = u.redo(state).unwrap();
        assert_eq!((what.as_str(), again), ("set 3", 3));
        state = again;
        u.record("set 9", state);
        assert!(u.redo(9).is_none(), "a new change clears redo");
        assert_eq!(u.undo(9).unwrap().1, 3);
    }

    #[test]
    fn two_stacks_sharing_one_shortcut_take_turns_in_the_order_things_happened() {
        let (mut cuts, mut marks): (Undo<i32>, Undo<i32>) = (Undo::default(), Undo::default());
        cuts.record("cut", 0);
        marks.record("mark", 0);
        cuts.record("second cut", 1);
        // newest first: second cut, then the mark, then the first cut
        assert!(cuts.undo_order() > marks.undo_order());
        cuts.undo(2);
        assert!(marks.undo_order() > cuts.undo_order());
        marks.undo(1);
        cuts.undo(1);
        assert!(cuts.undo_order().is_none() && marks.undo_order().is_none());
        // redo goes the other way: the first cut, the mark, the second cut
        assert!(cuts.redo_order() < marks.redo_order());
        cuts.redo(0);
        assert!(marks.redo_order() < cuts.redo_order());
    }
}
