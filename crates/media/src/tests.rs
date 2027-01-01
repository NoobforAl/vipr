//! Everything on real files, which these tests make themselves from FFmpeg's test sources.
//! `cargo test -p media`

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::ptr;

use ffmpeg_next::ffi;

use crate::ff::{self, Dict, Input, Packet};
use crate::graph;
use crate::mux::Muxer;
use crate::source::{Event, Source};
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

/// Held while a test changes the folder it runs in, which every thread shares.
static FOLDER_CHANGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    /// Seconds to add to the times of a packet of this kind at this time.
    retime: Option<&'a dyn Fn(ffi::AVMediaType, f64) -> f64>,
    /// Retime only when a packet is shown, leaving the decoding order as it was.
    shown_only: bool,
    /// Seconds a video packet at this time is to last.
    lasting: Option<&'a dyn Fn(f64) -> Option<f64>>,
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
                    ffi::av_dict_set(
                        &raw mut (*new).metadata,
                        c"title".as_ptr(),
                        title.as_ptr(),
                        0,
                    );
                }
                audio += 1;
            }
            if input.kind(i) == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO
                && let Some(turn) = change.turn
            {
                let par = (*new).codecpar;
                let data = ffi::av_packet_side_data_new(
                    &raw mut (*par).coded_side_data,
                    &raw mut (*par).nb_coded_side_data,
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
            ffi::avcodec_parameters_free(&raw mut par);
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
        if let Some(retime) = change.retime {
            let at = ff::seconds(packet.dts, time_base);
            let add = ff::rescale(
                (retime(input.kind(index), at) * 1e6) as i64,
                ff::MICROS,
                time_base,
            );
            packet.pts += add;
            if !change.shown_only {
                packet.dts += add;
            }
        }
        if let Some(lasting) = change.lasting
            && input.kind(index) == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO
            && let Some(seconds) = lasting(ff::seconds(packet.dts, time_base))
        {
            packet.duration = ff::rescale((seconds * 1e6) as i64, ff::MICROS, time_base);
        }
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
        // a seek lands on the same picture, also in containers without an index. It takes the first one not before
        // the time, as `-ss` does: the next one, where the pictures start over half a frame after the sound
        let at = first_frame(&path, 2.0, format(160, 90));
        let next = usize::from(starts(&path)[0] * 30.0 > 0.5);
        let off = difference(&at, &shown[60 + next]);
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
    assert_eq!(
        frames(&mp4, 10.0, format(320, 180)),
        [] as [std::vec::Vec<u8>; 0]
    );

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
        let changing = FOLDER_CHANGE.lock().unwrap();
        let back = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir.0).unwrap();
        let code = run_job_file(&file);
        std::env::set_current_dir(&back).unwrap();
        drop(changing);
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

// ------------------------------------------------------------------- odd shapes and late starts

/// A raw clip of any size and pixel shape, which no encoder of ours would make.
fn y4m(out: &Path, width: usize, height: usize, pixel: (u32, u32), frames: usize) {
    let mut bytes = format!(
        "YUV4MPEG2 W{width} H{height} F30:1 Ip A{}:{} C420jpeg\n",
        pixel.0, pixel.1
    )
    .into_bytes();
    let chroma = width.div_ceil(2) * height.div_ceil(2);
    for _ in 0..frames {
        bytes.extend_from_slice(b"FRAME\n");
        bytes.extend((0..width * height).map(|i| (i % 200) as u8 + 30));
        bytes.extend(std::iter::repeat_n(128, chroma * 2));
    }
    std::fs::write(out, bytes).unwrap();
}

/// A whole recording, exported as it is or through `filters`.
fn convert(input: &Path, out: &Path, format: &str, video: Option<&[&str]>, filters: Filters) {
    let audio = match format {
        "wav" => EncoderSettings::new("pcm_s16le"),
        "webm" => EncoderSettings::new("libopus"),
        _ => aac(),
    };
    export(Export {
        inputs: vec![input.to_path_buf()],
        filters,
        video: video.map(|v| EncoderSettings::from_args(v).unwrap()),
        audio,
        subtitles: None,
        format: format.into(),
        output: out.to_path_buf(),
    })
    .unwrap_or_else(|e| panic!("making {}: {e}", out.display()));
}

fn whole() -> Filters {
    Filters::Direct {
        video: None,
        audio: AudioTracks::All,
    }
}

const X264: &[&str] = &["-c:v", "libx264", "-preset", "ultrafast", "-crf", "20"];

/// Whether the first picture, or its stream, still says to turn it.
fn says_to_turn(path: &Path) -> bool {
    let mut source = Source::open_at(path, 0.0, &Cancel::new(), |input| {
        Ok(vec![input.video_streams()[0]])
    })
    .unwrap();
    let stream = source.input.video_streams()[0];
    loop {
        match source.next().unwrap() {
            Some(Event::Frame(_, frame)) => {
                return graph::matrix(&frame, source.input.stream(stream)).is_some();
            }
            Some(Event::End(_)) => {}
            None => panic!("no picture in {}", path.display()),
        }
    }
}

#[test]
fn a_turned_picture_is_not_turned_a_second_time() {
    let dir = Folder::new("twice");
    let flat = dir.path("flat.mp4");
    black(&flat, 1.0);
    let turned = dir.path("turned.mp4");
    let change = Change {
        turn: Some(90.0),
        ..Change::default()
    };
    remux(&flat, &turned, "mp4", change);
    assert!(says_to_turn(&turned));

    // the pixels are turned, so nothing may ask a viewer to do it again
    let subs = dir.path("s.ass");
    std::fs::write(&subs, ass("UP", "0:00:00.00", "0:00:01.00")).unwrap();
    let still = preview_frame(&turned, 0.5, &subs, 180).unwrap();
    assert!(
        !still.windows(4).any(|w| w == b"eXIf"),
        "the PNG carries an orientation tag"
    );

    let vp9: &[&str] = &["-c:v", "libvpx-vp9", "-b:v", "200k"];
    let x265: &[&str] = &["-c:v", "libx265", "-preset", "ultrafast"];
    let av1: &[&str] = &["-c:v", "libsvtav1", "-preset", "12"];
    for (name, format, video) in [
        ("x264.mp4", "mp4", X264),
        ("x265.mp4", "mp4", x265),
        ("av1.mkv", "matroska", av1),
        ("vp9.webm", "webm", vp9),
    ] {
        let out = dir.path(name);
        convert(&turned, &out, format, Some(video), whole());
        assert!(!says_to_turn(&out), "{name} still says to turn");
    }
    // the graphics card's encoders too, where this machine can open them
    for name in ["h264_nvenc", "hevc_nvenc"] {
        let out = dir.path(&format!("{name}.mp4"));
        let made = export(Export {
            inputs: vec![turned.clone()],
            filters: whole(),
            video: Some(EncoderSettings::new(name)),
            audio: aac(),
            subtitles: None,
            format: "mp4".into(),
            output: out.clone(),
        });
        if made.is_ok() {
            println!("{name} checked");
            assert!(!says_to_turn(&out), "{name} still says to turn");
        }
    }
}

#[test]
fn odd_sizes_are_made_even_for_the_encoder() {
    let dir = Folder::new("odd");
    let odd = dir.path("odd.y4m");
    y4m(&odd, 641, 361, (1, 1), 30);
    let x265: &[&str] = &["-c:v", "libx265", "-preset", "ultrafast"];
    for (name, video) in [("x264.mp4", X264), ("x265.mp4", x265)] {
        let out = dir.path(name);
        convert(&odd, &out, "mp4", Some(video), whole());
        let got = probe(&out).unwrap();
        assert_eq!((got.width, got.height), (640, 360), "{name}");
    }
    let out = dir.path("cut.mp4");
    let cuts = Filters::Cuts {
        video: Some("null".into()),
        parts: vec![(0.0, Some(0.5)), (0.7, None)],
    };
    convert(&odd, &out, "mp4", Some(X264), cuts);
    assert_eq!(probe(&out).unwrap().width, 640);
}

#[test]
fn pixels_that_are_not_square_keep_their_shape() {
    let dir = Folder::new("anamorphic");
    let graph = "testsrc2=size=720x576:rate=30:duration=1,setsar=64/45[v];\
                 sine=sample_rate=48000:duration=1[a]";
    let wide = dir.path("wide.mp4");
    generate(&wide, "mp4", Some(x264()), aac(), graph);
    let got = probe(&wide).unwrap();
    assert_eq!((got.width, got.height), (1024, 576));

    let turned = dir.path("turned.mp4");
    let change = Change {
        turn: Some(90.0),
        ..Change::default()
    };
    remux(&wide, &turned, "mp4", change);
    let got = probe(&turned).unwrap();
    assert_eq!((got.width, got.height), (576, 1024));

    let subs = dir.path("s.ass");
    std::fs::write(&subs, ass("WIDE", "0:00:00.00", "0:00:01.00")).unwrap();
    for (source, size) in [(&wide, (640, 360)), (&turned, (640, 1138))] {
        let still = Picture::from_png(&preview_frame(source, 0.5, &subs, 640).unwrap());
        assert_eq!((still.width, still.height), size);
    }

    // one recording keeps the pixels it is stored as, and says what shape they are
    let vp9: &[&str] = &["-c:v", "libvpx-vp9", "-b:v", "200k"];
    let cuts = || Filters::Cuts {
        video: None,
        parts: vec![(0.0, Some(0.4)), (0.6, None)],
    };
    let limited = || Filters::Direct {
        video: Some("scale=-2:'min(ih,480)'".into()),
        audio: AudioTracks::All,
    };
    for (source, name, container, video, filters, kept, shown) in [
        (
            &wide,
            "wide.mp4",
            "mp4",
            X264,
            whole(),
            (720, 576, 64, 45),
            (1024, 576),
        ),
        (
            &wide,
            "wide.mov",
            "mov",
            X264,
            whole(),
            (720, 576, 64, 45),
            (1024, 576),
        ),
        (
            &wide,
            "wide.mkv",
            "matroska",
            X264,
            whole(),
            (720, 576, 64, 45),
            (1024, 576),
        ),
        (
            &wide,
            "wide.webm",
            "webm",
            vp9,
            whole(),
            (720, 576, 64, 45),
            (1024, 576),
        ),
        (
            &wide,
            "cut.mp4",
            "mp4",
            X264,
            cuts(),
            (720, 576, 64, 45),
            (1024, 576),
        ),
        (
            &wide,
            "480.mp4",
            "mp4",
            X264,
            limited(),
            (600, 480, 64, 45),
            (853, 480),
        ),
        (
            &turned,
            "turned.mp4",
            "mp4",
            X264,
            whole(),
            (576, 720, 45, 64),
            (405, 720),
        ),
    ] {
        let out = dir.path(&format!("out {name}"));
        convert(source, &out, container, Some(video), filters);
        assert_eq!(stored(&out), kept, "{name}");
        let got = probe(&out).unwrap();
        assert_eq!((got.width, got.height), shown, "{name}");
    }

    // fitted into a joined picture of the same proportions, it leaves no bars
    let joined = dir.path("joined.mp4");
    let fit = "[0:v:0]scale=640:360:force_original_aspect_ratio=decrease,\
               pad=640:360:(ow-iw)/2:(oh-ih)/2,setsar=1[v];[0:a:0]anull[a]";
    convert(
        &wide,
        &joined,
        "mp4",
        Some(X264),
        Filters::Complex(fit.into()),
    );
    let shown = first_frame(&joined, 0.0, format(640, 360));
    let edge = brightness(&shown, 640, 0..24, 0..360);
    assert!(edge > 40.0, "there is a bar at the side: {edge}");
}

/// Where each stream of a file starts, seconds.
fn starts(path: &Path) -> Vec<f64> {
    let input = Input::open(path, &Cancel::new()).unwrap();
    (0..input.len())
        .map(|i| ff::seconds(input.stream(i).start_time, input.stream(i).time_base))
        .collect()
}

/// When 16 kHz mono sound is first heard, seconds.
fn heard(samples: &[f32]) -> f64 {
    let first = samples.iter().position(|s| s.abs() > 0.02);
    first.expect("only silence") as f64 / 16_000.0
}

#[test]
fn sound_that_starts_late_stays_where_it_is() {
    let dir = Folder::new("late sound");
    let graph = "testsrc2=size=320x180:rate=30:duration=3[v];\
                 sine=sample_rate=48000:duration=2,asetpts=PTS+1/TB[a]";
    for (name, format) in [
        ("late.mp4", "mp4"),
        ("late.mkv", "matroska"),
        ("late.ts", "mpegts"),
    ] {
        let late = dir.path(name);
        generate(&late, format, Some(x264()), aac(), graph);
        let at = starts(&late);
        near(at[1] - at[0], 1.0, 0.1);

        // playback, from the start and from inside the gap
        let played = samples(&late, 0.0, 16_000, 1);
        near(heard(&played), 1.0, 0.1);
        near(played.len() as f64 / 16_000.0, 3.0, 0.1);
        near(heard(&samples(&late, 0.5, 16_000, 1)), 0.5, 0.1);

        // for speech recognition, whichever decoder reads it
        let speech = decode_to_mono_16k(&late, &Cancel::new()).unwrap();
        near(heard(&speech), 1.0, 0.1);
        near(speech.len() as f64 / 16_000.0, 3.0, 0.1);

        // a sound file has no times of its own to keep the gap in
        let wav = dir.path(&format!("{name}.wav"));
        convert(&late, &wav, "wav", None, whole());
        near(heard(&samples(&wav, 0.0, 16_000, 1)), 1.0, 0.1);

        // every kept part restarts its clock, so the gap has to be in the sound
        let cut = dir.path(&format!("{name} cut.mp4"));
        let cuts = Filters::Cuts {
            video: None,
            parts: vec![(0.0, Some(1.5)), (2.0, None)],
        };
        convert(&late, &cut, "mp4", Some(X264), cuts);
        let kept = samples(&cut, 0.0, 16_000, 1);
        near(heard(&kept), 1.0, 0.1);
        near(kept.len() as f64 / 16_000.0, 2.5, 0.15);
    }
}

#[test]
fn a_picture_that_starts_late_stays_in_step() {
    let dir = Folder::new("late picture");
    // white from a quarter of a second into the picture, which is 1.25 s into the file
    let graph = "color=c=black:size=320x180:rate=30:duration=2,\
                 drawbox=w=160:h=90:color=white:t=fill:enable='gte(t,0.25)',setpts=PTS+1/TB[v];\
                 sine=sample_rate=48000:duration=3[a]";
    for (name, format_name) in [("late.mp4", "mp4"), ("late.mkv", "matroska")] {
        let late = dir.path(name);
        generate(&late, format_name, Some(x264()), aac(), graph);
        let at = starts(&late);
        near(at[0] - at[1], 1.0, 0.1);

        // frame n belongs at n / fps
        near(frames(&late, 0.0, format(320, 180)).len() as f64, 90.0, 2.0);
        near(frames(&late, 0.5, format(320, 180)).len() as f64, 75.0, 2.0);

        let cut = dir.path(&format!("{name} cut.mp4"));
        let cuts = Filters::Cuts {
            video: None,
            parts: vec![(0.0, Some(1.5)), (2.0, None)],
        };
        convert(&late, &cut, "mp4", Some(X264), cuts);
        let kept = frames(&cut, 0.0, format(320, 180));
        near(kept.len() as f64, 75.0, 2.0);
        let mark = |n: usize| brightness(&kept[n], 320, 0..160, 0..90);
        assert!(mark(25) < 60.0, "{name}: the mark came early: {}", mark(25));
        assert!(mark(42) > 180.0, "{name}: no mark: {}", mark(42));

        // a still from before the first picture shows the words of that moment
        let subs = dir.path("s.ass");
        std::fs::write(&subs, ass("EARLY", "0:00:00.00", "0:00:00.50")).unwrap();
        let still = Picture::from_png(&preview_frame(&late, 0.2, &subs, 320).unwrap());
        assert!(still.bright() > 500, "{}", still.bright());
    }
}

/// The first picture stream as stored: `(width, height, pixel width, pixel height)`.
fn stored(path: &Path) -> (i32, i32, i32, i32) {
    let input = Input::open(path, &Cancel::new()).unwrap();
    let stream = input.stream(input.video_streams()[0]);
    // SAFETY: every stream has parameters
    let par = unsafe { &*stream.codecpar };
    let sar = match stream.sample_aspect_ratio {
        r if r.num > 0 => r,
        _ => par.sample_aspect_ratio,
    };
    (par.width, par.height, sar.num, sar.den)
}

/// Where the white is, as fractions of the picture: `[left, right, top, bottom]`. Fractions of the stored picture
/// are fractions of the shown one too, whatever shape the pixels are.
fn lit_box(luma: &[u8], width: usize, height: usize) -> [f64; 4] {
    let mut found = [width, 0, height, 0];
    for (i, _) in luma[..width * height]
        .iter()
        .enumerate()
        .filter(|p| *p.1 > 150)
    {
        let (x, y) = (i % width, i / width);
        found = [
            found[0].min(x),
            found[1].max(x + 1),
            found[2].min(y),
            found[3].max(y + 1),
        ];
    }
    assert!(found[1] > 0, "nothing was drawn");
    let (w, h) = (width as f64, height as f64);
    [
        found[0] as f64 / w,
        found[1] as f64 / w,
        found[2] as f64 / h,
        found[3] as f64 / h,
    ]
}

#[test]
fn burned_in_words_keep_their_shape_on_pixels_that_are_not_square() {
    let dir = Folder::new("burn shape");
    std::fs::write(
        dir.path("words.ass"),
        ass("WIDE WORDS", "0:00:00.00", "0:00:01.00"),
    )
    .unwrap();
    let black = |name: &str, size: &str, sar: &str| {
        let graph = format!(
            "color=c=black:size={size}:rate=30:duration=1,setsar={sar}[v];\
             sine=sample_rate=48000:duration=1[a]"
        );
        let path = dir.path(name);
        generate(&path, "mp4", Some(x264()), aac(), &graph);
        path
    };
    // the same export as the app's: the filter names the file in the folder the job runs in
    let burn = |source: &Path, name: &str, chain: &str, cut: bool| {
        let out = dir.path(name);
        let video = Some(format!("subtitles=words.ass{chain}"));
        let filters = if cut {
            Filters::Cuts {
                video,
                parts: vec![(0.0, Some(0.4)), (0.6, None)],
            }
        } else {
            Filters::Direct {
                video,
                audio: AudioTracks::All,
            }
        };
        let changing = FOLDER_CHANGE.lock().unwrap();
        let back = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir.0).unwrap();
        convert(source, &out, "mp4", Some(X264), filters);
        std::env::set_current_dir(back).unwrap();
        drop(changing);
        let (w, h, ..) = stored(&out);
        let picture = first_frame(&out, 0.1, format(w as u32, h as u32));
        lit_box(&picture, w as usize, h as usize)
    };
    let close = |got: [f64; 4], want: [f64; 4], what: &str| {
        let off = got.iter().zip(want).any(|(g, w)| (g - w).abs() > 0.02);
        assert!(
            !off,
            "{what}: drawn at {got:.3?}, square pixels give {want:.3?}"
        );
    };

    let wide = black("wide.mp4", "720x576", "64/45");
    let square = black("square.mp4", "1024x576", "1");
    let want = burn(&square, "square out.mp4", "", false);
    close(burn(&wide, "whole.mp4", "", false), want, "whole");
    close(burn(&wide, "cut.mp4", "", true), want, "cut");
    let limit = ",scale=-2:'min(ih,480)'";
    close(burn(&wide, "480.mp4", limit, false), want, "limited to 480");

    // turned, the pixels are tall instead
    let turned = dir.path("turned.mp4");
    let change = Change {
        turn: Some(90.0),
        ..Change::default()
    };
    remux(&wide, &turned, "mp4", change);
    let tall = black("tall.mp4", "576x1024", "1");
    let want_tall = burn(&tall, "tall out.mp4", "", false);
    close(
        burn(&turned, "turned out.mp4", "", false),
        want_tall,
        "turned",
    );

    // and the preview shows the same
    let still =
        Picture::from_png(&preview_frame(&wide, 0.1, &dir.path("words.ass"), 1024).unwrap());
    let luma: Vec<u8> = still.rgb.as_chunks::<3>().0.iter().map(|p| p[1]).collect();
    close(lit_box(&luma, still.width, still.height), want, "preview");
}

