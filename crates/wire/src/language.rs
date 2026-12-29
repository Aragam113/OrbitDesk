//! UI language is local to this process. It never sets a network or input language.
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

static RUSSIAN: AtomicBool = AtomicBool::new(false);

/// Android's panel and immersive activity run in different processes. Both
/// read this one app-private file, separate from the desktop layout and pairing.
const FILE: &str = "ui-language";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Language {
    #[default]
    English,
    Russian,
}

impl Language {
    pub fn load(directory: &Path) -> Self {
        match std::fs::read(directory.join(FILE)).as_deref() {
            Ok(b"ru") => Self::Russian,
            _ => Self::English,
        }
    }

    pub fn save(self, directory: &Path) -> io::Result<()> {
        std::fs::create_dir_all(directory)?;
        let temporary = directory.join("ui-language.rust.tmp");
        std::fs::write(
            &temporary,
            if self == Self::Russian { b"ru" } else { b"en" },
        )?;
        std::fs::rename(temporary, directory.join(FILE))
    }

    pub fn current() -> Self {
        if russian() {
            Self::Russian
        } else {
            Self::English
        }
    }

    pub fn activate(self) {
        RUSSIAN.store(self == Self::Russian, Ordering::Relaxed);
    }
}

pub fn russian() -> bool {
    RUSSIAN.load(Ordering::Relaxed)
}

pub fn tr(english: &'static str, russian_text: &'static str) -> &'static str {
    if russian() { russian_text } else { english }
}

/// Keep both sets of format arguments checked by rustc. Only format the
/// selected language, without looking up or modifying user-supplied values.
#[macro_export]
macro_rules! trf {
    ($english:literal, $russian:literal $(, $($args:tt)*)?) => {
        if $crate::language::russian() {
            format!($russian $(, $($args)*)?)
        } else {
            format!($english $(, $($args)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_captions_follow_the_viewer_but_window_titles_and_old_peers_do_not_change() {
        let old = serde_json::json!({
            "id": 0, "label": "Основной монитор", "width": 1920, "height": 1080,
            "fps": 60, "bitrate_kbps": 12000
        });
        let window: crate::Panel = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(window.display_label(), "Основной монитор");
        assert_eq!(serde_json::to_value(&window).unwrap(), old);
        let mut monitor = old;
        monitor["monitor"] = serde_json::json!("Primary");
        let primary: crate::Panel = serde_json::from_value(monitor.clone()).unwrap();
        assert_eq!(primary.display_label(), "Main monitor");
        monitor["monitor"] = serde_json::json!({"At":[-1920,0]});
        let other: crate::Panel = serde_json::from_value(monitor).unwrap();
        assert_eq!(other.display_label(), "Monitor • -1920, 0");
    }

    #[test]
    fn language_survives_restart_and_stays_local_to_each_device() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("orbit-locale-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let pc = root.join("pc");
        let quest = root.join("quest");
        assert_eq!(Language::load(&pc), Language::English);
        assert_eq!(Language::load(&quest), Language::English);
        Language::Russian.save(&pc)?;
        assert_eq!(Language::load(&pc), Language::Russian);
        assert_eq!(Language::load(&quest), Language::English);
        Language::Russian.save(&quest)?;
        Language::English.save(&pc)?;
        assert_eq!(Language::load(&quest), Language::Russian);
        assert_eq!(Language::load(&pc), Language::English);
        std::fs::remove_dir_all(&root)
    }
}
