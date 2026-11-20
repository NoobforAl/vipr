//! Which build of a worker program to run, and which to fall back to.
//!
//! `asr-worker` and `llm-worker` are built once per GPU backend, because whisper.cpp and llama.cpp choose theirs when
//! they are compiled. The builds sit side by side, each in its own folder with the libraries it needs:
//!
//! ```text
//! workers/cuda/asr-worker.exe    (+ cublas64_13.dll ...)
//! workers/vulkan/asr-worker.exe
//! workers/cpu/asr-worker.exe
//! ```
//!
//! [`candidates`] lists them best first for this computer, and the pipeline tries them in turn: when the first cannot
//! run (a library is missing, the driver is too old, the card is out of memory) the next one takes over, and the CPU
//! build, which runs anywhere, is the last. A plain `asr-worker.exe` next to the app, as `cargo build` makes it, has no
//! known backend: it is tried after the GPU builds and before the CPU one.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) use gpu_detect::Backend;

use crate::i18n::tr;

/// One build of a worker program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub exe: PathBuf,
    /// `None` for a plain executable whose backend is not known.
    pub backend: Option<Backend>,
}

impl Candidate {
    /// For a message: "CUDA", "Vulkan", "CPU".
    pub fn label(&self) -> String {
        match self.backend {
            Some(b) => label(b).to_string(),
            None => tr!("the standard engine").to_string(),
        }
    }
}

pub(crate) fn label(backend: Backend) -> &'static str {
    match backend {
        Backend::Cuda => "CUDA",
        Backend::Vulkan => "Vulkan",
        Backend::Metal => "Metal",
        Backend::Cpu => "CPU",
    }
}

/// What this computer's hardware detection recommends, once it has finished.
static PREFERRED: Mutex<Option<Backend>> = Mutex::new(None);

/// Builds that could not run this session. They are tried last from then on, so the next job does not repeat the
/// failure.
static FAILED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Called when hardware detection has finished.
pub(crate) fn set_preferred(backend: Backend) {
    if let Ok(mut p) = PREFERRED.lock() {
        *p = Some(backend);
    }
}

fn preferred() -> Option<Backend> {
    PREFERRED.lock().ok().and_then(|p| *p)
}

/// This build could not run: try it last from now on.
pub(crate) fn mark_failed(exe: &Path) {
    if let Ok(mut f) = FAILED.lock()
        && !f.iter().any(|p| p == exe)
    {
        f.push(exe.to_path_buf());
    }
}

/// This build ran: it is good again, whatever happened before.
pub(crate) fn mark_worked(exe: &Path) {
    if let Ok(mut f) = FAILED.lock() {
        f.retain(|p| p != exe);
    }
}

fn failed() -> HashSet<PathBuf> {
    FAILED
        .lock()
        .map(|f| f.iter().cloned().collect())
        .unwrap_or_default()
}

/// The backends to try, best first, and the CPU, which runs anywhere, last. A computer with no usable graphics card
/// goes straight to the CPU, and one whose graphics card only does Vulkan does not try CUDA.
pub(crate) fn order(preferred: Option<Backend>) -> Vec<Backend> {
    match preferred {
        Some(Backend::Cpu) => vec![Backend::Cpu],
        Some(Backend::Cuda) => vec![Backend::Cuda, Backend::Vulkan, Backend::Cpu],
        Some(Backend::Vulkan) => vec![Backend::Vulkan, Backend::Cpu],
        Some(Backend::Metal) => vec![Backend::Metal, Backend::Cpu],
        None => vec![Backend::Cuda, Backend::Vulkan, Backend::Metal, Backend::Cpu],
    }
}

fn file_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// The builds of `name` found under `root`, best first.
fn builds_in(root: &Path, name: &str, order: &[Backend]) -> Vec<Candidate> {
    let file = file_name(name);
    let mut found = Vec::new();
    for &backend in order {
        let exe = root.join("workers").join(backend.as_str()).join(&file);
        if exe.is_file() {
            found.push(Candidate {
                exe,
                backend: Some(backend),
            });
        }
    }
    // a plain executable, as `cargo build` makes it (and as older installs have it): it may be a GPU build, so it
    // comes before the CPU one, which must stay the last resort. With the CPU alone to try, it comes after.
    let at = match order {
        [_, _, ..] => found
            .iter()
            .position(|c| c.backend == Some(Backend::Cpu))
            .unwrap_or(found.len()),
        _ => found.len(),
    };
    let plain = [root.join(&file), root.join("workers").join(&file)]
        .into_iter()
        .filter(|exe| exe.is_file())
        .map(|exe| Candidate { exe, backend: None });
    found.splice(at..at, plain);
    found
}

/// The builds of `name` in the nearest folder that has any, starting at `start` and going up: next to the app, then in
/// a build folder (development). Builds that failed earlier in this session come last.
fn candidates_from(
    start: &Path,
    name: &str,
    order: &[Backend],
    failed: &HashSet<PathBuf>,
) -> Vec<Candidate> {
    for dir in start.ancestors() {
        for rel in ["", "release", "target/release"] {
            let root = if rel.is_empty() {
                dir.to_path_buf()
            } else {
                dir.join(rel)
            };
            let mut found = builds_in(&root, name, order);
            if !found.is_empty() {
                // stable: the order stays as it was within each group
                found.sort_by_key(|c| failed.contains(&c.exe));
                return found;
            }
        }
    }
    Vec::new()
}