// ------------------------------------------------------------------- times that can't be trusted

/// A time no recording is this long, seconds.
const ABSURD: f64 = 1e7;

/// A three second clip whose packets have their times changed.
fn retimed(
    dir: &Folder,
    name: &str,
    shown_only: bool,
    retime: &dyn Fn(ffi::AVMediaType, f64) -> f64,
) -> PathBuf {
    let plain = dir.path("plain.mp4");
    if !plain.exists() {
        black(&plain, 3.0);
    }
    let out = dir.path(name);
    let change = Change {
        retime: Some(retime),
        shown_only,
        ..Change::default()
    };
    remux(&plain, &out, "matroska", change);
    out
}

const SOUND: ffi::AVMediaType = ffi::AVMediaType::AVMEDIA_TYPE_AUDIO;
const PICTURE: ffi::AVMediaType = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;

/// Seconds of sound the player would get, giving up long past the limit.
fn sound_length(path: &Path) -> f64 {
    let mut reader = AudioReader::open(path, 0.0, 8_000, 1, &Cancel::new()).unwrap();
    let (mut piece, mut all) = (vec![0.0; 8_000], 0);
    loop {
        let n = reader.read(&mut piece).unwrap();
        all += n;
        assert!(all < 8_000 * 5_000, "the silence does not end");
        if n == 0 {
            return all as f64 / 8_000.0;
        }
    }
}

