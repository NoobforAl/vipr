//! What an export makes, and the `media` job that makes it. Kept apart from the dialog so it can be tested on its own.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use engine::cuts::{self, Cut};
use engine::style::SubtitleStyle;
use media::{AudioTracks, EncoderSettings, Export, Filters, SubtitleTrack};

/// What comes out of an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Subtitles,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
    Mov,
    Webm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Av1,
    Vp9,
}

/// What does the encoding work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    /// The graphics card when it can, the processor otherwise.
    Auto,
    Gpu,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Balanced,
    Small,
}

/// The picture's height at most. The width follows, and a smaller picture is never made larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Original,
    P1080,
    P720,
    P480,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleMode {
    /// Drawn onto the picture: every player shows them, nobody can turn them off.
    Burn,
    /// A subtitle track in the file: players can turn it on and off.
    Track,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Txt,
    /// Keeps the text style: font, colours, box and position.
    Ass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    M4a,
    Wav,
    Flac,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportOptions {
    pub kind: Kind,
    pub container: Container,
    pub codec: Codec,
    pub encoder: Encoder,
    pub quality: Quality,
    pub resolution: Resolution,
    pub subtitles: SubtitleMode,
    /// A translation's language code. `None` is the original text.
    pub lang: Option<String>,
    /// How drawn subtitles, a styled track and an ASS file look.
    pub style: SubtitleStyle,
    pub apply_cuts: bool,
    pub subtitle_format: SubtitleFormat,
    pub audio_format: AudioFormat,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            kind: Kind::Video,
            container: Container::Mp4,
            codec: Codec::H264,
            encoder: Encoder::Auto,
            quality: Quality::Balanced,
            resolution: Resolution::Original,
            subtitles: SubtitleMode::Burn,
            lang: None,
            style: SubtitleStyle::default(),
            apply_cuts: true,
            subtitle_format: SubtitleFormat::Srt,
            audio_format: AudioFormat::Mp3,
        }
    }
}

impl Container {
    pub const ALL: [Container; 4] = [
        Container::Mp4,
        Container::Mkv,
        Container::Mov,
        Container::Webm,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Container::Mp4 => "MP4",
            Container::Mkv => "MKV",
            Container::Mov => "MOV",
            Container::Webm => "WebM",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mkv => "mkv",
            Container::Mov => "mov",
            Container::Webm => "webm",
        }
    }

    fn ffmpeg_format(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mkv => "matroska",
            Container::Mov => "mov",
            Container::Webm => "webm",
        }
    }

    /// The video codecs this kind of file can hold, as players expect them.
    pub fn codecs(self) -> &'static [Codec] {
        match self {
            Container::Mp4 => &[Codec::H264, Codec::H265, Codec::Av1],
            // FFmpeg writes AV1 into MP4 but not into MOV
            Container::Mov => &[Codec::H264, Codec::H265],
            Container::Mkv => &[Codec::H264, Codec::H265, Codec::Av1, Codec::Vp9],
            Container::Webm => &[Codec::Vp9, Codec::Av1],
        }
    }

    fn subtitle_codec(self) -> &'static str {
        match self {
            Container::Mp4 | Container::Mov => "mov_text",
            // an ASS track keeps the text style in players that show it
            Container::Mkv => "ass",
            Container::Webm => "webvtt",
        }
    }
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::H265 => "H.265 (HEVC)",
            Codec::Av1 => "AV1",
            Codec::Vp9 => "VP9",
        }
    }

    /// The NVIDIA encoder, when there is one. Not every card has every one: AV1 needs an RTX 40 or newer.
    pub fn gpu_encoder(self) -> Option<&'static str> {
        match self {
            Codec::H264 => Some("h264_nvenc"),
            Codec::H265 => Some("hevc_nvenc"),
            Codec::Av1 => Some("av1_nvenc"),
            Codec::Vp9 => None,
        }
    }

    /// The quality setting for High, Balanced and Small: lower is better and bigger.
    fn quality(self, q: Quality) -> u32 {
        let [high, balanced, small] = match self {
            Codec::H264 => [18, 21, 26],
            Codec::H265 => [20, 24, 28],
            Codec::Av1 => [24, 32, 40],
            Codec::Vp9 => [26, 33, 40],
        };
        match q {
            Quality::High => high,
            Quality::Balanced => balanced,
            Quality::Small => small,
        }
    }
}

