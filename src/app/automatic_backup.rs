//! Automatic backups: at most one a day, in a folder of their own in the app's data folder, in the
//! same format as a backup by hand, so "Check file" and "Restore" take them.
//!
//! The data is collected with the App locked, as for a backup by hand. The rest (comparing,
//! writing, deleting) is AutomaticBackup::run, which the shell runs on a thread of its own.
//!
//! The names of the files are the only record of when backups were made, so nothing else can
//! disagree with the folder. Only a file whose name is exactly one this module makes is ever
//! counted or deleted, and old ones are deleted only after a new one is on the disk and was found
//! to be one that can be restored. How many are kept counts days and months that have a backup,
//! not the time that has passed: after a year without the app, or with a wrong clock, the old
//! backups are still there. The largest one is kept too: after a damaged database was set aside, or
//! many notes were deleted, the small backups that follow would otherwise push out the last full
//! one within days.

use std::cmp::Reverse;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use serde::Serialize;

use super::App;
use crate::backup::{Backup, same_but_time};
use crate::files;
use crate::system::create_private_dir;
use crate::t;

/// Of each of this many last days that have a backup, the newest is kept.
const DAYS: usize = 7;
/// Of each of this many last months that have a backup, the newest is kept.
const MONTHS: usize = 12;
/// While there are backups from after today, the clock was or is wrong, and nothing is deleted.
/// One of them can be years ahead, so this ends at this many files: more than two months of daily
/// backups. From then on the ones up to today are thinned out as usual; those ahead stay.
const KEPT_WITH_WRONG_CLOCK: usize = 80;
/// The name of a backup: the local time it was made.
const NAME: &str = "automatic-%Y%m%d-%H%M%S.json";

fn file_name(made: NaiveDateTime) -> String {
    made.format(NAME).to_string()
}

/// When the backup with this name was made; None for a name this module does not make.
fn made_at(name: &str) -> Option<NaiveDateTime> {
    let made = NaiveDateTime::parse_from_str(name, NAME).ok()?;
    // Parsing also takes other forms, such as numbers without their zeros.
    (file_name(made) == name).then_some(made)
}

/// An automatic backup in the folder.
#[derive(Clone, Copy)]
struct Stored {
    made: NaiveDateTime,
    /// None when it could not be read: the file may be the largest, so it is not deleted.
    size: Option<u64>,
}

/// The automatic backups in the folder, the newest first; none when there is no folder yet.
fn stored(folder: &Path) -> io::Result<Vec<Stored>> {
    let entries = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let size = entry.metadata().ok().map(|m| m.len());
            let made = entry.file_name().to_str().and_then(made_at);
            found.extend(made.map(|made| Stored { made, size }));
        }
    }
    found.sort_unstable_by_key(|file| Reverse(file.made));
    Ok(found)
}

/// Whether value is the next new one of at most limit; seen has those before it. Equal values
/// come one after another.
fn is_new<T: PartialEq>(seen: &mut Vec<T>, value: T, limit: usize) -> bool {
    let new = seen.len() < limit && seen.last() != Some(&value);
    if new {
        seen.push(value);
    }
    new
}

/// Which of the backups (the newest first) are no longer kept.
fn outdated(stored: &[Stored], today: NaiveDate) -> Vec<NaiveDateTime> {
    let ahead = stored.partition_point(|file| file.made.date() > today);
    if ahead > 0 && stored.len() <= KEPT_WITH_WRONG_CLOCK {
        return Vec::new();
    }
    let (mut days, mut months) = (Vec::new(), Vec::new());
    let past = &stored[ahead..];
    // Of equal ones the last is taken: from the oldest on, that is the newest.
    let largest = (past.iter().rev().max_by_key(|file| file.size)).map(|file| file.made);
    let mut old = past.to_vec();
    old.retain(|&Stored { made, size }| {
        let of_day = is_new(&mut days, made.date(), DAYS);
        let of_month = is_new(&mut months, (made.year(), made.month()), MONTHS);
        !of_day && !of_month && Some(made) != largest && size.is_some()
    });
    old.into_iter().map(|file| file.made).collect()
}