/// Pictures the player would get, giving up long past the limit.
fn picture_count(path: &Path) -> usize {
    let mut reader = VideoReader::open(path, 0.0, format(16, 16), &Cancel::new()).unwrap();
    let mut frame = vec![0; reader.frame_len()];
    let mut all = 0;
    while reader.read(&mut frame).unwrap() {
        all += 1;
        assert!(all < 30 * 5_000, "the pictures do not end");
    }
    all
}

#[test]
fn a_stream_claiming_an_absurd_start_is_not_waited_for() {
    let dir = Folder::new("absurd start");
    let subs = dir.path("s.ass");
    std::fs::write(&subs, ass("NOW", "0:00:00.00", "0:00:05.00")).unwrap();
    for (name, kind) in [("sound.mkv", SOUND), ("picture.mkv", PICTURE)] {
        let odd = retimed(&dir, name, false, &|k, _| {
            if k == kind { ABSURD } else { 0.0 }
        });
        near(sound_length(&odd), 3.0, 0.2);
        near(picture_count(&odd) as f64, 90.0, 3.0);
        let speech = decode_to_mono_16k(&odd, &Cancel::new()).unwrap();
        near(speech.len() as f64 / 16_000.0, 3.0, 0.2);
        preview_frame(&odd, 0.5, &subs, 64).unwrap();

        let cuts = || Filters::Cuts {
            video: None,
            parts: vec![(0.0, Some(1.5)), (2.0, None)],
        };
        for (out, filters, length) in [("whole", whole(), 3.0), ("cut", cuts(), 2.5)] {
            let out = dir.path(&format!("{out} {name}.mp4"));
            convert(&odd, &out, "mp4", Some(X264), filters);
            near(duration(&out), length, 0.3);
        }
    }
}

