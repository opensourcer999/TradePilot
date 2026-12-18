//! The log of the app: the lines the Logs page shows, the lines written to the daily log file and the state of that file. The text
//! is masked before it gets here (`Engine::mask_accounts`).

use crate::storage::{append_log, daily_log_path};
use std::collections::VecDeque;
use std::path::PathBuf;

/// The most lines kept in memory, for the Logs page and for the file lines.
const KEPT_LINES: usize = 1000;

/// The log: what is shown, what went to the file, and where the file is.
pub(super) struct LogBook {
    /// The lines the Logs page shows, oldest first.
    pub(super) lines: VecDeque<String>,
    /// The lines as written to the file (every level), oldest first.
    pub(super) file_lines: VecDeque<String>,
    /// The folder of the daily log files; `None` when there is none to write to.
    pub(super) dir: Option<PathBuf>,
    /// Why the log file could not be written, if it could not.
    pub(super) error: Option<String>,
    /// The next line written to the file starts with the restart line.
    pub(super) restart_pending: bool,
    /// Counts the changes of `lines`, so the Logs page builds its text again only after one.
    pub(super) version: u64,
}

impl LogBook {
    /// An empty log writing to `dir` (`error`: why there is no folder); `restart` marks the start of a run in the file.
    pub(super) fn new(dir: Option<PathBuf>, error: Option<String>, restart: bool) -> Self {
        Self { lines: VecDeque::new(), file_lines: VecDeque::new(), dir, error, restart_pending: restart, version: 0 }
    }

    /// Writes one masked `message` of `level` ("INFO", "WARN", "DEBUG") at `now` to the file, and shows it when `shown`.
    pub(super) fn write(&mut self, now: &chrono::DateTime<chrono::Local>, level: &'static str, message: &str, shown: bool) {
        let time = now.format("%d.%m.%Y %H:%M:%S");
        let line = format!("{time}  {level} {message}");
        if let Some(dir) = &self.dir {
            let path = daily_log_path(dir, now.date_naive());
            let result = if self.restart_pending {
                append_log(&path, &format!("------------ Restart: {} ------------\n{line}", now.format("%H:%M:%S")))
            } else {
                append_log(&path, &line)
            };
            self.error = result.err().map(|error| format!("Cannot write log file: {error}"));
            if self.error.is_none() {
                self.restart_pending = false;
            }
        }
        push_kept(&mut self.file_lines, line);
        if shown {
            let message = message.replace(['\r', '\n'], " ");
            let shown_line = if level == "DEBUG" { format!("{time}  DEBUG {message}") } else { format!("{time}  {message}") };
            push_kept(&mut self.lines, shown_line);
            self.version += 1;
        }
    }

    /// Empties what the Logs page shows; the file keeps every line.
    pub(super) fn clear_shown(&mut self) {
        self.lines.clear();
        self.version += 1;
    }
}

/// The level of a log message: a warning starts with "WARNING:".
pub(super) fn level_of(message: &str) -> &'static str {
    if message.starts_with("WARNING:") {
        "WARN"
    } else {
        "INFO"
    }
}

/// Adds `line`, dropping the oldest beyond `KEPT_LINES`.
fn push_kept(lines: &mut VecDeque<String>, line: String) {
    lines.push_back(line);
    if lines.len() > KEPT_LINES {
        lines.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at_noon() -> chrono::DateTime<chrono::Local> {
        chrono::Local.with_ymd_and_hms(2026, 11, 16, 12, 0, 0).unwrap()
    }

    #[test]
    fn a_line_goes_to_the_file_and_is_shown_on_one_line() {
        let mut book = LogBook::new(None, None, false);
        book.write(&at_noon(), "WARN", "WARNING: two\nlines", true);
        book.write(&at_noon(), "DEBUG", "hidden", false);
        book.write(&at_noon(), "DEBUG", "shown", true);
        assert_eq!(book.lines, ["16.11.2026 12:00:00  WARNING: two lines", "16.11.2026 12:00:00  DEBUG shown"]);
        assert_eq!(book.file_lines.len(), 3, "the file gets every line");
        assert_eq!(book.file_lines[0], "16.11.2026 12:00:00  WARN WARNING: two\nlines");
        assert_eq!(book.version, 2, "only shown lines change the page");
    }

    #[test]
    fn only_the_newest_lines_are_kept_in_memory() {
        let mut book = LogBook::new(None, None, false);
        for number in 0..=KEPT_LINES {
            book.write(&at_noon(), "INFO", &number.to_string(), true);
        }
        assert_eq!((book.lines.len(), book.file_lines.len()), (KEPT_LINES, KEPT_LINES));
        assert!(book.lines.front().is_some_and(|line| line.ends_with("  1")), "the oldest went");
    }
}
