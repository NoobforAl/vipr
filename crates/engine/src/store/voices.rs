//! The known voices of a project: `<project>.voices/voices.json`, next to the project file.
//!
//! The user names a speaker in a finished transcript and asks to remember the voice; its voice print (from
//! `diar::VoicePrint`) goes here under that name. Later recordings of the same project compare each speaker's print
//! with these and take the name of a clear match. Only saved projects have a library, since it lives beside the
//! project file. Prints are numbers describing a voice, not audio, and they never leave the computer.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::diar::VoicePrint;
use crate::{Result, fsio, workspace};

pub const VERSION: u32 = 1;
const FILE: &str = "voices.json";

/// Prints kept per voice, newest last; a voice heard in several recordings is recognised more reliably.
pub const MAX_PRINTS: usize = 5;
/// A print made from less speech than this is too unreliable to recognise anyone by.
pub const MIN_SECONDS: f32 = 5.0;
/// Cosine similarity a speaker must reach to take a known voice's name. Two recordings of one person with the
/// WeSpeaker CAM++ model usually score 0.6-0.8, two different people below 0.4. High on purpose: a missing name is
/// a small nuisance, a wrong one is misleading.
pub const MATCH: f32 = 0.6;
/// The best voice must beat the second best by this much, so two similar voices never swap names.
pub const MARGIN: f32 = 0.08;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceLibrary {
    pub version: u32,
    /// The embedding model all prints come from. Empty until the first voice is remembered.
    #[serde(default)]
    pub embedding_model: String,
    #[serde(default)]
    pub voices: Vec<Voice>,
    #[serde(default)]
    pub next_id: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    pub id: u64,
    pub name: String,
    pub prints: Vec<Sample>,
}

/// One remembered print and the recording it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub print: Vec<f32>,
    pub seconds: f32,
    /// File name of the recording, for the user's reference.
    #[serde(default)]
    pub from: String,
    /// Seconds since 1970 (`workspace::now`).
    #[serde(default)]
    pub added: u64,
}

/// Why a voice could not be remembered, in the user's words.
#[derive(Debug, Clone, PartialEq)]
pub enum RememberError {
    NoName,
    /// The transcript was made before voice prints were saved.
    NoPrint,
    TooShort(f32),
    /// The speaker-identity model was changed since the first voice was remembered.
    OtherModel {
        library: String,
        print: String,
    },
}

impl std::fmt::Display for RememberError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RememberError::NoName => write!(f, "Type the speaker's name first."),
            RememberError::NoPrint => write!(
                f,
                "This transcript has no voice information. Transcribe the recording again to remember voices from it."
            ),
            RememberError::TooShort(s) => write!(
                f,
                "This speaker talks for only {s:.0} seconds, too little to recognise them by. At least {MIN_SECONDS:.0} seconds are needed."
            ),
            RememberError::OtherModel { library, print } => write!(
                f,
                "The known voices were made with {library}, but this transcript with {print}. Choose {library} as the \
                 speaker identity model again, or forget the known voices first."
            ),
        }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return -1.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

impl Default for VoiceLibrary {
    fn default() -> Self {
        VoiceLibrary {
            version: VERSION,
            embedding_model: String::new(),
            voices: Vec::new(),
            next_id: 1,
        }
    }
}

impl VoiceLibrary {
    pub fn path(project_file: &Path) -> PathBuf {
        workspace::voices_dir(project_file).join(FILE)
    }

    /// The project's library; an empty one when it has none yet.
    pub fn load(project_file: &Path) -> Result<VoiceLibrary> {
        let path = Self::path(project_file);
        if !path.exists() {
            return Ok(VoiceLibrary::default());
        }
        fsio::load_json(&path)
    }

    pub fn save(&self, project_file: &Path) -> Result<()> {
        fsio::save_json(&Self::path(project_file), self)
    }