#[test]
fn one_wild_timestamp_does_not_lose_what_follows() {
    let dir = Folder::new("wild");
    for (name, kind) in [("sound.mkv", SOUND), ("picture.mkv", PICTURE)] {
        let odd = retimed(&dir, name, true, &|k, at| {
            let wild = k == kind && (1.0..1.02).contains(&at);
            if wild { ABSURD } else { 0.0 }
        });
        near(sound_length(&odd), 3.0, 0.3);
        near(picture_count(&odd) as f64, 90.0, 5.0);
    }
}

/// Jumps that are each believable must not add up to more than one that isn't.
#[test]
fn many_jumps_together_stay_under_the_limit() {
    let dir = Folder::new("jumps");
    // a thousand seconds further on at every quarter second
    let jumps = |at: f64| (at / 0.25).floor() * 1_000.0;
    let sound = retimed(&dir, "sound.mkv", false, &|k, at| {
        if k == SOUND { jumps(at) } else { 0.0 }
    });
    near(sound_length(&sound), 3_003.0, 5.0);
    let picture = retimed(&dir, "picture.mkv", false, &|k, at| {
        if k == PICTURE { jumps(at) } else { 0.0 }
    });
    near(picture_count(&picture) as f64 / 30.0, 3_003.0, 5.0);
}

