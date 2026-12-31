//! Everything on real files, which these tests make themselves from FFmpeg's test sources.
//! `cargo test -p media`

use std::path::{Path, PathBuf};
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, Dict, Input, Packet};
use crate::mux::Muxer;
use crate::*;

// ------------------------------------------------------------------------- helpers

/// A folder of its own, removed afterwards, with everything in its name that trips up escaping.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir()
            .join(format!("vipr-media-test-{}", std::process::id()))
            .join(format!("{name} فيلم, [1] it's; “q” {{x}} %d #2"));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn x264() -> EncoderSettings {
    EncoderSettings::new("libx264")
        .option("preset", "ultrafast")
        .option("crf", 18)
        .option("g", 15)
}

fn aac() -> EncoderSettings {
    EncoderSettings::new("aac").option("b", "128k")
}

fn export(job: Export) -> Result<()> {
    run_job_with(&Job::Export(job), &Cancel::new(), &mut |_| {})
}

/// A file made from filter sources; `graph` has the outputs `[v]` and/or `[a]`, `[a1]`.
fn generate(
    out: &Path,
    format: &str,
    video: Option<EncoderSettings>,
    audio: EncoderSettings,
    graph: &str,
) {
    export(Export {
        inputs: Vec::new(),
        filters: Filters::Complex(graph.to_string()),
        video,
        audio,
        subtitles: None,
        format: format.to_string(),
        output: out.to_path_buf(),
    })
    .unwrap_or_else(|e| panic!("making {}: {e}", out.display()));
}

fn pattern(size: &str, seconds: f64) -> String {
    format!(
        "testsrc2=size={size}:rate=30:duration={seconds}[v];\
         sine=frequency=440:sample_rate=48000:duration={seconds}[a]"
    )
}

fn clip(out: &Path, seconds: f64) {
    generate(
        out,
        "mp4",
        Some(x264()),
        aac(),
        &pattern("320x180", seconds),
    );
}

/// Black with a white box in the top left corner, so turning shows.
fn corner(size: &str, seconds: f64) -> String {
    format!(
        "color=c=black:size={size}:rate=30:duration={seconds},\
         drawbox=x=0:y=0:w=80:h=45:color=white:t=fill[v];\
         sine=sample_rate=48000:duration={seconds}[a]"
    )
}

fn black(out: &Path, seconds: f64) {
    let graph = format!(
        "color=c=black:size=320x180:rate=30:duration={seconds}[v];\
         sine=sample_rate=48000:duration={seconds}[a]"
    );
    generate(out, "mp4", Some(x264()), aac(), &graph);
}

#[derive(Default)]
struct Change<'a> {
    /// Clockwise degrees to show the picture turned.
    turn: Option<f64>,
    /// A PNG to attach as cover art.
    cover: Option<&'a [u8]>,
    /// Chapters as `(start, end)` seconds.
    chapters: &'a [(f64, f64)],
    title: Option<&'a str>,
    /// Titles of the audio tracks, in order.
    track_titles: &'a [&'a str],
}

/// Copy a file's packets into a new one, changing what describes it.
fn remux(from: &Path, to: &Path, format: &str, change: Change) {
    let mut input = Input::open(from, &Cancel::new()).unwrap();
    let mut muxer = Muxer::new(format, to).unwrap();
    let mut audio = 0;
    for i in 0..input.len() {
        let stream = input.stream(i);
        let new = muxer.add_copy(stream.codecpar, stream.time_base).unwrap();
        // SAFETY: a stream just made, and its parameters
        unsafe {
            if input.kind(i) == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
                if let Some(title) = change.track_titles.get(audio) {
                    let title = ff::cstring(title).unwrap();
                    ffi::av_dict_set(&mut (*new).metadata, c"title".as_ptr(), title.as_ptr(), 0);
                }
                audio += 1;
            }
            if input.kind(i) == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO
                && let Some(turn) = change.turn
            {
                let par = (*new).codecpar;
                let data = ffi::av_packet_side_data_new(
                    &mut (*par).coded_side_data,
                    &mut (*par).nb_coded_side_data,
                    ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
                    36,
                    0,
                );
                assert!(!data.is_null());
                ffi::av_display_rotation_set((*data).data.cast(), turn);
            }
        }
    }
    let cover = change.cover.map(|png| {
        // SAFETY: a zeroed parameter set with only what a cover needs
        unsafe {
            let par = ffi::avcodec_parameters_alloc();
            (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
            (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_PNG;
            (*par).width = 64;
            (*par).height = 36;
            let stream = muxer.add_copy(par, ff::rational(1, 90_000)).unwrap();
            (*stream).disposition = ffi::AV_DISPOSITION_ATTACHED_PIC;
            let mut par = par;
            ffi::avcodec_parameters_free(&mut par);
            ((*stream).index as usize, png)
        }
    });
    for (start, end) in change.chapters {
        let at = |s: &f64| (s * 1000.0) as i64;
        muxer
            .add_chapter((at(start), at(end)), ff::rational(1, 1000), ptr::null())
            .unwrap();
    }
    if let Some(title) = change.title {
        let mut tags = Dict::new();
        tags.set("title", title).unwrap();
        // SAFETY: the muxer copies what is in it
        muxer.copy_metadata(unsafe { *tags.as_mut() });
    }
    let mut options = Dict::new();
    muxer.start(to, &mut options).unwrap();
    if let Some((index, png)) = cover {
        let mut packet = Packet::new();
        // SAFETY: a new packet the size of the picture
        unsafe {
            ffi::av_new_packet(packet.as_ptr(), png.len() as i32);
            ptr::copy_nonoverlapping(png.as_ptr(), packet.data, png.len());
        }
        packet.pts = 0;
        packet.dts = 0;
        packet.flags |= ffi::AV_PKT_FLAG_KEY;
        muxer
            .write(&mut packet, index, ff::rational(1, 90_000))
            .unwrap();
    }
    let mut packet = Packet::new();
    while input.read(&mut packet).unwrap() {
        let index = packet.stream_index as usize;
        let time_base = input.stream(index).time_base;
        muxer.write(&mut packet, index, time_base).unwrap();
    }
    muxer.finish().unwrap();
}

/// `(kind, codec name)` of every stream.
fn streams(path: &Path) -> Vec<(char, String)> {
    let input = Input::open(path, &Cancel::new()).unwrap();
    (0..input.len())
        .map(|i| {
            let kind = match input.kind(i) {
                ffi::AVMediaType::AVMEDIA_TYPE_VIDEO => 'v',
                ffi::AVMediaType::AVMEDIA_TYPE_AUDIO => 'a',
                ffi::AVMediaType::AVMEDIA_TYPE_SUBTITLE => 's',
                _ => '?',
            };
            // SAFETY: every stream has parameters; codec names are static
            let name = unsafe {
                let id = (*input.stream(i).codecpar).codec_id;
                ff::string(ffi::avcodec_get_name(id)).unwrap()
            };
            (kind, name)
        })
        .collect()
}

fn codecs(path: &Path) -> Vec<String> {
    streams(path).into_iter().map(|s| s.1).collect()
}

fn format(width: u32, height: u32) -> VideoFormat {
    VideoFormat {
        width,
        height,
        fps: 30.0,
    }
}

/// Every frame from `start`.
fn frames(path: &Path, start: f64, format: VideoFormat) -> Vec<Vec<u8>> {
    let mut reader = VideoReader::open(path, start, format, &Cancel::new()).unwrap();
    let mut all = Vec::new();
    loop {
        let mut frame = vec![0; reader.frame_len()];
        if !reader.read(&mut frame).unwrap() {
            return all;
        }
        all.push(frame);
    }
}

fn first_frame(path: &Path, start: f64, format: VideoFormat) -> Vec<u8> {
    let mut reader = VideoReader::open(path, start, format, &Cancel::new()).unwrap();
    let mut frame = vec![0; reader.frame_len()];
    assert!(reader.read(&mut frame).unwrap(), "no frame at {start}");
    frame
}

fn samples(path: &Path, start: f64, rate: u32, channels: u16) -> Vec<f32> {
    let mut reader = AudioReader::open(path, start, rate, channels, &Cancel::new()).unwrap();
    let mut all = Vec::new();
    let mut piece = vec![0.0; 4096];
    loop {
        let n = reader.read(&mut piece).unwrap();
        if n == 0 {
            return all;
        }
        all.extend_from_slice(&piece[..n]);
    }
}

fn difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum::<f64>()
        / a.len() as f64
}

