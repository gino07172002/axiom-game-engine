//! Writes the players' settings files on a thread of its own: of each file only the newest
//! settings, however many changes come while an earlier one is being written.
use axiom_core::settings::PlayerSettings;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

type Write = fn(&Path, &PlayerSettings) -> std::io::Result<()>;

pub(crate) struct SettingsFiles {
    shared: Arc<(Mutex<State>, Condvar)>,
    write: Write,
}
#[derive(Default)]
struct State {
    /// Settings that are not (all) in their file yet.
    unsaved: BTreeMap<PathBuf, PlayerSettings>,
    writing: bool,
}

impl Default for SettingsFiles {
    fn default() -> Self {
        Self::with(replace_file)
    }
}

impl SettingsFiles {
    fn with(write: Write) -> Self {
        Self {
            shared: Default::default(),
            write,
        }
    }

    /// What will be in the file at `path` once it is written, while it is not.
    pub(crate) fn unsaved(&self, path: &Path) -> Option<PlayerSettings> {
        lock(&self.shared.0).unsaved.get(path).copied()
    }

    pub(crate) fn save(&self, path: PathBuf, settings: PlayerSettings) {
        let mut state = lock(&self.shared.0);
        state.unsaved.insert(path, settings);
        if state.writing {
            return;
        }
        let (shared, write) = (self.shared.clone(), self.write);
        let writer = std::thread::Builder::new()
            .name("axiom-settings-write".into())
            .spawn(move || write_all(&shared, write));
        match writer {
            Ok(_) => state.writing = true,
            Err(e) => eprintln!("settings: no thread to write the file: {e}"),
        }
    }

    /// Waits until everything is written; false when that takes longer than `limit`.
    pub(crate) fn wait(&self, limit: Duration) -> bool {
        let state = lock(&self.shared.0);
        let waited = self
            .shared
            .1
            .wait_timeout_while(state, limit, |state| state.writing);
        waited.is_ok_and(|(state, _)| !state.writing)
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Another program may hold the file for a moment.
const TRIES: usize = 5;

fn write_all((state, done): &(Mutex<State>, Condvar), write: Write) {
    loop {
        let mut now = lock(state);
        let Some((path, settings)) = now.unsaved.iter().next().map(|(p, s)| (p.clone(), *s)) else {
            now.writing = false;
            done.notify_all();
            return;
        };
        drop(now);
        for left in (0..TRIES).rev() {
            match write(&path, &settings) {
                Ok(()) => break,
                Err(_) if left > 0 => std::thread::sleep(Duration::from_millis(200)),
                Err(e) => eprintln!("settings: could not write {}: {e}", path.display()),
            }
        }
        let mut now = lock(state);
        if now.unsaved.get(&path) == Some(&settings) {
            now.unsaved.remove(&path);
        }
    }
}

fn replace_file(path: &Path, settings: &PlayerSettings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, serde_json::to_string_pretty(&settings.to_json())?)?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    static WRITTEN: Mutex<Vec<(PathBuf, f32)>> = Mutex::new(Vec::new());
    fn slowly(path: &Path, settings: &PlayerSettings) -> std::io::Result<()> {
        std::thread::sleep(Duration::from_millis(50));
        let mut written = WRITTEN.lock().unwrap();
        // The first time the file is held by another program.
        written.push((path.to_owned(), settings.music));
        match written.len() {
            1 => Err(std::io::ErrorKind::PermissionDenied.into()),
            _ => Ok(()),
        }
    }

    #[test]
    fn a_slow_disk_gets_the_last_settings_of_each_file_only() {
        let files = SettingsFiles::with(slowly);
        let (a, b) = (PathBuf::from("a"), PathBuf::from("b"));
        let of = |music: f32| PlayerSettings {
            music,
            ..Default::default()
        };
        files.save(b.clone(), of(0.5));
        for i in 0..=100 {
            files.save(a.clone(), of(i as f32 / 100.0));
        }
        assert_eq!(files.unsaved(&a), Some(of(1.0)));
        assert!(!files.wait(Duration::ZERO));
        assert!(files.wait(Duration::from_secs(20)));
        assert_eq!((files.unsaved(&a), files.unsaved(&b)), (None, None));
        let written = WRITTEN.lock().unwrap();
        let last = |path: &PathBuf| written.iter().rfind(|w| w.0 == *path).unwrap().1;
        assert_eq!((last(&a), last(&b)), (1.0, 0.5));
        assert!(written.len() < 50, "{written:?}");
        assert_eq!(written[0], written[1], "tried again");
    }
}