/// A gap within the limit is filled, but piece by piece as it is taken, never all at once.
#[test]
fn a_long_gap_is_made_only_as_it_is_taken() {
    let dir = Folder::new("long gap");
    for (name, kind) in [("sound.mkv", SOUND), ("picture.mkv", PICTURE)] {
        let late = retimed(&dir, name, false, &|k, _| {
            if k == kind { 3_000.0 } else { 0.0 }
        });
        let cancel = Cancel::new();
        let mut source = Source::open_at(&late, 0.0, &cancel, |input| {
            Ok(match kind {
                SOUND => vec![input.audio_streams()[0]],
                _ => vec![input.video_streams()[0]],
            })
        })
        .unwrap();
        source.stand_in = true;
        for _ in 0..100 {
            let Some(Event::Frame(_, frame)) = source.next().unwrap() else {
                panic!("{name} ended in the gap");
            };
            assert!(frame.nb_samples <= 4096);
            assert!(source.waiting() <= 4, "{}", source.waiting());
        }
        cancel.cancel();
        assert!(matches!(source.next(), Err(Error::Cancelled)));
    }
}

/// Seeking deep into a long recording is not a gap in it.
#[test]
fn a_still_from_past_the_first_hour_is_found() {
    let dir = Folder::new("past the hour");
    // 75 minutes, a picture every nine seconds
    let long = dir.path("long.mp4");
    let graph = "color=c=black:size=320x180:rate=1/9:duration=4500[v]";
    generate(&long, "mp4", Some(x264()), aac(), graph);
    let subs = dir.path("s.ass");
    std::fs::write(&subs, ass("LATE", "1:06:00.00", "1:08:00.00")).unwrap();
    let still = Picture::from_png(&preview_frame(&long, 4_000.0, &subs, 320).unwrap());
    assert!(still.bright() > 500, "{}", still.bright());
}

