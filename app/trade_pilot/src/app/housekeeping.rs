//! The jobs of the engine (`Engine`) that run once a day on this computer: cleaning up old log files, and the daily backup of the settings.

use super::engine::Engine;
use super::App;
use crate::storage;

impl App {}

impl Engine {
    /// Runs the daily jobs once on every local day the app is running, the first time at the start.
    pub(super) fn housekeeping_tick(&mut self) {
        let today = self.clock.local().date_naive();
        if self.housekeeping_day == Some(today) {
            return;
        }
        self.housekeeping_day = Some(today);
        if cfg!(test) {
            return;
        }
        self.clean_up_logs(today);
        self.daily_backup(today);
    }

    /// Settings > Logs > "Clean up old log files": removes expired daily logs.
    fn clean_up_logs(&mut self, today: chrono::NaiveDate) {
        if !self.settings.view_flags.settings_clean_logs {
            return;
        }
        let Some(dir) = &self.log_book.dir else { return };
        // Nothing is removed while the interval cannot be read: it is reported, and a guess could remove logs that were meant to stay.
        let Ok(days) = crate::setting_numbers::NumberField::CleanupDays.count(&self.settings) else { return };
        let Some(keep_from) = today.checked_sub_days(chrono::Days::new(u64::from(days))) else { return };
        match storage::prune_logs(dir, keep_from) {
            Ok(0) => {}
            Ok(files) => self.log(&format!("Log cleanup: {files} file(s) older than {days} days removed")),
            Err(error) => self.log(&format!("WARNING: the old log files could not be removed: {error}")),
        }
    }

    /// Settings > Database Backup > "Daily Backups Enabled": writes a backup of the settings once a day, unless this computer wrote one
    /// today already (also in an earlier run).
    fn daily_backup(&mut self, today: chrono::NaiveDate) {
        if !self.settings.misc_flags.daily_backup_enabled {
            return;
        }
        let settings = self.current_settings();
        if storage::backup_written_on(&today.format("%Y%m%d").to_string(), &settings.backup_machine_name) {
            return;
        }
        match storage::write_backup(&settings) {
            Ok(path) => self.log(&format!("Daily backup written to {}", path.display())),
            Err(error) => self.log(&format!("WARNING: the daily backup could not be written: {error}")),
        }
    }
}