    /// Adds `print` under `name`: to the voice of that name if there is one, else as a new voice.
    pub fn remember(
        &mut self,
        name: &str,
        print: &VoicePrint,
        embedding_model: &str,
        from: &str,
    ) -> std::result::Result<(), RememberError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(RememberError::NoName);
        }
        if print.print.is_empty() || embedding_model.is_empty() {
            return Err(RememberError::NoPrint);
        }
        if print.seconds < MIN_SECONDS {
            return Err(RememberError::TooShort(print.seconds));
        }
        if !self.voices.is_empty() && self.embedding_model != embedding_model {
            return Err(RememberError::OtherModel {
                library: self.embedding_model.clone(),
                print: embedding_model.to_string(),
            });
        }
        self.embedding_model = embedding_model.to_string();
        let sample = Sample {
            print: print.print.clone(),
            seconds: print.seconds,
            from: from.to_string(),
            added: workspace::now(),
        };
        let key = name.to_lowercase();
        match self
            .voices
            .iter_mut()
            .find(|v| v.name.to_lowercase() == key)
        {
            Some(voice) => {
                voice.prints.push(sample);
                let extra = voice.prints.len().saturating_sub(MAX_PRINTS);
                voice.prints.drain(..extra);
            }
            None => {
                let id = self.next_id.max(1);
                self.next_id = id + 1;
                self.voices.push(Voice {
                    id,
                    name: name.to_string(),
                    prints: vec![sample],
                });
            }
        }
        Ok(())
    }

    pub fn forget(&mut self, id: u64) -> bool {
        let before = self.voices.len();
        self.voices.retain(|v| v.id != id);
        if self.voices.is_empty() {
            self.embedding_model.clear();
        }
        self.voices.len() != before
    }

    pub fn rename(&mut self, id: u64, name: &str) -> bool {
        let name = name.trim();
        match self.voices.iter_mut().find(|v| v.id == id) {
            Some(v) if !name.is_empty() => {
                v.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// The best similarity of `print` to each voice, in library order.
    fn scores(&self, print: &[f32]) -> Vec<f32> {
        self.voices
            .iter()
            .map(|v| {
                v.prints
                    .iter()
                    .map(|s| dot(print, &s.print))
                    .fold(f32::MIN, f32::max)
            })
            .collect()
    }

    /// The known name of each speaker of a recording, `None` where no voice matches clearly. Each known voice names
    /// at most one speaker; the strongest matches are taken first. Prints of another embedding model match nothing.
    pub fn match_speakers(
        &self,
        speakers: &[VoicePrint],
        embedding_model: &str,
    ) -> Vec<Option<String>> {
        let mut names = vec![None; speakers.len()];
        if self.voices.is_empty()
            || embedding_model.is_empty()
            || embedding_model != self.embedding_model
        {
            return names;
        }
        // (score, speaker, voice) for every clear candidate
        let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
        for (s, sp) in speakers.iter().enumerate() {
            if sp.print.is_empty() || sp.seconds < MIN_SECONDS {
                continue;
            }
            let scores = self.scores(&sp.print);
            for (v, &score) in scores.iter().enumerate() {
                let runner_up = scores
                    .iter()
                    .enumerate()
                    .filter(|&(o, _)| o != v)
                    .map(|(_, &x)| x)
                    .fold(f32::MIN, f32::max);
                if score >= MATCH && score - runner_up >= MARGIN {
                    candidates.push((score, s, v));
                }
            }
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut used = vec![false; self.voices.len()];
        for (_, s, v) in candidates {
            if names[s].is_none() && !used[v] {
                names[s] = Some(self.voices[v].name.clone());
                used[v] = true;
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = "wespeaker_en_voxceleb_CAM++.onnx";

    fn unit(v: &[f32]) -> Vec<f32> {
        let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / len).collect()
    }

    fn print(v: &[f32], seconds: f32) -> VoicePrint {
        VoicePrint {
            print: unit(v),
            seconds,
        }
    }

    fn library() -> VoiceLibrary {
        let mut lib = VoiceLibrary::default();
        lib.remember("Alex", &print(&[1.0, 0.0, 0.0], 60.0), MODEL, "a.mp4")
            .unwrap();
        lib.remember("Sam", &print(&[0.0, 1.0, 0.0], 60.0), MODEL, "a.mp4")
            .unwrap();
        lib
    }

    #[test]
    fn clear_matches_get_their_names_and_strangers_stay_unnamed() {
        let speakers = [
            print(&[0.1, 0.95, 0.0], 30.0),  // Sam
            print(&[0.0, 0.0, 1.0], 30.0),   // nobody we know
            print(&[0.97, 0.05, 0.1], 30.0), // Alex
        ];
        assert_eq!(
            library().match_speakers(&speakers, MODEL),
            vec![Some("Sam".into()), None, Some("Alex".into())]
        );
    }

    #[test]
    fn a_voice_names_only_one_speaker_and_the_closer_one_wins() {
        let speakers = [
            print(&[0.8, 0.0, 0.6], 30.0),
            print(&[0.99, 0.0, 0.1], 30.0),
        ];
        assert_eq!(
            library().match_speakers(&speakers, MODEL),
            vec![None, Some("Alex".into())]
        );
    }

    #[test]
    fn a_speaker_between_two_known_voices_is_left_unnamed() {
        let speakers = [print(&[0.7, 0.7, 0.1], 30.0)];
        assert_eq!(library().match_speakers(&speakers, MODEL), vec![None]);
    }

    #[test]
    fn short_or_foreign_prints_match_nothing() {
        let lib = library();
        assert_eq!(
            lib.match_speakers(&[print(&[1.0, 0.0, 0.0], 2.0)], MODEL),
            vec![None]
        );
        assert_eq!(
            lib.match_speakers(&[print(&[1.0, 0.0, 0.0], 30.0)], "other.onnx"),
            vec![None]
        );
    }

    #[test]
    fn remembering_again_adds_a_sample_and_keeps_only_the_newest() {
        let mut lib = library();
        for i in 0..7 {
            lib.remember(
                " alex ",
                &print(&[1.0, 0.1 * i as f32, 0.0], 20.0),
                MODEL,
                "b.mp4",
            )
            .unwrap();
        }
        assert_eq!(lib.voices.len(), 2);
        assert_eq!(lib.voices[0].prints.len(), MAX_PRINTS);
        assert_eq!(lib.voices[0].name, "Alex");
    }

    #[test]
    fn what_cannot_be_remembered_says_why() {
        let mut lib = library();
        let ok = print(&[1.0, 0.0, 0.0], 30.0);
        assert_eq!(
            lib.remember(" ", &ok, MODEL, ""),
            Err(RememberError::NoName)
        );
        assert_eq!(
            lib.remember(
                "Kim",
                &VoicePrint {
                    print: vec![],
                    seconds: 30.0
                },
                MODEL,
                ""
            ),
            Err(RememberError::NoPrint)
        );
        assert!(matches!(
            lib.remember("Kim", &print(&[1.0, 0.0, 0.0], 2.0), MODEL, ""),
            Err(RememberError::TooShort(_))
        ));
        assert!(matches!(
            lib.remember("Kim", &ok, "other.onnx", ""),
            Err(RememberError::OtherModel { .. })
        ));
    }

    #[test]
    fn forget_rename_and_a_round_trip_through_the_project_folder() {
        let dir = std::env::temp_dir().join(format!("vipr-voices-{}", std::process::id()));
        let project = dir.join("meetings.vipr");
        assert_eq!(
            VoiceLibrary::load(&project).unwrap(),
            VoiceLibrary::default()
        );

        let mut lib = library();
        let sam = lib.voices[1].id;
        assert!(lib.rename(sam, "Samantha"));
        assert!(!lib.rename(sam, "  "));
        lib.save(&project).unwrap();
        assert!(
            dir.join("meetings.vipr.voices")
                .join("voices.json")
                .exists()
        );
        let back = VoiceLibrary::load(&project).unwrap();
        assert_eq!(back, lib);
        assert_eq!(back.voices[1].name, "Samantha");

        assert!(lib.forget(lib.voices[0].id));
        assert!(lib.forget(sam));
        assert!(
            lib.embedding_model.is_empty(),
            "an empty library takes any model again"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