// ------------------------------------------------------------------------- pictures held still

/// A variable-rate recording of slides: a second of movement, its last picture held until `hold` seconds, and
/// then one more picture held as long again, to the end. `sound` is how long the sound goes on.
fn slides(dir: &Folder, name: &str, hold: f64, sound: Option<f64>) -> PathBuf {
    let plain = dir.path(&format!("plain {name}"));
    let mut graph = "color=c=black:size=320x180:rate=30,trim=end_frame=31[v]".to_string();
    if let Some(seconds) = sound {
        let _ = write!(graph, ";sine=sample_rate=8000:duration={seconds}[a]");
    }
    let video = x264().option("bf", 0);
    generate(&plain, "mp4", Some(video), aac(), &graph);
    let last = |at: f64| at > 0.99;
    let retime = |kind, at| {
        if kind == PICTURE && last(at) {
            hold - 1.0
        } else {
            0.0
        }
    };
    let lasting = |at| last(at).then_some(hold);
    let change = Change {
        retime: Some(&retime),
        lasting: Some(&lasting),
        ..Change::default()
    };
    let out = dir.path(name);
    remux(&plain, &out, "mp4", change);
    out
}

fn burn_words(dir: &Folder, source: &Path, name: &str) -> PathBuf {
    let out = dir.path(name);
    let filters = Filters::Direct {
        video: Some("subtitles=words.ass".into()),
        audio: AudioTracks::All,
    };
    let changing = FOLDER_CHANGE.lock().unwrap();
    let back = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir.0).unwrap();
    convert(source, &out, "mp4", Some(X264), filters);
    std::env::set_current_dir(back).unwrap();
    drop(changing);
    out
}