/// Mean brightness of a part of the Y plane.
fn brightness(
    frame: &[u8],
    width: usize,
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
) -> f64 {
    let count = x.len() * y.len();
    y.flat_map(|y| frame[y * width + x.start..y * width + x.end].iter())
        .map(|&v| f64::from(v))
        .sum::<f64>()
        / count as f64
}

struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Picture {
    fn from_png(bytes: &[u8]) -> Picture {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().unwrap();
        let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgb).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        rgb.truncate(info.buffer_size());
        Picture {
            width: info.width as usize,
            height: info.height as usize,
            rgb,
        }
    }

    /// Pixels close to white.
    fn bright(&self) -> usize {
        self.rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| p.iter().all(|&v| v > 180))
            .count()
    }
}

fn ass(text: &str, from: &str, to: &str) -> String {
    format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 180\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, \
         BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, \
         Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,5,10,10,10,1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
         Dialogue: 0,{from},{to},Default,,0,0,0,,{text}\n"
    )
}

const SRT: &str =
    "1\n00:00:00,500 --> 00:00:01,000\nfirst\n\n2\n00:00:01,200 --> 00:00:01,700\nمرحبا\n";

fn subtitle_packets(path: &Path) -> Vec<(f64, Vec<u8>)> {
    let mut input = Input::open(path, &Cancel::new()).unwrap();
    let index = input.streams_of(ffi::AVMediaType::AVMEDIA_TYPE_SUBTITLE)[0];
    let mut packet = Packet::new();
    let mut all = Vec::new();
    while input.read(&mut packet).unwrap() {
        if packet.stream_index as usize == index && packet.size > 2 {
            let at = ff::seconds(packet.pts, input.stream(index).time_base);
            // SAFETY: the packet's data is `size` long
            let data = unsafe { std::slice::from_raw_parts(packet.data, packet.size as usize) };
            all.push((at, data.to_vec()));
        }
    }
    all
}

fn duration(path: &Path) -> f64 {
    probe(path).unwrap().duration_secs.unwrap()
}

fn near(got: f64, want: f64, within: f64) {
    assert!(
        (got - want).abs() <= within,
        "{got} is not {want} ± {within}"
    );
}

// ------------------------------------------------------------------------- what is built in

#[test]
fn every_encoder_the_app_can_ask_for_is_built_in() {
    for name in [
        "libx264",
        "libx265",
        "libsvtav1",
        "libvpx-vp9",
        "h264_nvenc",
        "hevc_nvenc",
        "av1_nvenc",
        "aac",
        "libopus",
        "libmp3lame",
        "pcm_s16le",
        "flac",
        "mov_text",
        "ass",
        "webvtt",
        "png",
    ] {
        assert!(has_encoder(name), "{name} is missing from the FFmpeg build");
    }
    assert!(!has_encoder("nothing_like_this"));
    println!("FFmpeg {}", ffmpeg_version());
}

#[test]
fn encoder_settings_read_ffmpegs_own_spelling_and_a_job_survives_json() {
    let got = EncoderSettings::from_args(&[
        "-c:v",
        "hevc_nvenc",
        "-preset",
        "p5",
        "-cq",
        "24",
        "-tag:v",
        "hvc1",
    ])
    .unwrap();
    assert_eq!(
        got,
        EncoderSettings::new("hevc_nvenc")
            .option("preset", "p5")
            .option("cq", 24)
            .option("tag", "hvc1")
    );
    assert!(EncoderSettings::from_args(&["-preset", "p5"]).is_err());
    assert!(EncoderSettings::from_args(&["-c:v"]).is_err());

    let job = Job::Export(Export {
        inputs: vec![PathBuf::from("a b.mp4")],
        filters: Filters::Cuts {
            video: Some("subtitles=vipr-export.ass".into()),
            parts: vec![(0.0, Some(1.5)), (2.0, None)],
        },
        video: Some(got),
        audio: aac(),
        subtitles: Some(SubtitleTrack {
            file: PathBuf::from("vipr-export.srt"),
            codec: "mov_text".into(),
        }),
        format: "mp4".into(),
        output: PathBuf::from("out.mp4.part"),
    });
    let json = serde_json::to_string(&job).unwrap();
    assert_eq!(serde_json::from_str::<Job>(&json).unwrap(), job);
}