impl Resolution {
    fn height(self) -> Option<u32> {
        match self {
            Resolution::Original => None,
            Resolution::P1080 => Some(1080),
            Resolution::P720 => Some(720),
            Resolution::P480 => Some(480),
        }
    }
}

impl SubtitleFormat {
    pub fn extension(self) -> &'static str {
        match self {
            SubtitleFormat::Srt => "srt",
            SubtitleFormat::Vtt => "vtt",
            SubtitleFormat::Txt => "txt",
            SubtitleFormat::Ass => "ass",
        }
    }
}

impl AudioFormat {
    fn extension(self) -> &'static str {
        match self {
            AudioFormat::Mp3 => "mp3",
            AudioFormat::M4a => "m4a",
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
        }
    }
}

impl ExportOptions {
    /// The file name ending for what this makes.
    pub fn extension(&self) -> &'static str {
        match self.kind {
            Kind::Video => self.container.extension(),
            Kind::Subtitles => self.subtitle_format.extension(),
            Kind::Audio => self.audio_format.extension(),
        }
    }

    /// Settles choices that don't go together after one of them changed: a codec the container can't hold, and the
    /// graphics card for a codec it has no encoder for.
    pub fn fix(&mut self) {
        if !self.container.codecs().contains(&self.codec) {
            self.codec = self.container.codecs()[0];
        }
        if self.encoder == Encoder::Gpu && self.codec.gpu_encoder().is_none() {
            self.encoder = Encoder::Auto;
        }
    }

    /// The subtitle file this export reads, by its ending: styled ASS where the style is used, plain SRT
    /// for a track in a container that only takes plain text. `None` when no subtitles go in.
    pub fn subtitle_file(&self) -> Option<&'static str> {
        match (self.kind, self.subtitles) {
            (Kind::Video, SubtitleMode::Burn) => Some("ass"),
            (Kind::Video, SubtitleMode::Track) if self.container == Container::Mkv => Some("ass"),
            (Kind::Video, SubtitleMode::Track) => Some("srt"),
            _ => None,
        }
    }

    /// The text style is used by what this export makes.
    pub fn uses_style(&self) -> bool {
        self.subtitle_file() == Some("ass")
            || (self.kind == Kind::Subtitles && self.subtitle_format == SubtitleFormat::Ass)
    }

    /// The video encoder settings to try, in order: an attempt that fails moves on to the next. Just `None` for
    /// what has no picture.
    pub fn video_attempts(&self) -> Vec<Option<EncoderSettings>> {
        if self.kind != Kind::Video {
            return vec![None];
        }
        let q = self.codec.quality(self.quality);
        let tag =
            matches!(self.container, Container::Mp4 | Container::Mov) && self.codec == Codec::H265;
        let finish = |settings: EncoderSettings| {
            // what Apple players need to show H.265
            Some(if tag {
                settings.option("tag", "hvc1")
            } else {
                settings
            })
        };
        let gpu = self.codec.gpu_encoder().and_then(|name| {
            finish(
                EncoderSettings::new(name)
                    .option("preset", "p5")
                    .option("cq", q),
            )
        });
        let software = |name: &str, preset: &str| {
            EncoderSettings::new(name)
                .option("preset", preset)
                .option("crf", q)
        };
        let cpu = finish(match self.codec {
            Codec::H264 => software("libx264", "veryfast"),
            Codec::H265 => software("libx265", "fast"),
            Codec::Av1 => software("libsvtav1", "8"),
            Codec::Vp9 => EncoderSettings::new("libvpx-vp9")
                .option("crf", q)
                .option("b", 0)
                .option("row-mt", 1)
                .option("deadline", "good")
                .option("cpu-used", 4),
        });
        match self.encoder {
            Encoder::Auto => gpu.into_iter().map(Some).chain([cpu]).collect(),
            Encoder::Gpu => gpu.into_iter().map(Some).collect(),
            Encoder::Cpu => vec![cpu],
        }
    }

    /// The job for one attempt at exporting one recording. `subtitles` is the subtitle file's name in the folder the
    /// job runs in. `cuts` are [`cuts::normalize`]d and already empty when the cuts aren't applied. `video` is one of
    /// [`ExportOptions::video_attempts`].
    pub fn job(
        &self,
        media: &Path,
        subtitles: Option<&str>,
        (duration, cuts): (f64, &[Cut]),
        video: Option<EncoderSettings>,
        out: &Path,
    ) -> Export {
        let with_video = self.kind == Kind::Video;
        // drawn on the recording's own times, so before any cuts
        let mut chain = Vec::new();
        if let Some(file) = subtitles.filter(|_| with_video && self.subtitles == SubtitleMode::Burn)
        {
            // the ASS file carries the whole style
            chain.push(format!("subtitles={file}"));
        }
        if let Some(h) = self.resolution.height().filter(|_| with_video) {
            chain.push(format!("scale=-2:'min(ih,{h})'"));
        }
        let chain = (!chain.is_empty()).then(|| chain.join(","));
        let filters = if cuts.is_empty() {
            Filters::Direct {
                video: chain,
                audio: if with_video {
                    AudioTracks::All
                } else {
                    AudioTracks::First
                },
            }
        } else {
            Filters::Cuts {
                video: chain,
                parts: cuts::kept(cuts, duration),
            }
        };
        self.output(vec![media.to_path_buf()], filters, subtitles, video, out)
    }

    /// What every job shares: the sound encoder, the subtitle track and the container.
    fn output(
        &self,
        inputs: Vec<PathBuf>,
        filters: Filters,
        subtitles: Option<&str>,
        video: Option<EncoderSettings>,
        out: &Path,
    ) -> Export {
        let with_video = self.kind == Kind::Video;
        let audio = if with_video {
            match self.container {
                Container::Webm => EncoderSettings::new("libopus").option("b", "128k"),
                _ => EncoderSettings::new("aac").option("b", "192k"),
            }
        } else {
            match self.audio_format {
                AudioFormat::Mp3 => EncoderSettings::new("libmp3lame").option("q", 2),
                AudioFormat::M4a => EncoderSettings::new("aac").option("b", "192k"),
                AudioFormat::Wav => EncoderSettings::new("pcm_s16le"),
                AudioFormat::Flac => EncoderSettings::new("flac"),
            }
        };
        let format = if with_video {
            self.container.ffmpeg_format()
        } else {
            match self.audio_format {
                AudioFormat::Mp3 => "mp3",
                AudioFormat::M4a => "ipod",
                AudioFormat::Wav => "wav",
                AudioFormat::Flac => "flac",
            }
        };
        let track = subtitles
            .filter(|_| with_video && self.subtitles == SubtitleMode::Track)
            .map(|file| SubtitleTrack {
                file: file.into(),
                codec: self.container.subtitle_codec().into(),
            });
        Export {
            inputs,
            filters,
            video,
            audio,
            subtitles: track,
            format: format.into(),
            output: out.to_path_buf(),
        }
    }

    /// The job for a combination: the recordings one after another, each with its own cuts, as one file. Every
    /// picture is scaled into `frame` (bars where its shape differs) at one frame rate, and every sound made 48 kHz
    /// stereo, since joining needs them all alike; a recording without sound gets silence. Subtitles (`subtitles`,
    /// timed on the joined result) are drawn after joining.
    pub fn sequence_job(
        &self,
        inputs: &[SeqInput],
        frame: Frame,
        subtitles: Option<&str>,
        video: Option<EncoderSettings>,
        out: &Path,
    ) -> Export {
        let with_video = self.kind == Kind::Video;
        let range = |start: f64, end: Option<f64>| match end {
            Some(end) => format!("start={start:.3}:end={end:.3}"),
            None => format!("start={start:.3}"),
        };
        let Frame { width, height, fps } = frame;
        let mut graph = String::new();
        let mut joined = String::new();
        let mut count = 0;
        for (i, input) in inputs.iter().enumerate() {
            let parts = cuts::kept(&input.cuts, input.duration);
            let n = parts.len();
            if with_video {
                let _ = write!(
                    graph,
                    "[{i}:v:0]scale={width}:{height}:force_original_aspect_ratio=decrease,\
                     pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p,split={n}"
                );
                for k in 0..n {
                    let _ = write!(graph, "[vs{i}_{k}]");
                }
                graph.push(';');
            }
            if input.has_audio {
                let _ = write!(
                    graph,
                    "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asplit={n}"
                );
                for k in 0..n {
                    let _ = write!(graph, "[as{i}_{k}]");
                }
                graph.push(';');
            }
            for (k, (start, end)) in parts.iter().enumerate() {
                if with_video {
                    let _ = write!(
                        graph,
                        "[vs{i}_{k}]trim={},setpts=PTS-STARTPTS[v{i}_{k}];",
                        range(*start, *end)
                    );
                    let _ = write!(joined, "[v{i}_{k}]");
                }
                if input.has_audio {
                    let _ = write!(
                        graph,
                        "[as{i}_{k}]atrim={},asetpts=PTS-STARTPTS[a{i}_{k}];",
                        range(*start, *end)
                    );
                } else {
                    let length = end.unwrap_or(input.duration) - start;
                    let _ = write!(
                        graph,
                        "anullsrc=r=48000:cl=stereo,atrim=duration={length:.3},\
                         aformat=sample_fmts=fltp:channel_layouts=stereo[a{i}_{k}];"
                    );
                }
                let _ = write!(joined, "[a{i}_{k}]");
                count += 1;
            }
        }
        graph.push_str(&joined);
        let _ = write!(graph, "concat=n={count}:v={}:a=1", u8::from(with_video));
        if with_video {
            graph.push_str("[cv][a];");
            match subtitles.filter(|_| self.subtitles == SubtitleMode::Burn) {
                Some(file) => {
                    let _ = write!(graph, "[cv]subtitles={file}[v]");
                }
                None => graph.push_str("[cv]null[v]"),
            }
        } else {
            graph.push_str("[a]");
        }
        self.output(
            inputs.iter().map(|i| i.media.clone()).collect(),
            Filters::Complex(graph),
            subtitles,
            video,
            out,
        )
    }
}