/// Words during the first held picture, and during the last seconds of the last.
fn late_words(dir: &Folder) -> PathBuf {
    let path = dir.path("words.ass");
    let text = ass("MIDDLE", "0:02:30.00", "0:04:10.00")
        + "Dialogue: 0,0:09:40.00,0:10:00.00,Default,,0,0,0,,END\n";
    std::fs::write(&path, text).unwrap();
    path
}

fn lit(path: &Path, at: f64) -> bool {
    let picture = first_frame(path, at, format(320, 180));
    picture[..320 * 180].iter().filter(|&&v| v > 180).count() > 200
}

#[test]
fn a_picture_held_over_sound_is_kept_to_the_end() {
    let dir = Folder::new("slides");
    let source = slides(&dir, "slides.mp4", 300.0, Some(600.0));
    let words = late_words(&dir);
    near(sound_length(&source), 600.0, 1.0);

    // a still from inside each held picture has the words of its own time
    for (at, shown) in [(100.0, false), (200.0, true), (590.0, true)] {
        let still = preview_frame(&source, at, &words, 320).unwrap();
        let bright = Picture::from_png(&still).bright();
        assert_eq!(bright > 200, shown, "at {at}: {bright}");
    }

    let out = burn_words(&dir, &source, "burned.mp4");
    near(duration(&out), 600.0, 1.0);
    near(sound_length(&out), 600.0, 1.0);
    for (at, shown) in [(100.0, false), (200.0, true), (400.0, false), (599.0, true)] {
        assert_eq!(lit(&out, at), shown, "at {at}");
    }
}