// ------------------------------------------------------------------------- reading

#[test]
fn probe_reads_size_rate_length_and_titled_tracks() {
    let dir = Folder::new("probe");
    let two = dir.path("two tracks.mkv");
    let graph = "testsrc2=size=320x180:rate=25:duration=2[v];\
                 sine=duration=2[a0];sine=frequency=880:duration=2[a1]";
    generate(&two, "matroska", Some(x264()), aac(), graph);
    let titled = dir.path("titled.mkv");
    remux(
        &two,
        &titled,
        "matroska",
        Change {
            track_titles: &["Mix (Mic + System)", "Mic"],
            ..Change::default()
        },
    );
    let got = probe(&titled).unwrap();
    assert_eq!((got.width, got.height, got.rotation), (320, 180, 0));
    assert_eq!(got.fps, Some(25.0));
    near(got.duration_secs.unwrap(), 2.0, 0.1);
    assert!(got.has_video && got.has_audio());
    let titles: Vec<_> = got
        .audio_tracks
        .iter()
        .map(|t| t.title.as_deref())
        .collect();
    assert_eq!(titles, [Some("Mix (Mic + System)"), Some("Mic")]);

    let missing = probe(&dir.path("nope.mp4")).unwrap_err().to_string();
    assert!(
        missing.to_lowercase().contains("no such file or directory"),
        "{missing}"
    );
    let text = dir.path("text.mp4");
    std::fs::write(&text, "not a video\n".repeat(100)).unwrap();
    assert!(probe(&text).is_err());
    assert!(!can_read_audio(&text));
    assert!(can_read_audio(&titled));
}

#[test]
fn avi_flv_and_ts_are_read_played_and_transcribed() {
    let dir = Folder::new("containers");
    let made = [
        (
            "clip.avi",
            "avi",
            EncoderSettings::new("mpeg4"),
            EncoderSettings::new("libmp3lame"),
        ),
        ("clip.flv", "flv", x264(), aac()),
        ("clip.ts", "mpegts", x264(), aac()),
    ];
    for (name, container, video, audio) in made {
        let path = dir.path(name);
        let graph = "testsrc2=size=320x180:rate=30:duration=3[v];\
                     sine=frequency=440:sample_rate=48000:duration=3[a]";
        // MP3 takes 44.1 or 48 kHz
        generate(&path, container, Some(video), audio, graph);
        let got = probe(&path).unwrap();
        assert!(got.has_video && got.has_audio(), "{name}");
        assert_eq!((got.width, got.height), (320, 180), "{name}");
        near(got.duration_secs.unwrap(), 3.0, 0.2);

        assert!(can_read_audio(&path), "{name}");
        let sound = audio::decode_with_ffmpeg(&path, &Cancel::new()).unwrap();
        near(sound.len() as f64 / 16_000.0, 3.0, 0.1);
        let loud = sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32;
        assert!(loud > 0.001, "{name}: silence");
        near(
            decode_to_mono_16k(&path, &Cancel::new()).unwrap().len() as f64 / 16_000.0,
            3.0,
            0.1,
        );

        let shown = frames(&path, 0.0, format(160, 90));
        near(shown.len() as f64, 90.0, 2.0);
        // a seek lands on the same picture, also in containers without an index
        let at = first_frame(&path, 2.0, format(160, 90));
        let off = difference(&at, &shown[60]);
        assert!(off < 2.0, "{name}: {off}");
        near(
            samples(&path, 2.0, 48_000, 2).len() as f64 / 96_000.0,
            1.0,
            0.1,
        );
    }
}

#[test]
fn seeking_is_as_exact_as_ffmpegs_ss() {
    let dir = Folder::new("seek");
    let mp4 = dir.path("clip.mp4");
    // B frames and a keyframe every half second
    let video = EncoderSettings::new("libx264")
        .option("preset", "veryfast")
        .option("crf", 16)
        .option("g", 15);
    generate(&mp4, "mp4", Some(video), aac(), &pattern("320x180", 4.0));
    let all = frames(&mp4, 0.0, format(320, 180));
    assert_eq!(all.len(), 120);
    for (start, n) in [(0.5, 15), (1.0, 30), (2.5, 75), (2.51, 76), (3.9, 117)] {
        let got = first_frame(&mp4, start, format(320, 180));
        let off: Vec<f64> = [n - 1, n, (n + 1).min(119)]
            .iter()
            .map(|&i| difference(&got, &all[i]))
            .collect();
        assert!(off[1] < 0.5 && off[1] < off[0], "at {start}: {off:?}");
    }
    assert!(frames(&mp4, 10.0, format(320, 180)).is_empty());

    // a sweep never repeats, so a sound seek that is off shows
    let wav = dir.path("sweep.wav");
    generate(
        &wav,
        "wav",
        None,
        EncoderSettings::new("pcm_s16le"),
        "aevalsrc=exprs=0.5*sin(2*PI*(200+150*t)*t):sample_rate=48000:duration=4[a]",
    );
    let whole = samples(&wav, 0.0, 48_000, 1);
    assert_eq!(whole.len(), 192_000);
    let from = samples(&wav, 1.5, 48_000, 1);
    assert_eq!(from.len(), 120_000);
    assert_eq!(&from[..1000], &whole[72_000..73_000]);
    // the same through AAC, within a sample or two of rounding
    let sweep = dir.path("sweep.m4a");
    generate(
        &sweep,
        "ipod",
        None,
        aac(),
        "aevalsrc=exprs=0.5*sin(2*PI*(200+150*t)*t):sample_rate=48000:duration=4[a]",
    );
    let whole = samples(&sweep, 0.0, 48_000, 1);
    let from = samples(&sweep, 1.5, 48_000, 1);
    let best = (71_000..73_000)
        .min_by_key(|&at| {
            let off: f32 = from[4000..6000]
                .iter()
                .zip(&whole[at + 4000..at + 6000])
                .map(|(a, b)| (a - b) * (a - b))
                .sum();
            (off * 1e6) as u64
        })
        .unwrap();
    near(best as f64, 72_000.0, 2.0);
}

