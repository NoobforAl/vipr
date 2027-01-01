//! User settings saved between runs (`settings.json` in the per-user config folder).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::registry::Role;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// Chosen model id per role. Missing role = use the recommended model.
    #[serde(default)]
    pub models: BTreeMap<Role, String>,
    /// Where results are written. `None` = `<Documents>/<app folder>`.
    #[serde(default)]
    pub output_dir: Option<PathBuf>,
    /// `"system"`, `"light"` or `"dark"`.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// The language spoken in the recordings: a code, or `auto` to tell it from the sound. `None` = English.
    #[serde(default)]
    pub spoken_language: Option<String>,
    /// Run the LLM cleanup step when its model and worker are available.
    #[serde(default = "yes")]
    pub cleanup: bool,
    /// Number of speakers: 0 = detect automatically (default), otherwise force this many.
    #[serde(default)]
    pub num_speakers: usize,
    /// Id of the profile used for new runs (see `profiles.rs`). `None` = no profile.
    #[serde(default)]
    pub active_profile: Option<String>,
    /// The text style last used for an export.
    #[serde(default)]
    pub subtitle_style: crate::style::SubtitleStyle,
    /// OpenRouter model id per AI job. A job not listed here runs on the local model. The key itself is never
    /// here: it lives in the system's credential store.
    #[serde(default)]
    pub remote_models: BTreeMap<AiTask, String>,
    /// Which version of the OpenRouter warning the user accepted (`openrouter::WARNING_VERSION`). `None` = never.
    #[serde(default)]
    pub openrouter_accepted: Option<u32>,
    /// Ask OpenRouter to send prompts only to providers that neither store nor train on them.
    #[serde(default = "yes")]
    pub openrouter_no_training: bool,
    /// Interface language code (`"fa"`, `"de"`, ...). `None` = the system's language.
    #[serde(default)]
    pub ui_language: Option<String>,
}

/// The AI jobs, each of which can run on the local model or on an OpenRouter model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiTask {
    /// Fixing misheard words and punctuation after transcribing.
    Cleanup,
    Translate,
    /// Picking the better of two subtitle tracks.
    Compare,
    Chapters,
}

impl AiTask {
    pub const ALL: [AiTask; 4] = [
        AiTask::Cleanup,
        AiTask::Translate,
        AiTask::Compare,
        AiTask::Chapters,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AiTask::Cleanup => "Text cleanup",
            AiTask::Translate => "Translation",
            AiTask::Compare => "Comparing subtitles",
            AiTask::Chapters => "Chapters",
        }
    }
}

/// Dark, as an editor's panels are, whatever the system uses. "system" still follows it when chosen.
fn default_theme() -> String {
    "dark".into()
}
fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            models: BTreeMap::new(),
            output_dir: None,
            spoken_language: None,
            theme: default_theme(),
            cleanup: true,
            num_speakers: 0,
            active_profile: None,
            subtitle_style: crate::style::SubtitleStyle::default(),
            remote_models: BTreeMap::new(),
            openrouter_accepted: None,
            openrouter_no_training: true,
            ui_language: None,
        }
    }
}

impl Settings {
    /// The OpenRouter model `task` runs on, or `None` for the local model. Nothing goes to OpenRouter until the
    /// user has accepted the current version of the warning.
    pub fn remote_model(&self, task: AiTask) -> Option<&str> {
        self.remote_models
            .get(&task)
            .map(|m| m.trim())
            .filter(|m| !m.is_empty())
            .filter(|_| self.openrouter_accepted == Some(crate::openrouter::WARNING_VERSION))
    }

    /// Default results folder: `<Documents>/<app folder>`.
    pub fn default_output_dir() -> PathBuf {
        dirs::document_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(crate::APP_DIR_NAME)
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("MT_SETTINGS") {
            return PathBuf::from(p);
        }
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(crate::APP_DIR_NAME)
            .join("settings.json")
    }

    /// A missing or unreadable file gives the defaults (settings must never stop the app from starting).
    pub fn load() -> Settings {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Atomic, so a crash while saving cannot leave a half-written file that resets all settings.
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        crate::fsio::save_json(path, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_starts_dark_whatever_the_system_uses() {
        assert_eq!(Settings::default().theme, "dark");
        let saved_before: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(saved_before.theme, "dark");
    }

    #[test]
    fn round_trip() {
        let mut s = Settings::default();
        s.models.insert(Role::Asr, "whisper-small-en-q5_1".into());
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
        assert!(json.contains("\"asr\""));
    }

    #[test]
    fn garbage_file_gives_defaults() {
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn a_task_goes_to_openrouter_only_after_the_current_warning_was_accepted() {
        let mut s = Settings::default();
        assert!(s.openrouter_no_training);
        s.remote_models
            .insert(AiTask::Translate, " openai/gpt-4o-mini ".into());
        assert_eq!(s.remote_model(AiTask::Translate), None);
        s.openrouter_accepted = Some(crate::openrouter::WARNING_VERSION - 1);
        assert_eq!(s.remote_model(AiTask::Translate), None);
        s.openrouter_accepted = Some(crate::openrouter::WARNING_VERSION);
        assert_eq!(
            s.remote_model(AiTask::Translate),
            Some("openai/gpt-4o-mini")
        );
        assert_eq!(s.remote_model(AiTask::Cleanup), None);

        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"translate\":\"") && !json.contains("sk-or"));
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
    }

    #[test]
    fn older_files_load_without_an_active_profile() {
        let old = r#"{"theme":"dark","cleanup":false,"num_speakers":2}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.active_profile, None);
        assert_eq!(s.theme, "dark");
    }

    /// Settings saved while ffmpeg was a separate program still hold the path of the one picked.
    #[test]
    fn a_file_with_a_picked_ffmpeg_still_loads() {
        let old = r#"{"theme":"light","ffmpeg_path":"C:\\tools\\ffmpeg.exe","num_speakers":3}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.theme.as_str(), s.num_speakers), ("light", 3));
        assert!(!serde_json::to_string(&s).unwrap().contains("ffmpeg"));
    }

    #[test]
    fn save_writes_the_whole_file_and_replaces_the_old_one() {
        let dir = std::env::temp_dir().join(format!("vipr-settings-{}", std::process::id()));
        let path = dir.join("nested").join("settings.json");
        let mut s = Settings {
            active_profile: Some("p1".into()),
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        s.theme = "light".into();
        s.save_to(&path).unwrap();
        let back: Settings = crate::fsio::load_json(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(back, s);
    }
}