/// The same lengths with no sound behind them: the gap is kept, being under the limit, but a picture is not
/// taken at its word for how long it lasts.
#[test]
fn a_length_with_no_sound_behind_it_stays_short() {
    let dir = Folder::new("silent slides");
    late_words(&dir);
    for (name, sound) in [("silent.mp4", None), ("short.mp4", Some(2.0))] {
        let source = slides(&dir, name, 300.0, sound);
        let out = burn_words(&dir, &source, &format!("burned {name}"));
        near(duration(&out), 310.0, 1.5);
        assert!(lit(&out, 200.0), "{name}");
    }
}

/// MPEG-TS may jump in time, and such jumps are closed up. A picture held while the sound goes on is not one.
#[test]
fn a_picture_held_in_a_transport_stream_is_no_jump() {
    let dir = Folder::new("held ts");
    let slides = slides(&dir, "slides.mp4", 30.0, Some(60.0));
    let source = dir.path("slides.ts");
    remux(&slides, &source, "mpegts", Change::default());
    let out = dir.path("out.mp4");
    convert(&source, &out, "mp4", Some(X264), whole());
    // the picture that comes after half a minute is still that far in
    let pictures = picture_count(&out);
    assert!(pictures > 850, "{pictures}");
    near(sound_length(&out), 60.0, 1.0);
    // the player reads the picture alone
    let shown = frames(&source, 0.0, format(320, 180)).len();
    assert!(shown > 850, "{shown}");
}

/// Picture and sound jumping together is what such a jump looks like.
#[test]
fn a_jump_in_a_transport_stream_is_closed_up() {
    let dir = Folder::new("jumped ts");
    let plain = dir.path("plain.mp4");
    clip(&plain, 4.0);
    let source = dir.path("jumped.ts");
    let retime = |_, at| if at > 2.0 { 1_000.0 } else { 0.0 };
    let change = Change {
        retime: Some(&retime),
        ..Change::default()
    };
    remux(&plain, &source, "mpegts", change);
    let out = dir.path("out.mp4");
    convert(&source, &out, "mp4", Some(X264), whole());
    near(duration(&out), 4.0, 0.3);
    near(sound_length(&out), 4.0, 0.3);
}

/// Seeking more than an hour into a held picture still shows that picture, not the one after it.
#[test]
fn a_picture_held_for_hours_is_found_by_a_seek() {
    let dir = Folder::new("hours");
    let source = slides(&dir, "long.mp4", 3_700.0, Some(3_720.0));
    let cancel = Cancel::new();
    let mut opened = Source::open_at(&source, 3_650.0, &cancel, |input| {
        Ok(vec![input.video_streams()[0]])
    })
    .unwrap();
    let Some(Event::Frame(_, frame)) = opened.next().unwrap() else {
        panic!("no picture");
    };
    let at = ff::seconds(frame.pts, frame.time_base);
    assert!(at < -3_600.0, "{at}");
}