#[test]
fn a_turned_recording_is_shown_upright() {
    let dir = Folder::new("turned");
    let flat = dir.path("flat.mp4");
    generate(&flat, "mp4", Some(x264()), aac(), &corner("320x180", 2.0));
    let subs = dir.path("none.ass");
    std::fs::write(&subs, ass("x", "0:00:09.00", "0:00:10.00")).unwrap();
    // (degrees, shown size, where the top left box ends up)
    for (turn, size, spot) in [
        (90.0, (180, 320), (135..180, 0..80)),
        (180.0, (320, 180), (240..320, 135..180)),
        (270.0, (180, 320), (0..45, 240..320)),
    ] {
        let turned = dir.path(&format!("turned {turn}.mp4"));
        remux(
            &flat,
            &turned,
            "mp4",
            Change {
                turn: Some(turn),
                ..Change::default()
            },
        );
        let got = probe(&turned).unwrap();
        assert_eq!(got.rotation, turn as u32);
        assert_eq!((got.width, got.height), size, "turned {turn}");
        let shown = first_frame(&turned, 0.0, format(size.0, size.1));
        let lit = brightness(&shown, size.0 as usize, spot.0.clone(), spot.1.clone());
        assert!(lit > 200.0, "turned {turn}: {lit}");

        let still = Picture::from_png(&preview_frame(&turned, 1.0, &subs, size.0).unwrap());
        assert_eq!(
            (still.width, still.height),
            (size.0 as usize, size.1 as usize)
        );
        let white = still.bright();
        assert!(white > 3000, "turned {turn}: {white}");

        // an export turns the pixels and drops the flag
        let out = dir.path(&format!("out {turn}.mp4"));
        export(Export {
            inputs: vec![turned],
            filters: Filters::Direct {
                video: None,
                audio: AudioTracks::All,
            },
            video: Some(x264()),
            audio: aac(),
            subtitles: None,
            format: "mp4".into(),
            output: out.clone(),
        })
        .unwrap();
        let got = probe(&out).unwrap();
        assert_eq!((got.rotation, got.width, got.height), (0, size.0, size.1));
        let shown = first_frame(&out, 0.0, format(size.0, size.1));
        assert!(brightness(&shown, size.0 as usize, spot.0.clone(), spot.1.clone()) > 200.0);
    }
}

#[test]
fn cover_art_is_not_a_picture() {
    let dir = Folder::new("cover");
    let video = dir.path("clip.mp4");
    black(&video, 1.0);
    let subs = dir.path("s.ass");
    std::fs::write(&subs, ass("COVER", "0:00:00.00", "0:00:05.00")).unwrap();
    let cover = preview_frame(&video, 0.0, &subs, 64).unwrap();

    let sound = dir.path("song.m4a");
    generate(&sound, "ipod", None, aac(), "sine=duration=1[a]");
    for (name, container) in [("covered.m4a", "ipod"), ("covered.mp3", "mp3")] {
        let source = if container == "mp3" {
            let mp3 = dir.path("song.mp3");
            generate(
                &mp3,
                "mp3",
                None,
                EncoderSettings::new("libmp3lame"),
                "sine=duration=1[a]",
            );
            mp3
        } else {
            sound.clone()
        };
        let covered = dir.path(name);
        remux(
            &source,
            &covered,
            container,
            Change {
                cover: Some(&cover),
                ..Change::default()
            },
        );
        assert_eq!(streams(&covered).len(), 2, "{name} has its cover");
        let got = probe(&covered).unwrap();
        assert!(!got.has_video && got.has_audio(), "{name}: {got:?}");
        assert!(matches!(
            VideoReader::open(&covered, 0.0, format(64, 36), &Cancel::new()),
            Err(Error::NoVideo(_))
        ));
        assert!(matches!(
            preview_frame(&covered, 0.0, &subs, 64),
            Err(Error::NoVideo(_))
        ));
        near(
            samples(&covered, 0.0, 16_000, 1).len() as f64 / 16_000.0,
            1.0,
            0.1,
        );
    }

    let covered = dir.path("covered.mp4");
    remux(
        &video,
        &covered,
        "mp4",
        Change {
            cover: Some(&cover),
            ..Change::default()
        },
    );
    assert_eq!(streams(&covered).len(), 3);
    assert_eq!(probe(&covered).unwrap().width, 320);
    for filters in [
        Filters::Direct {
            video: None,
            audio: AudioTracks::All,
        },
        Filters::Cuts {
            video: None,
            parts: vec![(0.0, Some(0.3)), (0.6, None)],
        },
    ] {
        let out = dir.path("out.mp4");
        export(Export {
            inputs: vec![covered.clone()],
            filters,
            video: Some(x264()),
            audio: aac(),
            subtitles: None,
            format: "mp4".into(),
            output: out.clone(),
        })
        .unwrap();
        assert_eq!(codecs(&out), ["h264", "aac"]);
    }
}