/// One automatic backup in the backup window.
#[derive(Debug, PartialEq, Serialize)]
pub struct AutomaticBackupItem {
    path: String,
    /// The local date and time it was made.
    date: String,
}

/// The automatic backups in the folder (see App::backup_folder), the newest first.
pub fn automatic_backups(folder: &Path) -> Result<Vec<AutomaticBackupItem>, String> {
    let stored = stored(folder).map_err(|e| t!("automatic_backup.not_listed", error = e))?;
    let item = |made: NaiveDateTime| AutomaticBackupItem {
        path: folder.join(file_name(made)).display().to_string(),
        date: made.format("%Y-%m-%d %H:%M").to_string(),
    };
    Ok(stored.into_iter().map(|file| item(file.made)).collect())
}

/// What App remembers about automatic backups while it runs.
#[derive(Default)]
pub(super) struct Attempts {
    /// The day of the last attempt: there is one a day, so a problem does not repeat all day.
    last: Option<NaiveDate>,
    /// A problem was reported; once per start is enough.
    reported: bool,
}

/// A backup that is due, with all it needs to be made without the App.
pub struct AutomaticBackup {
    data: Backup,
    folder: PathBuf,
    made: NaiveDateTime,
}

impl AutomaticBackup {
    /// Writes the backup unless it would be the same as the newest one up to now, then deletes those
    /// that are no longer kept. Can take long: run it without the App lock, then call
    /// automatic_backup_done.
    pub fn run(self) -> Result<(), String> {
        let json = self.data.to_json()?;
        // The rows take more memory than the text, and are not needed any more.
        drop(self.data);
        let path = self.folder.join(file_name(self.made));
        let restorable = Backup::parse(json.as_bytes()).map(drop);
        let files = stored(&self.folder).map_err(|e| e.to_string())?;
        // One that cannot be read counts as different: another backup is the safe side.
        // One dated ahead, from a wrong clock, would look like a change every day until its date.
        let newest = files.iter().find(|file| file.made <= self.made);
        let unchanged = newest.is_some_and(|newest| {
            std::fs::read(self.folder.join(file_name(newest.made)))
                .is_ok_and(|old| same_but_time(&old, json.as_bytes()))
        });
        if !unchanged {
            create_private_dir(&self.folder)
                .and_then(|()| files::create(&path, |f| f.write_all(json.as_bytes())))
                .map_err(|e| e.to_string())?;
        }
        // Written all the same, as it may be repaired by hand, but it replaces no other.
        restorable.map_err(|e| t!("automatic_backup.not_restorable", error = e))?;
        if unchanged {
            return Ok(());
        }
        let files = stored(&self.folder).map_err(|e| e.to_string())?;
        for old in outdated(&files, self.made.date()) {
            // One that cannot be deleted now is tried again after the next backup.
            let _ = std::fs::remove_file(self.folder.join(file_name(old)));
        }
        Ok(())
    }
}

impl App {
    /// Where the automatic backups are.
    pub fn backup_folder(&self) -> PathBuf {
        self.paths.backups.clone()
    }

    /// The automatic backup to make now, if one is due; the shell asks after each tick and runs it
    /// with the App lock released.
    pub fn automatic_backup_due(&mut self) -> Option<AutomaticBackup> {
        let now = chrono::Local::now().naive_local();
        self.automatic_backup_at(now, cfg!(feature = "demo") && !cfg!(test))
    }

    /// The demo makes none: its data is invented and gone after it ends.
    fn automatic_backup_at(&mut self, now: NaiveDateTime, demo: bool) -> Option<AutomaticBackup> {
        if demo || self.read_only || !self.settings.backup.automatic {
            return None;
        }
        // Today's play time comes with the Steam files, and the databases are closed while an
        // update is installed: wait for both.
        if self.local_loading() || self.notes_closed_for_update {
            return None;
        }
        if self.backup_attempts.last.replace(now.date()) == Some(now.date()) {
            return None;
        }
        self.collect_automatic_backup(now).unwrap_or_else(|e| {
            self.automatic_backup_done(Err(e));
            None
        })
    }

