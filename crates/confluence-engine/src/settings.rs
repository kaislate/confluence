//! The settings the engine starts with (rate, block, network reach), in a
//! small JSON file next to the device bindings. They are read before the
//! engine exists, so they cannot live in the journal.

use std::path::Path;

use confluence_api::EngineSettings;

/// The file's name, next to `devices.json`.
pub const FILE: &str = "engine.json";

/// The saved settings, or the defaults where none are saved or they cannot be
/// used (then with a warning to show).
pub fn load(path: &Path) -> (EngineSettings, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (EngineSettings::default(), None),
        Err(e) => return (EngineSettings::default(), Some(format!("{} could not be read: {e}", path.display()))),
    };
    let read = serde_json::from_str::<EngineSettings>(&text).map_err(|e| e.to_string());
    match read.and_then(|s| s.check().map(|()| s)) {
        Ok(s) => (s, None),
        Err(e) => {
            (EngineSettings::default(), Some(format!("{} is not usable, starting with defaults: {e}", path.display())))
        }
    }
}

/// Keeps `settings`, written whole or not at all.
pub fn save(path: &Path, settings: &EngineSettings) -> Result<(), String> {
    settings.check()?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    let write = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    write.map_err(|e| format!("the engine settings could not be saved: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_back_and_a_bad_file_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(load(&path), (EngineSettings::default(), None), "nothing saved yet");
        let s = EngineSettings { rate: 96_000, block: 128, lan: true };
        save(&path, &s).unwrap();
        assert_eq!(load(&path), (s, None));
        assert!(save(&path, &EngineSettings { block: 7, ..s }).is_err());
        assert_eq!(load(&path).0, s, "a refused save changes nothing");
        // A field added later is absent in an old file.
        std::fs::write(&path, r#"{"rate":44100}"#).unwrap();
        assert_eq!(load(&path).0, EngineSettings { rate: 44_100, ..EngineSettings::default() });
        for bad in ["not json", r#"{"rate":5}"#] {
            std::fs::write(&path, bad).unwrap();
            let (s, warning) = load(&path);
            assert_eq!(s, EngineSettings::default());
            assert!(warning.is_some());
        }
    }
}