#[test]
fn a_recording_without_sound_can_be_exported_and_cut() {
    let dir = Folder::new("silent");
    let silent = dir.path("silent.mp4");
    generate(
        &silent,
        "mp4",
        Some(x264()),
        aac(),
        "testsrc2=size=320x180:rate=30:duration=3[v]",
    );
    let got = probe(&silent).unwrap();
    assert!(got.has_video && !got.has_audio());
    assert!(!can_read_audio(&silent));
    assert!(decode_to_mono_16k(&silent, &Cancel::new()).is_err());
    assert!(matches!(
        AudioReader::open(&silent, 0.0, 48_000, 2, &Cancel::new()),
        Err(Error::NoAudio(_))
    ));
    for (filters, length) in [
        (
            Filters::Direct {
                video: None,
                audio: AudioTracks::All,
            },
            3.0,
        ),
        (
            Filters::Cuts {
                video: None,
                parts: vec![(0.0, Some(1.0)), (2.0, None)],
            },
            2.0,
        ),
    ] {
        let out = dir.path("out.mp4");
        export(Export {
            inputs: vec![silent.clone()],
            filters,
            video: Some(x264()),
            audio: aac(),
            subtitles: None,
            format: "mp4".into(),
            output: out.clone(),
        })
        .unwrap();
        assert_eq!(codecs(&out), ["h264"]);
        near(duration(&out), length, 0.1);
    }
    for filters in [
        Filters::Direct {
            video: None,
            audio: AudioTracks::First,
        },
        Filters::Cuts {
            video: None,
            parts: vec![(0.0, Some(1.0))],
        },
    ] {
        let error = export(Export {
            inputs: vec![silent.clone()],
            filters,
            video: None,
            audio: EncoderSettings::new("libmp3lame").option("q", 2),
            subtitles: None,
            format: "mp3".into(),
            output: dir.path("out.mp3"),
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("matches no streams"), "{error}");
    }
}

#[test]
fn cancelling_stops_reading_and_exporting() {
    let dir = Folder::new("cancel");
    let path = dir.path("clip.mp4");
    clip(&path, 4.0);
    let cancel = Cancel::new();
    let mut video = VideoReader::open(&path, 0.0, format(320, 180), &cancel).unwrap();
    let mut sound = AudioReader::open(&path, 0.0, 48_000, 2, &cancel).unwrap();
    let mut frame = vec![0; video.frame_len()];
    assert!(video.read(&mut frame).unwrap());
    let other = cancel.clone();
    std::thread::spawn(move || other.cancel()).join().unwrap();
    // what is already decoded may still come out, then it stops
    let stopped = (0..200).any(|_| matches!(video.read(&mut frame), Err(Error::Cancelled)));
    assert!(stopped);
    let mut piece = vec![0.0; 1 << 20];
    assert!(matches!(sound.read(&mut piece), Err(Error::Cancelled)));
    assert!(matches!(
        VideoReader::open(&path, 0.0, format(320, 180), &cancel),
        Err(Error::Cancelled)
    ));
    assert!(decode_to_mono_16k(&path, &cancel).is_err());

    let cancel = Cancel::new();
    let job = Job::Export(Export {
        inputs: vec![path],
        filters: Filters::Direct {
            video: None,
            audio: AudioTracks::All,
        },
        video: Some(x264()),
        audio: aac(),
        subtitles: None,
        format: "mp4".into(),
        output: dir.path("out.mp4"),
    });
    let mut done = 0.0;
    let result = run_job_with(&job, &cancel, &mut |seconds| {
        done = seconds;
        if seconds > 0.0 {
            cancel.cancel();
        }
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(done < 4.0, "{done}");
}

// ------------------------------------------------------------------------- exporting

/// The app's encoder choices, at its Balanced quality.
fn app_encoders(codec: &str) -> (Option<&'static str>, Vec<&'static str>) {
    match codec {
        "h264" => (
            Some("h264_nvenc"),
            vec!["-c:v", "libx264", "-preset", "veryfast", "-crf", "21"],
        ),
        "hevc" => (
            Some("hevc_nvenc"),
            vec!["-c:v", "libx265", "-preset", "fast", "-crf", "24"],
        ),
        "av1" => (
            Some("av1_nvenc"),
            vec!["-c:v", "libsvtav1", "-preset", "8", "-crf", "32"],
        ),
        _ => (
            None,
            vec![
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "33",
                "-b:v",
                "0",
                "-row-mt",
                "1",
                "-deadline",
                "good",
                "-cpu-used",
                "4",
            ],
        ),
    }
}

#[test]
fn every_container_takes_every_codec_the_app_offers() {
    let dir = Folder::new("codecs");
    let source = dir.path("source.mp4");
    // NVENC has a smallest picture size
    generate(
        &source,
        "mp4",
        Some(x264()),
        aac(),
        &pattern("320x180", 1.0),
    );
    let mut gpu_report = Vec::new();
    for (container, extension, offered) in [
        ("mp4", "mp4", &["h264", "hevc", "av1"][..]),
        ("mov", "mov", &["h264", "hevc", "av1"]),
        ("matroska", "mkv", &["h264", "hevc", "av1", "vp9"]),
        ("webm", "webm", &["vp9", "av1"]),
    ] {
        let audio = if container == "webm" {
            EncoderSettings::from_args(&["-c:a", "libopus", "-b:a", "128k"]).unwrap()
        } else {
            EncoderSettings::from_args(&["-c:a", "aac", "-b:a", "192k"]).unwrap()
        };
        let sound = if container == "webm" { "opus" } else { "aac" };
        for &codec in offered {
            let (gpu, cpu) = app_encoders(codec);
            let out = dir.path(&format!("{codec}.{extension}"));
            let job = |video: EncoderSettings| Export {
                inputs: vec![source.clone()],
                filters: Filters::Direct {
                    video: None,
                    audio: AudioTracks::All,
                },
                video: Some(video),
                audio: audio.clone(),
                subtitles: None,
                format: container.into(),
                output: out.clone(),
            };
            let check = || {
                assert_eq!(codecs(&out), [codec, sound], "{container}");
                let got = probe(&out).unwrap();
                assert_eq!((got.width, got.height), (320, 180));
                near(got.duration_secs.unwrap(), 1.0, 0.15);
                near(frames(&out, 0.0, format(160, 90)).len() as f64, 30.0, 2.0);
            };
            let made = export(job(EncoderSettings::from_args(&cpu).unwrap()));
            // FFmpeg's MOV writer refuses AV1 ("av1 only supported in MP4 and AVIF"), as ffmpeg.exe did
            if (container, codec) == ("mov", "av1") {
                assert!(made.is_err(), "AV1 in MOV works now: tell the app");
                continue;
            }
            made.unwrap_or_else(|e| panic!("{codec} in {container}: {e}"));
            check();
            if codec == "hevc" && container != "matroska" {
                let input = Input::open(&out, &Cancel::new()).unwrap();
                // SAFETY: every stream has parameters
                let tag = unsafe { (*input.stream(0).codecpar).codec_tag };
                assert_eq!(tag.to_le_bytes(), *b"hvc1");
            }
            if let Some(name) = gpu {
                let video =
                    EncoderSettings::from_args(&["-c:v", name, "-preset", "p5", "-cq", "24"])
                        .unwrap();
                match export(job(video)) {
                    Ok(()) => {
                        check();
                        gpu_report.push(format!("{name} in {container}: works"));
                    }
                    Err(e) => gpu_report.push(format!("{name} in {container}: {e}")),
                }
            }
        }
    }
    println!("graphics card encoders:\n{}", gpu_report.join("\n"));
}

#[test]
fn sound_only_formats() {
    let dir = Folder::new("sound");
    let source = dir.path("source.mp4");
    clip(&source, 2.0);
    for (name, container, args, codec) in [
        (
            "o.mp3",
            "mp3",
            &["-c:a", "libmp3lame", "-q:a", "2"][..],
            "mp3",
        ),
        ("o.m4a", "ipod", &["-c:a", "aac", "-b:a", "192k"], "aac"),
        ("o.wav", "wav", &["-c:a", "pcm_s16le"], "pcm_s16le"),
        ("o.flac", "flac", &["-c:a", "flac"], "flac"),
    ] {
        for (filters, length) in [
            (
                Filters::Direct {
                    video: None,
                    audio: AudioTracks::First,
                },
                2.0,
            ),
            (
                Filters::Cuts {
                    video: None,
                    parts: vec![(0.0, Some(0.5)), (1.0, None)],
                },
                1.5,
            ),
        ] {
            let out = dir.path(name);
            export(Export {
                inputs: vec![source.clone()],
                filters,
                video: None,
                audio: EncoderSettings::from_args(args).unwrap(),
                subtitles: None,
                format: container.into(),
                output: out.clone(),
            })
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(codecs(&out), [codec]);
            near(duration(&out), length, 0.15);
            assert!(can_read_audio(&out));
        }
    }
}

#[test]
fn every_sound_track_and_the_files_tags_and_chapters_are_kept() {
    let dir = Folder::new("tags");
    let two = dir.path("two.mp4");
    let graph = "testsrc2=size=320x180:rate=30:duration=4[v];\
                 sine=duration=4[a0];sine=frequency=880:duration=4[a1]";
    generate(&two, "mp4", Some(x264()), aac(), graph);
    let tagged = dir.path("tagged.mp4");
    remux(
        &two,
        &tagged,
        "mp4",
        Change {
            chapters: &[(0.0, 1.0), (1.0, 2.0), (2.0, 4.0)],
            title: Some("اجتماع"),
            ..Change::default()
        },
    );
    let chapters = |path: &Path| {
        let input = Input::open(path, &Cancel::new()).unwrap();
        let context = input.context();
        (0..context.nb_chapters as usize)
            .map(|i| {
                // SAFETY: inside the chapter table
                let c = unsafe { &**context.chapters.add(i) };
                (
                    ff::seconds(c.start, c.time_base),
                    ff::seconds(c.end, c.time_base),
                )
            })
            .collect::<Vec<_>>()
    };
    let title = |path: &Path| {
        let input = Input::open(path, &Cancel::new()).unwrap();
        ff::metadata(input.context().metadata, "title")
    };
    let same = |got: Vec<(f64, f64)>, want: &[(f64, f64)]| {
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (got, want) in got.iter().zip(want) {
            near(got.0, want.0, 0.02);
            near(got.1, want.1, 0.1);
        }
    };
    let out = dir.path("out.mp4");
    let job = |filters| Export {
        inputs: vec![tagged.clone()],
        filters,
        video: Some(x264()),
        audio: aac(),
        subtitles: None,
        format: "mp4".into(),
        output: out.clone(),
    };
    export(job(Filters::Direct {
        video: Some("scale=-2:'min(ih,90)'".into()),
        audio: AudioTracks::All,
    }))
    .unwrap();
    assert_eq!(codecs(&out)[..3], ["h264", "aac", "aac"]);
    assert_eq!(probe(&out).unwrap().height, 90);
    assert_eq!(title(&out).as_deref(), Some("اجتماع"));
    same(chapters(&out), &[(0.0, 1.0), (1.0, 2.0), (2.0, 4.0)]);
    // the index is at the front (faststart)
    let bytes = std::fs::read(&out).unwrap();
    let at = |tag: &[u8]| bytes.windows(4).position(|w| w == tag).unwrap();
    assert!(at(b"moov") < at(b"mdat"));

    // cutting 0.5 to 2.0 takes a chapter with it and moves the rest
    export(job(Filters::Cuts {
        video: None,
        parts: vec![(0.0, Some(0.5)), (2.0, None)],
    }))
    .unwrap();
    near(duration(&out), 2.5, 0.1);
    same(chapters(&out), &[(0.0, 0.5), (0.5, 2.5)]);
    assert_eq!(title(&out).as_deref(), Some("اجتماع"));
}

#[test]
fn burned_in_subtitles_change_the_picture_at_their_time() {
    let dir = Folder::new("burn");
    let source = dir.path("black.mp4");
    black(&source, 3.0);
    let subs = dir.path("subs, [with] 'quotes'.ass");
    std::fs::write(&subs, ass("HELLO مرحبا", "0:00:01.00", "0:00:02.00")).unwrap();

    let at = |t| Picture::from_png(&preview_frame(&source, t, &subs, 640).unwrap());
    let before = at(0.5);
    let during = at(1.5);
    assert_eq!((during.width, during.height), (640, 360));
    assert_eq!(before.bright(), 0);
    assert!(during.bright() > 500, "{}", during.bright());
    assert_eq!(at(2.5).bright(), 0);
    assert!(preview_frame(&source, 30.0, &subs, 640).is_err());
    assert!(preview_frame(&source, 1.5, &dir.path("missing.ass"), 640).is_err());

    // a stream that starts late in its own clock (TS) still shows the subtitle of the recording's time
    let ts = dir.path("black.ts");
    remux(&source, &ts, "mpegts", Change::default());
    let shown = Picture::from_png(&preview_frame(&ts, 1.5, &subs, 640).unwrap());
    assert!(shown.bright() > 500);
    assert_eq!(
        Picture::from_png(&preview_frame(&ts, 0.5, &subs, 640).unwrap()).bright(),
        0
    );

    // the export: the filter names the file relative to the folder the job runs in, as the app's does
    std::fs::write(
        dir.path("vipr-export.ass"),
        ass("HELLO", "0:00:01.00", "0:00:02.00"),
    )
    .unwrap();
    let back = std::env::current_dir().unwrap();
    for (name, filters) in [
        (
            "whole.mp4",
            Filters::Direct {
                video: Some("subtitles=vipr-export.ass".into()),
                audio: AudioTracks::All,
            },
        ),
        // the subtitles are drawn before cutting, so they keep the recording's times
        (
            "cut.mp4",
            Filters::Cuts {
                video: Some("subtitles=vipr-export.ass".into()),
                parts: vec![(0.5, None)],
            },
        ),
    ] {
        let out = dir.path(name);
        let job = Job::Export(Export {
            inputs: vec![source.clone()],
            filters,
            video: Some(x264()),
            audio: aac(),
            subtitles: None,
            format: "mp4".into(),
            output: out.clone(),
        });
        let file = dir.path("job.json");
        std::fs::write(&file, serde_json::to_vec(&job).unwrap()).unwrap();
        std::env::set_current_dir(&dir.0).unwrap();
        let code = run_job_file(&file);
        std::env::set_current_dir(&back).unwrap();
        assert_eq!(code, 0, "{name}");
        let shown = frames(&out, 0.0, format(320, 180));
        let lit = |t: f64| {
            shown[(t * 30.0) as usize][..320 * 180]
                .iter()
                .filter(|&&v| v > 180)
                .count()
        };
        let shift = if name == "cut.mp4" { 0.5 } else { 0.0 };
        assert_eq!(lit(0.7 - shift), 0, "{name}");
        assert!(lit(1.5 - shift) > 100, "{name}: {}", lit(1.5 - shift));
        assert_eq!(lit(2.4 - shift), 0, "{name}");
    }
    let bad = dir.path("bad.json");
    std::fs::write(&bad, "{}").unwrap();
    assert_eq!(run_job_file(&bad), 1);
}

#[test]
fn a_subtitle_track_goes_into_each_container() {
    let dir = Folder::new("track");
    let source = dir.path("source.mp4");
    clip(&source, 2.0);
    let srt = dir.path("vipr-export.srt");
    std::fs::write(&srt, SRT).unwrap();
    let styled = dir.path("vipr-export.ass");
    std::fs::write(&styled, ass("first", "0:00:00.50", "0:00:01.00")).unwrap();
    let vp9 = EncoderSettings::new("libvpx-vp9")
        .option("deadline", "realtime")
        .option("cpu-used", 8);
    for (container, extension, file, encoder, codec, video, audio) in [
        ("mp4", "mp4", &srt, "mov_text", "mov_text", x264(), aac()),
        ("mov", "mov", &srt, "mov_text", "mov_text", x264(), aac()),
        ("matroska", "mkv", &styled, "ass", "ass", x264(), aac()),
        (
            "webm",
            "webm",
            &srt,
            "webvtt",
            "webvtt",
            vp9,
            EncoderSettings::new("libopus"),
        ),
    ] {
        for filters in [
            Filters::Direct {
                video: None,
                audio: AudioTracks::All,
            },
            Filters::Cuts {
                video: None,
                parts: vec![(0.0, None)],
            },
        ] {
            let out = dir.path(&format!("out.{extension}"));
            export(Export {
                inputs: vec![source.clone()],
                filters,
                video: Some(video.clone()),
                audio: audio.clone(),
                subtitles: Some(SubtitleTrack {
                    file: file.clone(),
                    codec: encoder.into(),
                }),
                format: container.into(),
                output: out.clone(),
            })
            .unwrap_or_else(|e| panic!("{container}: {e}"));
            let kinds = streams(&out);
            assert_eq!(kinds.len(), 3, "{container}");
            assert_eq!(kinds[2], ('s', codec.to_string()));
            let events = subtitle_packets(&out);
            near(events[0].0, 0.5, 0.01);
            let text = String::from_utf8_lossy(&events[0].1).into_owned();
            assert!(text.contains("first"), "{container}: {text}");
            if file == &srt {
                assert_eq!(events.len(), 2, "{container}");
                near(events[1].0, 1.2, 0.01);
                assert!(String::from_utf8_lossy(&events[1].1).contains("مرحبا"));
            }
        }
    }
}

#[test]
fn recordings_are_joined_into_one() {
    let dir = Folder::new("join");
    let first = dir.path("first.mp4");
    clip(&first, 3.0);
    // another shape and rate, and no sound
    let second = dir.path("second.mkv");
    generate(
        &second,
        "matroska",
        Some(x264()),
        aac(),
        "testsrc2=size=240x240:rate=25:duration=2[v]",
    );
    let srt = dir.path("s.srt");
    std::fs::write(&srt, SRT).unwrap();
    // the graph the app writes: the first recording cut in two parts, the second given silence
    let fit = "scale=320:180:force_original_aspect_ratio=decrease,pad=320:180:(ow-iw)/2:(oh-ih)/2,\
               setsar=1,fps=30,format=yuv420p";
    let sound = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
    let graph = format!(
        "[0:v:0]{fit},split=2[vs0_0][vs0_1];[0:a:0]{sound},asplit=2[as0_0][as0_1];\
         [vs0_0]trim=start=0.000:end=1.000,setpts=PTS-STARTPTS[v0_0];\
         [as0_0]atrim=start=0.000:end=1.000,asetpts=PTS-STARTPTS[a0_0];\
         [vs0_1]trim=start=2.000,setpts=PTS-STARTPTS[v0_1];\
         [as0_1]atrim=start=2.000,asetpts=PTS-STARTPTS[a0_1];\
         [1:v:0]{fit},split=1[vs1_0];[vs1_0]trim=start=0.000,setpts=PTS-STARTPTS[v1_0];\
         anullsrc=r=48000:cl=stereo,atrim=duration=2.000,aformat=sample_fmts=fltp:channel_layouts=stereo[a1_0];\
         [v0_0][a0_0][v0_1][a0_1][v1_0][a1_0]concat=n=3:v=1:a=1[cv][a];[cv]null[v]"
    );
    let out = dir.path("joined.mp4");
    export(Export {
        inputs: vec![first.clone(), second.clone()],
        filters: Filters::Complex(graph),
        video: Some(x264()),
        audio: aac(),
        subtitles: Some(SubtitleTrack {
            file: srt,
            codec: "mov_text".into(),
        }),
        format: "mp4".into(),
        output: out.clone(),
    })
    .unwrap();
    assert_eq!(codecs(&out), ["h264", "aac", "mov_text"]);
    let got = probe(&out).unwrap();
    assert_eq!((got.width, got.height, got.fps), (320, 180, Some(30.0)));
    near(got.duration_secs.unwrap(), 4.0, 0.1);
    near(frames(&out, 0.0, format(320, 180)).len() as f64, 120.0, 2.0);
    let sound = samples(&out, 0.0, 16_000, 1);
    near(sound.len() as f64 / 16_000.0, 4.0, 0.1);
    let loud = |from: usize| sound[from..from + 8000].iter().map(|s| s * s).sum::<f32>();
    assert!(
        loud(8000) > 1.0 && loud(3 * 16_000) < 0.01,
        "silence for the second"
    );

    // the same as sound only
    let graph = "[0:a:0]anull[a0];anullsrc=r=48000:cl=stereo,atrim=duration=2.000[a1];\
                 [a0][a1]concat=n=2:v=0:a=1[a]";
    let out = dir.path("joined.mp3");
    export(Export {
        inputs: vec![first, second],
        filters: Filters::Complex(graph.into()),
        video: None,
        audio: EncoderSettings::new("libmp3lame").option("q", 2),
        subtitles: None,
        format: "mp3".into(),
        output: out.clone(),
    })
    .unwrap();
    near(duration(&out), 5.0, 0.15);
}

#[test]
fn a_wav_job_gives_the_workers_their_sound() {
    let dir = Folder::new("wav");
    let source = dir.path("source.mp4");
    clip(&source, 2.0);
    let out = dir.path("sound.16k.wav");
    let job = Job::Wav {
        input: source,
        output: out.clone(),
    };
    run_job(&job).unwrap();
    let (samples, rate) = engine::audio::decode_mono(&out).unwrap();
    assert_eq!(rate, 16_000);
    near(samples.len() as f64 / 16_000.0, 2.0, 0.1);
    assert!(
        run_job(&Job::Wav {
            input: dir.path("nope.mp4"),
            output: out,
        })
        .is_err()
    );
}

#[test]
fn a_damaged_or_missing_input_says_why() {
    let dir = Folder::new("bad");
    let error = export(Export {
        inputs: vec![dir.path("gone.mp4")],
        filters: Filters::Direct {
            video: None,
            audio: AudioTracks::All,
        },
        video: Some(x264()),
        audio: aac(),
        subtitles: None,
        format: "mp4".into(),
        output: dir.path("o.mp4"),
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.to_lowercase().contains("no such file or directory"),
        "{error}"
    );
    let source = dir.path("source.mp4");
    clip(&source, 1.0);
    let error = export(Export {
        inputs: vec![source.clone()],
        filters: Filters::Direct {
            video: None,
            audio: AudioTracks::All,
        },
        video: Some(x264()),
        audio: aac(),
        subtitles: None,
        format: "mp4".into(),
        output: dir.path("no such folder").join("o.mp4"),
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.to_lowercase().contains("no such file or directory"),
        "{error}"
    );
}

#[test]
fn surround_sound_is_fitted_to_each_encoder() {
    let dir = Folder::new("surround");
    for layout in ["5.1", "5.1(side)", "7.1"] {
        let source = dir.path("surround.mkv");
        generate(
            &source,
            "matroska",
            Some(x264()),
            EncoderSettings::new("flac"),
            &format!(
                "testsrc2=size=160x90:rate=30:duration=1[v];\
                 sine=sample_rate=48000:duration=1,aformat=channel_layouts={layout}[a]"
            ),
        );
        let opus = EncoderSettings::new("libopus").option("b", "128k");
        let vp9 = EncoderSettings::from_args(&["-c:v", "libvpx-vp9", "-crf", "33", "-b:v", "0"]);
        for (format, video, audio) in [
            ("webm", Some(vp9.unwrap()), opus),
            ("mp4", Some(x264()), aac()),
            (
                "mp3",
                None,
                EncoderSettings::new("libmp3lame").option("q", 2),
            ),
            ("ipod", None, aac()),
            ("wav", None, EncoderSettings::new("pcm_s16le")),
            ("flac", None, EncoderSettings::new("flac")),
        ] {
            let out = dir.path(&format!("out.{format}"));
            export(Export {
                inputs: vec![source.clone()],
                filters: Filters::Direct {
                    video: None,
                    audio: AudioTracks::First,
                },
                video,
                audio,
                subtitles: None,
                format: format.into(),
                output: out.clone(),
            })
            .unwrap_or_else(|e| panic!("{layout} into {format}: {e}"));
            near(duration(&out), 1.0, 0.15);
        }
    }
}

/// The app opens a reader in one thread and may read it in another.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<VideoReader>();
    send::<AudioReader>();
    send::<Cancel>();
};
