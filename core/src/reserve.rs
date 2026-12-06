//! Path reservations shared by concurrent runs (spec §5.5 step 2), kept in
//! `reservations.json` in the data directory. Callers hold the
//! [`DataLock`](crate::datalock::DataLock) around reading and writing.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::datalock::run_is_alive;

const RESERVATIONS_FILE: &str = "reservations.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Reservation {
    path: PathBuf,
    run: String,
}

/// Reservations of runs that are still alive.
#[derive(Debug, Default)]
pub struct Reservations {
    entries: Vec<Reservation>,
}

impl Reservations {
    /// Reads the file and drops entries of finished runs. A missing or
    /// damaged file holds no reservations: it only ever lists paths of
    /// running work, which a damaged file can no longer name.
    pub fn load(data_dir: &Path) -> Self {
        let entries: Vec<Reservation> = fs::read(data_dir.join(RESERVATIONS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let entries = entries
            .into_iter()
            .filter(|entry| run_is_alive(data_dir, &entry.run))
            .collect();
        Self { entries }
    }

    /// Paths reserved by runs other than `run`.
    pub fn held_by_others(&self, run: &str) -> HashSet<PathBuf> {
        self.entries
            .iter()
            .filter(|entry| entry.run != run)
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub fn add(&mut self, run: &str, paths: impl IntoIterator<Item = PathBuf>) {
        self.entries
            .extend(paths.into_iter().map(|path| Reservation {
                path,
                run: run.to_owned(),
            }));
    }

    pub fn release_run(&mut self, run: &str) {
        self.entries.retain(|entry| entry.run != run);
    }

    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(&self.entries).map_err(io::Error::other)?;
        let staged = tempfile::NamedTempFile::new_in(data_dir)?;
        fs::write(staged.path(), json)?;
        staged
            .persist(data_dir.join(RESERVATIONS_FILE))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datalock::RunMarker;

    #[test]
    fn reservations_of_finished_runs_are_dropped() {
        let data_dir = tempfile::tempdir().unwrap();
        let mine = RunMarker::create(data_dir.path()).unwrap();
        let other = RunMarker::create(data_dir.path()).unwrap();
        let mut reservations = Reservations::load(data_dir.path());
        reservations.add(mine.id(), [PathBuf::from("/m/a.mp4")]);
        reservations.add(other.id(), [PathBuf::from("/m/b.mp4")]);
        reservations.add("123-456", [PathBuf::from("/m/stale.mp4")]);
        reservations.save(data_dir.path()).unwrap();

        let loaded = Reservations::load(data_dir.path());
        assert_eq!(
            loaded.held_by_others(mine.id()),
            HashSet::from([PathBuf::from("/m/b.mp4")])
        );
        drop(other);
        let mut loaded = Reservations::load(data_dir.path());
        assert!(loaded.held_by_others(mine.id()).is_empty());
        loaded.release_run(mine.id());
        loaded.save(data_dir.path()).unwrap();
        assert!(Reservations::load(data_dir.path()).entries.is_empty());
    }

    #[test]
    fn damaged_file_holds_nothing() {
        let data_dir = tempfile::tempdir().unwrap();
        fs::write(data_dir.path().join(RESERVATIONS_FILE), "[{").unwrap();
        assert!(Reservations::load(data_dir.path()).entries.is_empty());
    }
}