    /// None when there is one of today already, made before the app was started again.
    fn collect_automatic_backup(
        &self,
        made: NaiveDateTime,
    ) -> Result<Option<AutomaticBackup>, String> {
        let folder = self.backup_folder();
        let files = stored(&folder).map_err(|e| e.to_string())?;
        if files.iter().any(|file| file.made.date() == made.date()) {
            return Ok(None);
        }
        self.settings_are_the_users()?;
        let mut data = self.collect_backup()?;
        // It changes every day without a change by the user, and a restore does not take it over.
        data.settings.update.last_check = None;
        Ok(Some(AutomaticBackup { data, folder, made }))
    }

    /// Tells the user when there is a problem with the automatic backup, once per start.
    pub fn automatic_backup_done(&mut self, result: Result<(), String>) {
        if let Err(e) = result
            && !std::mem::replace(&mut self.backup_attempts.reported, true)
        {
            self.push_error(t!("automatic_backup.failed", error = e));
        }
    }

    /// Another attempt today: a restore has replaced what could not be backed up.
    pub(super) fn retry_automatic_backup(&mut self) {
        self.backup_attempts.last = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::super::backup::tests::{Pc, used};
    use super::*;
    use crate::history::{History, PlaySource, Total};
    use crate::model::Price;
    use crate::region::Region;
    use crate::settings::SettingsLoss;
    use crate::state::Source;

    fn at(text: &str) -> NaiveDateTime {
        text.parse().unwrap()
    }

    fn day(text: &str) -> NaiveDateTime {
        at(&format!("{text}T10:00:00"))
    }

    fn days(texts: &[&str]) -> Vec<NaiveDateTime> {
        texts.iter().map(|text| day(text)).collect()
    }

    /// Backups of one size.
    fn sized(made: &[NaiveDateTime], size: u64) -> Vec<Stored> {
        let size = Some(size);
        made.iter().map(|&made| Stored { made, size }).collect()
    }

    fn times(stored: &[Stored]) -> Vec<NaiveDateTime> {
        stored.iter().map(|file| file.made).collect()
    }

    /// Makes a backup of this size on each of the days and deletes the old ones after it.
    fn daily(stored: &mut Vec<Stored>, days: impl Iterator<Item = NaiveDate>, size: u64) {
        for today in days {
            let made = today.and_hms_opt(10, 0, 0).unwrap();
            stored.insert(0, sized(&[made], size)[0]);
            let old = outdated(stored, today);
            stored.retain(|file| !old.contains(&file.made));
        }
    }

    /// A computer whose folder of automatic backups is in its own temporary folder.
    fn ready(mut pc: Pc) -> Pc {
        pc.app.paths.backups = pc.file("backups");
        pc
    }

    /// What the shell does after a tick at this time.
    fn tick(pc: &mut Pc, now: &str) {
        if let Some(backup) = pc.app.automatic_backup_at(day(now), false) {
            let result = backup.run();
            pc.app.automatic_backup_done(result);
        }
    }

    /// Starts the app again, then as tick.
    fn start(pc: &mut Pc, now: &str) {
        pc.app.backup_attempts = Attempts::default();
        tick(pc, now);
    }

    /// Everything in the folder, sorted.
    fn names(pc: &Pc) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(pc.app.backup_folder()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn name(date: &str) -> String {
        file_name(day(date))
    }

    /// Puts files with these names into the folder.
    fn put(pc: &Pc, names: &[String]) {
        let folder = pc.app.backup_folder();
        std::fs::create_dir_all(&folder).unwrap();
        for name in names {
            std::fs::write(folder.join(name), "earlier").unwrap();
        }
    }

    /// Ten daily backups in one month: the oldest three are deleted after the next one.
    fn ten_days() -> Vec<String> {
        (1..=10).map(|d| name(&format!("2026-12-{d:02}"))).collect()
    }

    #[test]
    fn at_most_one_a_day_and_only_when_something_changed() {
        let mut pc = ready(used("auto-daily"));
        assert!(names(&pc).is_empty());
        start(&mut pc, "2026-12-20");
        let first = name("2026-12-20");
        assert_eq!(names(&pc), [first.as_str()], "the first start");
        pc.note(1, 9, "new", 200);
        start(&mut pc, "2026-12-20");
        assert_eq!(names(&pc), [first.as_str()], "again on that day");
        tick(&mut pc, "2026-12-21");
        let second = name("2026-12-21");
        assert_eq!(names(&pc), [first.as_str(), &second], "the next day");
        // Only the time is another, and when this computer looked for updates.
        pc.app.settings.update.last_check = Some(77);
        start(&mut pc, "2026-12-22");
        assert_eq!(names(&pc), [first.as_str(), &second], "nothing changed");
        pc.app.settings.filter.unplayed_only ^= true;
        start(&mut pc, "2026-12-23");
        assert_eq!(names(&pc).len(), 3, "a setting changed");
        assert!(pc.app.errors.lines().is_empty());
    }

    /// One start with the clock ahead leaves a file that is the newest by its name for long.
    #[test]
    fn one_dated_ahead_does_not_make_every_day_look_changed() {
        let mut pc = ready(used("auto-ahead"));
        let ahead = name("2027-12-20");
        start(&mut pc, "2027-12-20");
        pc.note(1, 9, "new", 200);
        for date in ["2026-12-20", "2026-12-21", "2026-12-22"] {
            start(&mut pc, date);
        }
        assert_eq!(names(&pc), [name("2026-12-20"), ahead]);
    }

    /// Copies of the last one would push the earlier ones out once there are enough files.
    #[test]
    fn earlier_versions_outlive_a_file_dated_ahead() {
        let mut pc = ready(used("auto-ahead-long"));
        start(&mut pc, "2027-12-20");
        let first: NaiveDate = "2026-08-01".parse().unwrap();
        let mut want = Vec::new();
        for (i, date) in first.iter_days().take(100).enumerate() {
            let date = date.to_string();
            if i < 7 {
                pc.note(1, 9, &format!("version {i}"), 200 + i as i64);
                want.push(name(&date));
            }
            start(&mut pc, &date);
        }
        want.push(name("2027-12-20"));
        assert_eq!(names(&pc), want);
        for (i, file) in want[..7].iter().enumerate() {
            let text = std::fs::read_to_string(pc.app.backup_folder().join(file)).unwrap();
            assert!(text.contains(&format!("version {i}")), "{file}");
        }
    }

    /// The same content in another order in the file would count as a change.
    #[test]
    fn column_widths_do_not_look_changed() {
        let mut pc = ready(Pc::new("auto-widths"));
        let ids = ["name", "tags", "price", "score", "rating", "players"];
        let widths = || ids.map(|id| (id.to_string(), 90)).into();
        pc.app.settings.column_widths = widths();
        start(&mut pc, "2026-12-20");
        for date in ["2026-12-21", "2026-12-22", "2026-12-23"] {
            // Each map has an order of its own.
            pc.app.settings.column_widths = widths();
            start(&mut pc, date);
        }
        assert_eq!(names(&pc), [name("2026-12-20")]);
    }

    #[test]
    fn an_automatic_backup_restores_everything_and_has_no_key() {
        let mut old = ready(used("auto-old"));
        (old.app.note_store.as_mut().unwrap())
            .set_target(1, 1, Region::Tw, Some(500), 7)
            .unwrap();
        old.app.settings.update.last_check = Some(1);
        start(&mut old, "2026-12-20");
        let file = old.app.backup_folder().join(name("2026-12-20"));
        let text = std::fs::read_to_string(&file).unwrap();
        let key = old.app.key.value().unwrap();
        assert!(!text.contains(key.as_str()));
        old.app.settings.update.last_check = None;
        old.app.save_now();
        let mut new = Pc::new("auto-new");
        new.restore(&file).unwrap();
        assert_eq!(new.content(), old.content());
        assert_eq!(new.content()["data"]["targets"][0]["cents"], 500);
        assert_eq!(new.app.settings.views.last().unwrap().name, "My view");
    }

    #[test]
    fn a_year_of_daily_backups_leaves_seven_days_and_twelve_months() {
        let first: NaiveDate = "2026-01-01".parse().unwrap();
        let mut stored = Vec::new();
        daily(&mut stored, first.iter_days().take(400), 5);
        let want = days(&[
            "2027-02-04",
            "2027-02-03",
            "2027-02-02",
            "2027-02-01",
            "2027-01-31",
            "2027-01-30",
            "2027-01-29",
            "2026-12-31",
            "2026-11-30",
            "2026-10-31",
            "2026-09-30",
            "2026-08-31",
            "2026-07-31",
            "2026-06-30",
            "2026-05-31",
            "2026-04-30",
            "2026-03-31",
        ]);
        assert_eq!(times(&stored), want);
    }

    /// As after a damaged database was set aside: the small backups must not push out the last full
    /// one, which is not the newest of its month.
    #[test]
    fn the_largest_is_kept_until_the_data_has_grown_past_it() {
        let first: NaiveDate = "2026-12-01".parse().unwrap();
        let mut days = first.iter_days();
        let mut stored = Vec::new();
        let last_full = day("2026-12-10");
        daily(&mut stored, days.by_ref().take(10), 1000);
        daily(&mut stored, days.by_ref().take(60), 10);
        let full: Vec<Stored> = (stored.iter().copied())
            .filter(|file| file.size == Some(1000))
            .collect();
        assert_eq!(times(&full), [last_full]);
        // Seven days, the ends of two months and the full one.
        assert_eq!(stored.len(), 10);
        daily(&mut stored, days.by_ref().take(1), 1000);
        assert!(!times(&stored).contains(&last_full), "as large as it");
        assert_eq!(stored.len(), 9);
    }

    #[test]
    fn one_of_unknown_size_is_not_deleted() {
        let days: Vec<_> = (1..=10).map(|d| day(&format!("2026-12-{d:02}"))).collect();
        let mut stored = sized(&days, 5);
        stored.reverse();
        let today = day("2026-12-10").date();
        assert_eq!(outdated(&stored, today), [days[2], days[1], days[0]]);
        stored[8].size = None;
        assert_eq!(outdated(&stored, today), [days[2], days[0]]);
    }

    /// Days and months without a backup do not count, however long they are.
    #[test]
    fn gaps_do_not_use_up_what_is_kept() {
        let mut stored = days(&[
            "2027-03-05",
            "2027-03-01",
            "2027-02-20",
            "2026-12-24",
            "2026-12-20",
            "2026-06-01",
            "2024-06-30",
            "2024-06-29",
            "2024-06-01",
            "2020-01-02",
            "2020-01-01",
        ]);
        let second = at("2027-03-05T08:00:00");
        stored.insert(1, second);
        let mut want = days(&["2024-06-29", "2024-06-01", "2020-01-01"]);
        want.insert(0, second);
        let stored = sized(&stored, 5);
        assert_eq!(outdated(&stored, day("2027-03-05").date()), want);
        let much_later = day("2050-01-01").date();
        assert_eq!(outdated(&stored, much_later), want, "time alone is nothing");
    }

    #[test]
    fn a_wrong_clock_deletes_nothing_for_long() {
        let last: NaiveDate = "2026-12-20".parse().unwrap();
        let ahead = day("2099-01-01");
        let mut stored = vec![ahead, ahead];
        stored.extend(
            std::iter::successors(Some(last), NaiveDate::pred_opt)
                .take(KEPT_WITH_WRONG_CLOCK - 2)
                .map(|d| d.and_hms_opt(10, 0, 0).unwrap()),
        );
        assert_eq!(stored.len(), KEPT_WITH_WRONG_CLOCK);
        assert_eq!(outdated(&sized(&stored, 5), last), []);
        stored.push(day("2026-01-01"));
        let mut files = sized(&stored, 5);
        // One ahead does not count as the largest: its content may be older than its date.
        files[0].size = Some(9);
        files[70].size = Some(7);
        let old = outdated(&files, last);
        assert!(!old.contains(&stored[70]), "the largest up to today");
        assert!(!old.is_empty());
        assert!(!old.contains(&ahead), "those ahead are never deleted");
        assert!(!old.contains(&stored[2]), "nor is today's");
        // Without one ahead there is no reason to wait.
        assert!(!outdated(&files[2..20], last).is_empty());
    }

    #[test]
    fn a_clock_that_goes_back_deletes_nothing_and_makes_no_loop() {
        let mut pc = ready(used("auto-clock"));
        let mut want = ten_days();
        want.push(name("2027-06-01"));
        put(&pc, &want);
        tick(&mut pc, "2026-12-15");
        want.insert(10, name("2026-12-15"));
        assert_eq!(names(&pc), want);
        pc.note(1, 9, "new", 200);
        for _ in 0..3 {
            tick(&mut pc, "2026-12-15");
            start(&mut pc, "2026-12-15");
        }
        assert_eq!(names(&pc), want, "still one of that day");
    }

    #[test]
    fn old_ones_are_deleted_only_after_a_new_one_was_written() {
        let mut pc = ready(used("auto-prune"));
        let before = ten_days();
        put(&pc, &before);
        start(&mut pc, "2026-12-10");
        assert_eq!(names(&pc), before, "there is one of today");
        start(&mut pc, "2026-12-11");
        let mut want = before[4..].to_vec();
        want.push(name("2026-12-11"));
        assert_eq!(names(&pc), want);
    }

    #[test]
    fn the_largest_file_stays_in_the_folder() {
        let mut pc = ready(used("auto-largest"));
        let before = ten_days();
        put(&pc, &before);
        let full = pc.app.backup_folder().join(&before[1]);
        std::fs::write(full, vec![b' '; 1_000_000]).unwrap();
        start(&mut pc, "2026-12-11");
        let mut want = vec![before[1].clone()];
        want.extend_from_slice(&before[4..]);
        want.push(name("2026-12-11"));
        assert_eq!(names(&pc), want);
    }

    #[test]
    fn files_with_other_names_are_never_deleted() {
        let mut pc = ready(used("auto-names"));
        let mut others = [
            "automatic-20250101-100000.json.bak",
            "automatic-20250101-100000.json.12.tmp",
            "automatic-20250101-100000 (2).json",
            "Automatic-20250102-100000.json",
            "automatic-20250230-100000.json",
            "automatic-2025013-100000.json",
            "automatic-+20250103-100000.json",
            "automatic-20250104.json",
            "before-restore-20250101-100000.json",
            "notes.json",
        ]
        .map(String::from)
        .to_vec();
        for other in &others {
            assert_eq!(made_at(other), None, "{other}");
        }
        put(&pc, &others);
        let folder = name("2025-01-05");
        std::fs::create_dir(pc.app.backup_folder().join(&folder)).unwrap();
        others.push(folder);
        put(&pc, &ten_days());
        start(&mut pc, "2026-12-11");
        let left = names(&pc);
        for other in &others {
            assert!(left.contains(other), "{other}");
        }
        assert_eq!(left.len(), others.len() + DAYS);
    }

    /// Neither is anything deleted, and the reason is told once.
    #[test]
    fn nothing_is_made_of_data_that_could_not_be_read() {
        type Damage = fn(&mut Pc);
        let cases: [(&str, Damage); 4] = [
            ("notes", |pc| pc.app.note_store = None),
            ("history", |pc| {
                pc.app.history.close();
                pc.app.history = History::default();
            }),
            ("unread", |pc| {
                pc.app.settings_loss = Some(SettingsLoss::Unread(None));
            }),
            ("corrupt", |pc| {
                pc.app.settings_loss = Some(SettingsLoss::Corrupt("settings.json.bak".into()));
            }),
        ];
        for (what, damage) in cases {
            let mut pc = ready(used(&format!("auto-unread-{what}")));
            put(&pc, &ten_days());
            damage(&mut pc);
            tick(&mut pc, "2026-12-11");
            tick(&mut pc, "2026-12-12");
            assert_eq!(names(&pc), ten_days(), "{what}");
            let lines = pc.app.errors.lines();
            assert_eq!(lines.len(), 1, "{what}: {lines:?}");
            assert!(
                lines[0].starts_with("The automatic backup failed: "),
                "{lines:?}"
            );
        }
    }

    #[test]
    fn a_restore_makes_a_backup_possible_on_the_same_day() {
        let old = used("auto-retry-old");
        let file = old.back_up("backup.json");
        let mut pc = ready(Pc::new("auto-retry"));
        pc.app.settings_loss = Some(SettingsLoss::Unread(None));
        tick(&mut pc, "2026-12-11");
        assert!(names(&pc).is_empty());
        pc.restore(&file).unwrap();
        tick(&mut pc, "2026-12-11");
        assert_eq!(names(&pc), [name("2026-12-11")]);
    }

    #[test]
    fn a_failed_write_is_reported_once_and_deletes_nothing() {
        let mut pc = ready(used("auto-failed"));
        let mut want = ten_days();
        put(&pc, &want);
        // Folders have the names of the next backups.
        for date in ["2026-12-11", "2026-12-12"] {
            want.push(name(date));
            std::fs::create_dir(pc.app.backup_folder().join(name(date))).unwrap();
            tick(&mut pc, date);
        }
        assert_eq!(names(&pc), want);
        assert_eq!(pc.app.errors.lines().len(), 1);
        start(&mut pc, "2026-12-12");
        assert_eq!(names(&pc), want);
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_reported() {
        let mut pc = ready(used("auto-unlisted"));
        std::fs::write(pc.app.backup_folder(), "a file").unwrap();
        tick(&mut pc, "2026-12-11");
        assert_eq!(pc.app.errors.lines().len(), 1);
        let error = automatic_backups(&pc.app.backup_folder()).unwrap_err();
        assert!(
            error.starts_with("The automatic backups could not be listed: "),
            "{error}"
        );
    }

    /// Old backups that work are worth more than a new one that does not.
    #[test]
    fn a_backup_that_cannot_be_restored_replaces_no_other() {
        let mut pc = ready(used("auto-bad"));
        let mut want = ten_days();
        put(&pc, &want);
        // The records are in the file once it was asked for them.
        pc.app.history.export().unwrap();
        pc.sabotage("history.sqlite", "UPDATE prices SET at = -at");
        start(&mut pc, "2026-12-11");
        want.push(name("2026-12-11"));
        assert_eq!(names(&pc), want);
        // The next is the same, so it is not written, but the problem is still there.
        start(&mut pc, "2026-12-12");
        assert_eq!(names(&pc), want);
        let result = pc.app.automatic_backup_at(day("2026-12-13"), false);
        let error = result.unwrap().run().unwrap_err();
        let start = "This backup could not be restored, so no older one was deleted: ";
        assert!(error.starts_with(start), "{error}");
    }

    #[test]
    fn it_waits_for_the_steam_files_and_for_an_update() {
        let mut pc = ready(used("auto-waits"));
        pc.app.paths.notes = pc.file("notes.sqlite");
        let now = day("2026-12-11");
        pc.app.collections.start_loading();
        assert!(pc.app.automatic_backup_at(now, false).is_none());
        pc.app.collections = Source::Ready(Vec::new());
        pc.app.prepare_update().unwrap();
        assert!(pc.app.automatic_backup_at(now, false).is_none());
        pc.app.resume_after_update_failure();
        assert!(pc.app.automatic_backup_at(now, false).is_some());
        assert!(pc.app.errors.lines().is_empty());
    }

    #[test]
    fn the_setting_a_reader_and_the_demo_make_none() {
        let mut pc = ready(used("auto-off"));
        let now = day("2026-12-11");
        assert!(pc.app.automatic_backup_at(now, true).is_none(), "the demo");
        pc.app.read_only = true;
        assert!(pc.app.automatic_backup_at(now, false).is_none(), "bnh");
        pc.app.read_only = false;
        pc.app.settings.backup.automatic = false;
        assert!(pc.app.automatic_backup_at(now, false).is_none(), "off");
        pc.app.settings.backup.automatic = true;
        assert!(pc.app.automatic_backup_due().is_some(), "on again");
        assert!(pc.app.automatic_backup_due().is_none(), "one attempt a day");
    }

    #[test]
    fn the_backup_window_lists_the_newest_first() {
        let pc = ready(Pc::new("auto-list"));
        let folder = pc.app.backup_folder();
        assert_eq!(automatic_backups(&folder), Ok(Vec::new()), "no folder yet");
        put(
            &pc,
            &[
                name("2026-12-10"),
                "automatic-20261211-090507.json".into(),
                "notes.json".into(),
            ],
        );
        let item = |name: &str, date: &str| AutomaticBackupItem {
            path: folder.join(name).display().to_string(),
            date: date.into(),
        };
        let want = [
            item("automatic-20261211-090507.json", "2026-12-11 09:05"),
            item(&name("2026-12-10"), "2026-12-10 10:00"),
        ];
        assert_eq!(automatic_backups(&folder).unwrap(), want);
    }

    /// 5,000 games with 3 years of records: how long the App is locked, against a backup by hand.
    /// Run: cargo test --release --lib -- --ignored perf_automatic_backup --nocapture
    #[test]
    #[ignore]
    fn perf_automatic_backup() {
        let mut pc = ready(Pc::new("auto-perf"));
        let first: NaiveDate = "2026-01-01".parse().unwrap();
        for (n, today) in (0u32..).zip(first.iter_days().take(3 * 365)) {
            // All games on the first day, then ten a day.
            let games = if n == 0 { 0..5000 } else { 0..10 };
            let totals = games.map(|i| Total {
                appid: (n * 10 + i) % 5000 + 1,
                minutes: 60 + n,
                last_played: None,
            });
            (pc.app.history).record_play(1, PlaySource::Local, totals, today);
        }
        let day_of = |i: i64| 1_770_000_000 + i * 86_400;
        for i in 0..20_i64 {
            let prices = (1..=5000).map(|appid| {
                let price = Price {
                    region: Region::Tw,
                    original_cents: 1000,
                    final_cents: 100 + i.unsigned_abs(),
                    discount_pct: 0,
                    updated: Some(day_of(i)),
                };
                (appid, price)
            });
            pc.app.history.record_prices(prices, day_of(i));
        }
        for appid in 1..=5000 {
            pc.note(1, appid, "An invented remark about a game", 100);
        }
        // The records are written before the measurement.
        pc.app.history.export().unwrap();
        let timed = |f: &mut dyn FnMut()| -> Duration {
            let begun = Instant::now();
            f();
            begun.elapsed()
        };
        let by_hand = timed(&mut || drop(pc.back_up("by-hand.json")));
        let mut backup = None;
        let locked = timed(&mut || backup = pc.app.automatic_backup_due());
        let alone = timed(&mut || backup.take().unwrap().run().unwrap());
        println!("locked by hand: {by_hand:?}, automatic: {locked:?}, then without: {alone:?}");
        assert!(locked <= by_hand);
    }
}