/// One recording of a combination, as its export sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SeqInput {
    pub media: PathBuf,
    /// Its length in seconds.
    pub duration: f64,
    /// [`cuts::normalize`]d, and empty when the cuts aren't applied.
    pub cuts: Vec<Cut>,
    pub has_audio: bool,
}

/// The picture of a combination: every recording is fitted into it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl Frame {
    /// The first recording's size and rate, or its proportions at the chosen height. As for one recording, a
    /// smaller picture is never made larger. `first` is `(width, height, fps)`; zeros mean unknown.
    pub fn for_export(first: (u32, u32, Option<f64>), resolution: Resolution) -> Frame {
        let (w, h) = match (first.0, first.1) {
            (0, _) | (_, 0) => (1280, 720),
            size => size,
        };
        let height = resolution.height().map_or(h, |most| most.min(h));
        let even = |v: f64| ((v.round() as u32) & !1).max(2);
        Frame {
            width: even(f64::from(w) * f64::from(height) / f64::from(h)),
            height: even(f64::from(height)),
            fps: first
                .2
                .filter(|f| f.is_finite() && *f > 0.0)
                .unwrap_or(30.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of an encoder option.
    fn option<'a>(settings: Option<&'a EncoderSettings>, key: &str) -> Option<&'a str> {
        settings
            .as_ref()?
            .options
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn name(settings: Option<&EncoderSettings>) -> &str {
        settings.as_ref().map_or("", |s| &s.name)
    }

    fn seq_inputs() -> Vec<SeqInput> {
        vec![
            SeqInput {
                media: PathBuf::from("a.mp4"),
                duration: 10.0,
                cuts: vec![Cut {
                    start: 2.0,
                    end: 4.0,
                }],
                has_audio: true,
            },
            SeqInput {
                media: PathBuf::from("b.mov"),
                duration: 5.0,
                cuts: Vec::new(),
                has_audio: false,
            },
        ]
    }

    const FRAME: Frame = Frame {
        width: 1280,
        height: 720,
        fps: 30.0,
    };

    /// The filter graph of a combination.
    fn graph_of(job: &Export) -> &str {
        match &job.filters {
            Filters::Complex(graph) => graph,
            other => panic!("not a graph: {other:?}"),
        }
    }

    #[test]
    fn a_combination_joins_every_kept_part_of_every_recording() {
        let o = ExportOptions::default();
        let video = o.video_attempts().remove(0);
        let job = o.sequence_job(
            &seq_inputs(),
            FRAME,
            Some("s.ass"),
            video.clone(),
            Path::new("o.mp4"),
        );
        assert_eq!(job.inputs, [Path::new("a.mp4"), Path::new("b.mov")]);
        let graph = graph_of(&job);
        // both fitted into one frame and rate, the cut recording split in two parts
        assert!(graph.contains("[0:v:0]scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30,format=yuv420p,split=2[vs0_0][vs0_1];"), "{graph}");
        assert!(
            graph.contains("[vs0_0]trim=start=0.000:end=2.000"),
            "{graph}"
        );
        assert!(graph.contains("[vs0_1]trim=start=4.000,"), "{graph}");
        assert!(graph.contains("[1:v:0]scale=1280:720"), "{graph}");
        // the silent recording gets silence of its own length
        assert!(
            graph.contains("anullsrc=r=48000:cl=stereo,atrim=duration=5.000"),
            "{graph}"
        );
        assert!(!graph.contains("[1:a:0]"), "{graph}");
        assert!(graph.contains("[v0_0][a0_0][v0_1][a0_1][v1_0][a1_0]concat=n=3:v=1:a=1[cv][a];[cv]subtitles=s.ass[v]"), "{graph}");
        assert_eq!(job.video, video);
        assert_eq!(job.audio, EncoderSettings::new("aac").option("b", "192k"));
        assert_eq!(job.subtitles, None, "drawn, so no track");
        assert_eq!(
            (job.format.as_str(), job.output.as_path()),
            ("mp4", Path::new("o.mp4"))
        );
    }

    #[test]
    fn a_combination_can_be_just_its_sound_or_carry_a_subtitle_track() {
        let sound = ExportOptions {
            kind: Kind::Audio,
            ..ExportOptions::default()
        };
        let job = sound.sequence_job(&seq_inputs(), FRAME, None, None, Path::new("o.mp3"));
        let graph = graph_of(&job);
        assert!(!graph.contains(":v:0"), "no picture at all: {graph}");
        assert!(graph.ends_with("concat=n=3:v=0:a=1[a]"), "{graph}");
        assert_eq!(job.video, None);
        assert_eq!(job.audio, EncoderSettings::new("libmp3lame").option("q", 2));
        assert_eq!(job.format, "mp3");

        let track = ExportOptions {
            subtitles: SubtitleMode::Track,
            ..ExportOptions::default()
        };
        let job = track.sequence_job(
            &seq_inputs(),
            FRAME,
            Some("s.srt"),
            None,
            Path::new("o.mp4"),
        );
        let graph = graph_of(&job);
        assert!(
            graph.contains("[cv]null[v]"),
            "a track is not drawn: {graph}"
        );
        assert_eq!(
            job.subtitles,
            Some(SubtitleTrack {
                file: "s.srt".into(),
                codec: "mov_text".into()
            })
        );
    }

    #[test]
    fn a_combination_takes_the_first_recordings_shape_and_never_enlarges_it() {
        let frame = |first, r| Frame::for_export(first, r);
        assert_eq!(
            frame((1920, 1080, Some(60.0)), Resolution::Original),
            Frame {
                width: 1920,
                height: 1080,
                fps: 60.0
            }
        );
        assert_eq!(
            frame((1920, 1080, Some(60.0)), Resolution::P720),
            Frame {
                width: 1280,
                height: 720,
                fps: 60.0
            }
        );
        assert_eq!(
            frame((640, 480, None), Resolution::P1080),
            Frame {
                width: 640,
                height: 480,
                fps: 30.0
            }
        );
        assert_eq!(
            frame((1080, 1920, Some(30.0)), Resolution::P720).width,
            404,
            "upright, kept even"
        );
        assert_eq!(
            frame((0, 0, None), Resolution::Original),
            Frame {
                width: 1280,
                height: 720,
                fps: 30.0
            }
        );
    }

    /// Encoders of `yuv420p` refuse odd sizes, which screen captures often have.
    #[test]
    fn a_recording_of_odd_size_is_exported_at_an_even_one() {
        let dir = std::env::temp_dir().join(format!("vipr-odd-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (width, height, resolution) in [
            (1279_usize, 720_usize, Resolution::Original),
            (640, 361, Resolution::P480),
        ] {
            // a raw clip: no encoder makes a video of such a size
            let source = dir.join(format!("{width}x{height}.y4m"));
            let mut raw = format!("YUV4MPEG2 W{width} H{height} F30:1 C420jpeg\n").into_bytes();
            for _ in 0..3 {
                raw.extend_from_slice(b"FRAME\n");
                let pixels = width * height + 2 * width.div_ceil(2) * height.div_ceil(2);
                raw.resize(raw.len() + pixels, 128);
            }
            std::fs::write(&source, raw).unwrap();
            let options = ExportOptions {
                encoder: Encoder::Cpu,
                resolution,
                ..ExportOptions::default()
            };
            let out = dir.join(format!("{width}x{height}.mp4"));
            let video = options.video_attempts().remove(0);
            let job = options.job(&source, None, (0.1, &[]), video, &out);
            media::run_job_with(&media::Job::Export(job), &media::Cancel::new(), &mut |_| {})
                .unwrap_or_else(|e| panic!("{width}x{height}: {e}"));
            let made = media::probe(&out).unwrap();
            assert_eq!(
                (made.width, made.height),
                (width as u32 & !1, height as u32 & !1)
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn av1_is_not_offered_for_mov() {
        assert!(!Container::Mov.codecs().contains(&Codec::Av1));
        assert!(Container::Mp4.codecs().contains(&Codec::Av1));
        let mut o = ExportOptions {
            container: Container::Mov,
            codec: Codec::Av1,
            ..ExportOptions::default()
        };
        o.fix();
        assert_eq!((o.container, o.codec), (Container::Mov, Codec::H264));
    }

    #[test]
    fn a_codec_the_container_cant_hold_is_swapped_and_the_gpu_only_kept_when_it_can_work() {
        let mut o = ExportOptions {
            codec: Codec::H264,
            container: Container::Webm,
            encoder: Encoder::Gpu,
            ..ExportOptions::default()
        };
        o.fix();
        assert_eq!(o.codec, Codec::Vp9);
        assert_eq!(o.encoder, Encoder::Auto, "VP9 has no graphics card encoder");
        let mut keep = ExportOptions {
            container: Container::Mkv,
            codec: Codec::H265,
            ..ExportOptions::default()
        };
        keep.fix();
        assert_eq!(keep.codec, Codec::H265);
    }

    #[test]
    fn auto_tries_the_graphics_card_first_and_the_processor_after() {
        let auto = ExportOptions::default().video_attempts();
        assert_eq!(auto.len(), 2);
        assert_eq!(name(auto[0].as_ref()), "h264_nvenc");
        assert_eq!(option(auto[0].as_ref(), "preset"), Some("p5"));
        assert_eq!(option(auto[0].as_ref(), "cq"), Some("21"));
        assert_eq!(name(auto[1].as_ref()), "libx264");
        assert_eq!(option(auto[1].as_ref(), "preset"), Some("veryfast"));
        let cpu = ExportOptions {
            encoder: Encoder::Cpu,
            ..ExportOptions::default()
        };
        assert_eq!(cpu.video_attempts().len(), 1);
        let gpu_h265_mp4 = ExportOptions {
            encoder: Encoder::Gpu,
            codec: Codec::H265,
            ..ExportOptions::default()
        }
        .video_attempts();
        assert_eq!(gpu_h265_mp4.len(), 1);
        assert_eq!(name(gpu_h265_mp4[0].as_ref()), "hevc_nvenc");
        assert_eq!(option(gpu_h265_mp4[0].as_ref(), "tag"), Some("hvc1"));
        let sound = ExportOptions {
            kind: Kind::Audio,
            ..ExportOptions::default()
        };
        assert_eq!(sound.video_attempts(), [None]);
    }

    #[test]
    fn every_encoder_an_export_can_ask_for_is_built_in() {
        for &container in &Container::ALL {
            for &codec in container.codecs() {
                let o = ExportOptions {
                    container,
                    codec,
                    ..ExportOptions::default()
                };
                for video in o.video_attempts() {
                    assert!(media::has_encoder(name(video.as_ref())), "{video:?}");
                }
            }
        }
    }

    #[test]
    fn quality_changes_the_number_in_the_right_direction() {
        let q = |quality| {
            let o = ExportOptions {
                quality,
                encoder: Encoder::Cpu,
                ..ExportOptions::default()
            };
            option(o.video_attempts()[0].as_ref(), "crf")
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        assert!(q(Quality::High) < q(Quality::Balanced));
        assert!(q(Quality::Balanced) < q(Quality::Small));
    }

    #[test]
    fn drawn_subtitles_and_scaling_run_on_the_whole_picture_before_the_cuts() {
        let o = ExportOptions {
            resolution: Resolution::P720,
            ..ExportOptions::default()
        };
        let cuts = [Cut {
            start: 10.0,
            end: 20.0,
        }];
        let job = o.job(
            Path::new("in.mp4"),
            Some("s.ass"),
            (100.0, &cuts),
            None,
            Path::new("out.part"),
        );
        assert_eq!(
            job.filters,
            Filters::Cuts {
                video: Some("subtitles=s.ass,scale=-2:'min(ih,720)'".into()),
                parts: vec![(0.0, Some(10.0)), (20.0, None)],
            }
        );
        assert_eq!(
            (job.format.as_str(), job.output.as_path()),
            ("mp4", Path::new("out.part"))
        );

        let whole = o.job(
            Path::new("in.mp4"),
            Some("s.ass"),
            (100.0, &[]),
            None,
            Path::new("o"),
        );
        assert_eq!(
            whole.filters,
            Filters::Direct {
                video: Some("subtitles=s.ass,scale=-2:'min(ih,720)'".into()),
                audio: AudioTracks::All,
            },
            "every sound track stays"
        );
        let plain = ExportOptions {
            subtitles: SubtitleMode::Off,
            ..ExportOptions::default()
        };
        let job = plain.job(
            Path::new("in.mp4"),
            None,
            (100.0, &[]),
            None,
            Path::new("o"),
        );
        assert_eq!(
            job.filters,
            Filters::Direct {
                video: None,
                audio: AudioTracks::All,
            }
        );
    }

    #[test]
    fn a_subtitle_track_is_in_the_container_s_own_format() {
        for (container, codec, sound) in [
            (Container::Mp4, "mov_text", "aac"),
            (Container::Mov, "mov_text", "aac"),
            (Container::Mkv, "ass", "aac"),
            (Container::Webm, "webvtt", "libopus"),
        ] {
            let o = ExportOptions {
                container,
                subtitles: SubtitleMode::Track,
                ..ExportOptions::default()
            };
            let job = o.job(
                Path::new("in.mp4"),
                Some("s.srt"),
                (100.0, &[]),
                None,
                Path::new("o"),
            );
            assert_eq!(
                job.subtitles,
                Some(SubtitleTrack {
                    file: "s.srt".into(),
                    codec: codec.into()
                })
            );
            assert_eq!(job.audio.name, sound);
            assert_eq!(job.format, container.ffmpeg_format());
            assert!(
                matches!(job.filters, Filters::Direct { video: None, .. }),
                "a track is not drawn"
            );
        }
    }

    #[test]
    fn audio_only_has_no_picture_and_its_own_codec() {
        let o = ExportOptions {
            kind: Kind::Audio,
            audio_format: AudioFormat::Flac,
            resolution: Resolution::P720,
            ..ExportOptions::default()
        };
        assert_eq!(o.extension(), "flac");
        let job = o.job(
            Path::new("in.mp4"),
            None,
            (100.0, &[]),
            None,
            Path::new("o"),
        );
        assert_eq!(
            job.filters,
            Filters::Direct {
                video: None,
                audio: AudioTracks::First,
            }
        );
        assert_eq!(job.video, None);
        assert_eq!(job.audio, EncoderSettings::new("flac"));
        assert_eq!(job.format, "flac");
        let cuts = [Cut {
            start: 1.0,
            end: 2.0,
        }];
        let cut = o.job(
            Path::new("in.mp4"),
            None,
            (100.0, &cuts),
            None,
            Path::new("o"),
        );
        assert_eq!(
            cut.filters,
            Filters::Cuts {
                video: None,
                parts: vec![(0.0, Some(1.0)), (2.0, None)],
            }
        );
        for (format, codec, container) in [
            (AudioFormat::Mp3, "libmp3lame", "mp3"),
            (AudioFormat::M4a, "aac", "ipod"),
            (AudioFormat::Wav, "pcm_s16le", "wav"),
        ] {
            let o = ExportOptions {
                audio_format: format,
                ..o.clone()
            };
            let job = o.job(
                Path::new("in.mp4"),
                None,
                (100.0, &[]),
                None,
                Path::new("o"),
            );
            assert_eq!(
                (job.audio.name.as_str(), job.format.as_str()),
                (codec, container)
            );
        }
    }

    #[test]
    fn the_style_is_used_where_it_can_show_and_plain_text_elsewhere() {
        let at = |subtitles, container| ExportOptions {
            container,
            subtitles,
            ..ExportOptions::default()
        };
        assert_eq!(
            at(SubtitleMode::Burn, Container::Mp4).subtitle_file(),
            Some("ass")
        );
        assert_eq!(
            at(SubtitleMode::Track, Container::Mkv).subtitle_file(),
            Some("ass")
        );
        assert_eq!(
            at(SubtitleMode::Track, Container::Mp4).subtitle_file(),
            Some("srt")
        );
        assert_eq!(at(SubtitleMode::Off, Container::Mp4).subtitle_file(), None);
        assert!(!at(SubtitleMode::Track, Container::Mp4).uses_style());
        let ass_file = ExportOptions {
            kind: Kind::Subtitles,
            subtitle_format: SubtitleFormat::Ass,
            ..ExportOptions::default()
        };
        assert!(ass_file.uses_style());
        assert_eq!(ass_file.extension(), "ass");
    }

    #[test]
    fn file_endings_follow_what_is_made() {
        let mut o = ExportOptions::default();
        assert_eq!(o.extension(), "mp4");
        o.container = Container::Webm;
        assert_eq!(o.extension(), "webm");
        o.kind = Kind::Subtitles;
        o.subtitle_format = SubtitleFormat::Vtt;
        assert_eq!(o.extension(), "vtt");
    }
}
