//! `vipr --media-job <file>`, the process the app runs for an export or to read a recording's sound.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use media::{Cancel, EncoderSettings, Export, Filters, Job, run_job_with};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("vipr-job-{name} ملف-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Two seconds of a test picture and a tone.
fn clip(out: &Path) -> Job {
    Job::Export(Export {
        inputs: Vec::new(),
        filters: Filters::Complex(
            "testsrc2=size=320x180:rate=25:duration=2[v];sine=duration=2[a]".into(),
        ),
        video: Some(EncoderSettings::new("libx264").option("preset", "ultrafast")),
        audio: EncoderSettings::new("aac"),
        subtitles: None,
        format: "mp4".into(),
        output: out.to_path_buf(),
    })
}

fn vipr(job_file: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vipr"))
        .arg("--media-job")
        .arg(job_file)
        .output()
        .unwrap()
}

fn run(dir: &Path, job: &Job) -> Output {
    let file = dir.join("job.json");
    std::fs::write(&file, serde_json::to_vec(job).unwrap()).unwrap();
    vipr(&file)
}

#[test]
fn it_does_the_job_and_reports_progress_without_opening_a_window() {
    let dir = Folder::new("done");
    let video = dir.0.join("clip.mp4");
    run_job_with(&clip(&video), &Cancel::new(), &mut |_| {}).unwrap();

    let made = dir.0.join("made.mp4");
    let out = run(&dir.0, &clip(&made));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("out_time_us="), "{stdout}");
    assert!(stdout.trim_end().ends_with("progress=end"), "{stdout}");
    assert!(media::probe(&made).unwrap().has_video);

    let wav = dir.0.join("clip.wav");
    let out = run(
        &dir.0,
        &Job::Wav {
            input: video,
            output: wav.clone(),
        },
    );
    assert!(out.status.success(), "{out:?}");
    assert!(std::fs::metadata(wav).unwrap().len() > 100_000);
}

#[test]
fn a_job_that_fails_exits_with_1_and_says_why() {
    let dir = Folder::new("failed");
    let out = run(
        &dir.0,
        &Job::Wav {
            input: dir.0.join("gone.mp4"),
            output: dir.0.join("gone.wav"),
        },
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!out.stderr.is_empty(), "{out:?}");

    let out = vipr(&dir.0.join("no-such-job.json"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot read"), "{stderr}");
}
