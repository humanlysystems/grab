//! Coordination between concurrent CLI and desktop runs through the data
//! directory (spec §5.5, §7.3, §10.1).
//!
//! [`DataLock`] serialises short read-modify-write steps on shared files
//! (library index, path reservations). [`RunMarker`] shows that a run is
//! still alive: its file stays locked until the process ends, so entries
//! left by a crashed run can be recognised as stale.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

const LOCK_FILE: &str = ".lock";
const RUNS_DIR: &str = "runs";

/// Exclusive lock on the data directory, released on drop.
pub struct DataLock {
    file: File,
}

impl DataLock {
    /// Waits until no other process holds the lock.
    pub fn acquire(data_dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(data_dir)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data_dir.join(LOCK_FILE))?;
        file.lock()?;
        Ok(Self { file })
    }
}

impl Drop for DataLock {
    fn drop(&mut self) {
        // Closing the file releases the lock as well; unlocking first only
        // makes the release immediate.
        let _ = self.file.unlock();
    }
}

/// Held for the whole run; removed when dropped.
pub struct RunMarker {
    id: String,
    path: PathBuf,
    _file: File,
}

impl RunMarker {
    pub fn create(data_dir: &Path) -> io::Result<Self> {
        let runs = data_dir.join(RUNS_DIR);
        fs::create_dir_all(&runs)?;
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let id = format!("{}-{started}", process::id());
        let path = runs.join(format!("{id}.lock"));
        let file = File::create(&path)?;
        file.try_lock().map_err(io::Error::other)?;
        Ok(Self {
            id,
            path,
            _file: file,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for RunMarker {
    fn drop(&mut self) {
        // A marker left behind is unlocked once the process ends, which
        // already marks the run as finished.
        let _ = fs::remove_file(&self.path);
    }
}

/// Whether the run with this ID still holds its marker.
pub fn run_is_alive(data_dir: &Path, run_id: &str) -> bool {
    let path = data_dir.join(RUNS_DIR).join(format!("{run_id}.lock"));
    let Ok(file) = File::open(path) else {
        return false;
    };
    // A failed try_lock means another handle holds it. Locks are per open
    // file description, so this works within one process too.
    file.try_lock().is_err()
}

/// RFC 3339 UTC time with milliseconds: `2026-12-06T14:32:05.123Z`.
pub fn rfc3339_millis(time: SystemTime) -> String {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since_epoch.as_secs();
    let millis = since_epoch.subsec_millis();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let in_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        in_day / 3600,
        in_day / 60 % 60,
        in_day % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn timestamps_are_rfc3339_utc_with_millis() {
        let time = UNIX_EPOCH + Duration::from_millis(1_796_567_525_123);
        assert_eq!(rfc3339_millis(time), "2026-12-06T14:32:05.123Z");
        assert_eq!(rfc3339_millis(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let leap_day = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(rfc3339_millis(leap_day), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn a_run_is_alive_while_its_marker_exists() {
        let data_dir = tempfile::tempdir().unwrap();
        let marker = RunMarker::create(data_dir.path()).unwrap();
        let id = marker.id().to_owned();
        assert!(run_is_alive(data_dir.path(), &id));
        drop(marker);
        assert!(!run_is_alive(data_dir.path(), &id));
        assert!(!run_is_alive(data_dir.path(), "1-2"));
    }

    #[test]
    fn data_lock_can_be_taken_again_after_release() {
        let data_dir = tempfile::tempdir().unwrap();
        drop(DataLock::acquire(data_dir.path()).unwrap());
        let _again = DataLock::acquire(data_dir.path()).unwrap();
    }
}