/// The builds of the worker `name` (`asr-worker`) that exist, in the order to try them.
pub(crate) fn candidates(name: &str) -> Vec<Candidate> {
    let Some(start) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    else {
        return Vec::new();
    };
    candidates_from(&start, name, &order(preferred()), &failed())
}

/// `exe` first, then the other builds of the same worker, in the order to try them. Just `exe` when it is not one of
/// the known builds (a worker started from somewhere else) or the worker has only one build.
pub(crate) fn chain_from(exe: &Path) -> Vec<Candidate> {
    let name = exe
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    chain_among(exe, candidates(&name))
}

fn chain_among(exe: &Path, all: Vec<Candidate>) -> Vec<Candidate> {
    let Some(first) = all.iter().find(|c| c.exe == exe).cloned() else {
        return vec![Candidate {
            exe: exe.to_path_buf(),
            backend: None,
        }];
    };
    let mut chain = vec![first];
    chain.extend(all.into_iter().filter(|c| c.exe != exe));
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_ends_on_the_processor_and_skips_what_cannot_work() {
        use Backend::*;
        assert_eq!(order(Some(Cuda)), [Cuda, Vulkan, Cpu]);
        assert_eq!(order(Some(Vulkan)), [Vulkan, Cpu]);
        assert_eq!(order(Some(Metal)), [Metal, Cpu]);
        assert_eq!(order(Some(Cpu)), [Cpu]);
        assert_eq!(order(None), [Cuda, Vulkan, Metal, Cpu]);
    }

    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("vipr-backends-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tree(dir)
        }

        fn put(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            p
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn exe(name: &str) -> String {
        file_name(name)
    }

    #[test]
    fn builds_are_listed_in_the_order_given_and_a_plain_one_comes_before_the_cpu_build() {
        let t = Tree::new("order");
        let f = exe("asr-worker");
        let cpu = t.put(&format!("workers/cpu/{f}"));
        let cuda = t.put(&format!("workers/cuda/{f}"));
        let plain = t.put(&f);
        let got = candidates_from(
            &t.0,
            "asr-worker",
            &order(Some(Backend::Cuda)),
            &HashSet::new(),
        );
        let paths: Vec<_> = got.iter().map(|c| c.exe.clone()).collect();
        assert_eq!(paths, [cuda, plain.clone(), cpu.clone()]);
        assert_eq!(got[0].backend, Some(Backend::Cuda));
        assert_eq!(got[1].backend, None);
        // with only the CPU to try, the plain one is no use before it
        let only = candidates_from(
            &t.0,
            "asr-worker",
            &order(Some(Backend::Cpu)),
            &HashSet::new(),
        );
        let paths: Vec<_> = only.iter().map(|c| c.exe.clone()).collect();
        assert_eq!(paths, [cpu, plain]);
    }

    #[test]
    fn a_build_that_failed_goes_to_the_end() {
        let t = Tree::new("failed");
        let f = exe("asr-worker");
        let cuda = t.put(&format!("workers/cuda/{f}"));
        let vulkan = t.put(&format!("workers/vulkan/{f}"));
        let cpu = t.put(&format!("workers/cpu/{f}"));
        let failed = HashSet::from([cuda.clone()]);
        let got = candidates_from(&t.0, "asr-worker", &order(Some(Backend::Cuda)), &failed);
        let paths: Vec<_> = got.iter().map(|c| c.exe.clone()).collect();
        assert_eq!(paths, [vulkan, cpu, cuda]);
    }

    #[test]
    fn the_nearest_folder_with_builds_wins_and_a_build_folder_is_found_from_a_debug_run() {
        let t = Tree::new("near");
        let f = exe("llm-worker");
        let release = t.put(&format!("target/release/workers/cpu/{f}"));
        let start = t.0.join("target").join("debug");
        std::fs::create_dir_all(&start).unwrap();
        let got = candidates_from(&start, "llm-worker", &order(None), &HashSet::new());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].exe, release);
        assert!(candidates_from(&t.0, "asr-worker", &order(None), &HashSet::new()).is_empty());
    }

    #[test]
    fn the_chain_starts_with_the_build_asked_for_and_keeps_the_rest_in_order() {
        let c = |p: &str, b| Candidate {
            exe: PathBuf::from(p),
            backend: b,
        };
        let all = vec![
            c("a", Some(Backend::Cuda)),
            c("b", Some(Backend::Vulkan)),
            c("c", Some(Backend::Cpu)),
        ];
        let chain = chain_among(Path::new("b"), all.clone());
        let paths: Vec<_> = chain.iter().map(|c| c.exe.to_str().unwrap()).collect();
        assert_eq!(paths, ["b", "a", "c"]);
        // an unknown program has no fallbacks
        assert_eq!(chain_among(Path::new("z"), all).len(), 1);
    }

    #[test]
    fn failures_are_remembered_and_forgotten() {
        let p = PathBuf::from("remember-me/asr-worker.exe");
        mark_failed(&p);
        mark_failed(&p);
        assert!(failed().contains(&p));
        mark_worked(&p);
        assert!(!failed().contains(&p));
    }

    #[test]
    fn labels_name_the_backends() {
        assert_eq!(label(Backend::Cuda), "CUDA");
        assert_eq!(label(Backend::Cpu), "CPU");
    }
}
