//! Which DLLs a program needs that Windows cannot find.
//!
//! A program that cannot load a DLL ends at once with `0xC0000135`, naming nothing. The names are in the program
//! itself: its import table lists every DLL it loads at start. [`missing`] reads that table (headers only, so a
//! 500 MB library costs a few reads), looks each name up where Windows would, and follows the libraries it finds
//! outside the system folders, because `cublas64_13.dll` can be there while the `cublasLt64_13.dll` it needs is not.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Up to `len` bytes at `at`; fewer at the end of the file.
fn read_at(file: &mut (impl Read + Seek), at: u64, len: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut buf = vec![0u8; len];
    let mut got = 0;
    while got < len {
        match file.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => return None,
        }
    }
    buf.truncate(got);
    Some(buf)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The DLLs a PE file (a program or a library) loads when it starts, by the name written in it. `None` when it is
/// not a PE file or its headers do not add up.
pub(crate) fn imports(file: &mut (impl Read + Seek)) -> Option<Vec<String>> {
    let dos = read_at(file, 0, 64)?;
    if dos.get(..2)? != b"MZ" {
        return None;
    }
    let pe_at = u64::from(u32_at(&dos, 0x3C)?);
    // "PE\0\0", the file header (20 bytes), the optional header and the section table
    let hdr = read_at(file, pe_at, 8192)?;
    if hdr.get(..4)? != b"PE\0\0" {
        return None;
    }
    let sections = usize::from(u16_at(&hdr, 6)?);
    let optional_size = usize::from(u16_at(&hdr, 20)?);
    let optional = 24;
    // the data directories follow the fixed fields, which are longer in the 64-bit format; the import table is #1
    let directories = match u16_at(&hdr, optional)? {
        0x10B => optional + 96,
        0x20B => optional + 112,
        _ => return None,
    };
    let import_rva = u32_at(&hdr, directories + 8)?;
    if import_rva == 0 {
        return Some(Vec::new());
    }
    let table = optional + optional_size;
    let to_offset = |rva: u32| -> Option<u64> {
        (0..sections).find_map(|i| {
            let at = table + i * 40;
            let (size, va) = (u32_at(&hdr, at + 8)?, u32_at(&hdr, at + 12)?);
            let (raw_size, raw) = (u32_at(&hdr, at + 16)?, u32_at(&hdr, at + 20)?);
            let end = va.checked_add(size.max(raw_size))?;
            (va..end)
                .contains(&rva)
                .then(|| u64::from(raw) + u64::from(rva - va))
        })
    };
    let first = to_offset(import_rva)?;
    let mut names = Vec::new();
    // one 20-byte descriptor per DLL, ended by an empty one; the name's address is the fourth field
    for i in 0..1024u64 {
        let d = read_at(file, first + i * 20, 20)?;
        let name_rva = u32_at(&d, 12)?;
        if name_rva == 0 {
            break;
        }
        let raw = read_at(file, to_offset(name_rva)?, 256)?;
        let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        names.push(String::from_utf8_lossy(&raw[..len]).into_owned());
    }
    Some(names)
}

/// Names Windows resolves by itself (API sets), which are no files at all.
fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("api-ms-") || name.starts_with("ext-ms-")
}

/// The DLLs `exe` needs, directly or through a library found outside `system`, that are in none of `dirs`
/// (searched in order, like Windows does: the program's own folder, the system folders, then `PATH`).
fn missing_in(exe: &Path, system: &[PathBuf], dirs: &[PathBuf]) -> Vec<String> {
    let find =
        |name: &str| -> Option<PathBuf> { dirs.iter().map(|d| d.join(name)).find(|p| p.is_file()) };
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from([exe.to_path_buf()]);
    let mut missing = Vec::new();
    let mut looked_at = 0;
    while let Some(path) = queue.pop_front() {
        looked_at += 1;
        if looked_at > 24 {
            break;
        }
        let Some(names) = File::open(&path).ok().and_then(|mut f| imports(&mut f)) else {
            continue;
        };
        for name in names {
            if is_virtual(&name) || !seen.insert(name.to_lowercase()) {
                continue;
            }
            match find(&name) {
                None => missing.push(name),
                Some(found) => {
                    // what the system ships is whole; what an app or a toolkit ships may lack its own needs
                    if !system.iter().any(|s| found.starts_with(s)) {
                        queue.push_back(found);
                    }
                }
            }
        }
    }
    missing
}

/// The DLLs `exe` needs that Windows cannot find. Empty when all are there, when `exe` cannot be read, and on
/// systems without DLLs.
#[cfg(windows)]
pub(crate) fn missing(exe: &Path) -> Vec<String> {
    let root =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()));
    let system = vec![root.join("System32"), root];
    let mut dirs: Vec<PathBuf> = exe.parent().map(Path::to_path_buf).into_iter().collect();
    dirs.extend(system.iter().cloned());
    dirs.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    missing_in(exe, &system, &dirs)
}

#[cfg(not(windows))]
pub(crate) fn missing(_: &Path) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal 64-bit PE file whose import table lists `names`.
    fn fake_pe(names: &[&str]) -> Vec<u8> {
        let (va, raw) = (0x1000u32, 0x200u32);
        let mut section = vec![0u8; (names.len() + 1) * 20];
        for (i, name) in names.iter().enumerate() {
            let rva = va + section.len() as u32;
            section[i * 20 + 12..i * 20 + 16].copy_from_slice(&rva.to_le_bytes());
            section.extend_from_slice(name.as_bytes());
            section.push(0);
        }
        let mut f = vec![0u8; raw as usize];
        f[..2].copy_from_slice(b"MZ");
        f[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        f[0x40..0x44].copy_from_slice(b"PE\0\0");
        f[0x46..0x48].copy_from_slice(&1u16.to_le_bytes()); // one section
        f[0x54..0x56].copy_from_slice(&240u16.to_le_bytes()); // optional header size
        let optional = 0x58;
        f[optional..optional + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        // import directory: its address and size
        f[optional + 120..optional + 124].copy_from_slice(&va.to_le_bytes());
        f[optional + 124..optional + 128].copy_from_slice(&(section.len() as u32).to_le_bytes());
        let at = optional + 240; // the section table
        f[at + 8..at + 12].copy_from_slice(&(section.len() as u32).to_le_bytes());
        f[at + 12..at + 16].copy_from_slice(&va.to_le_bytes());
        f[at + 16..at + 20].copy_from_slice(&(section.len() as u32).to_le_bytes());
        f[at + 20..at + 24].copy_from_slice(&raw.to_le_bytes());
        f.extend(section);
        f
    }

    #[test]
    fn the_import_table_is_read() {
        let pe = fake_pe(&["KERNEL32.dll", "cublas64_13.dll"]);
        assert_eq!(
            imports(&mut Cursor::new(pe)).unwrap(),
            ["KERNEL32.dll", "cublas64_13.dll"]
        );
        assert_eq!(imports(&mut Cursor::new(fake_pe(&[]))).unwrap().len(), 0);
    }

    #[test]
    fn what_is_not_a_pe_file_is_none() {
        assert!(imports(&mut Cursor::new(b"hello".to_vec())).is_none());
        assert!(imports(&mut Cursor::new(vec![b'M', b'Z', 0, 0])).is_none());
        let mut cut = fake_pe(&["a.dll"]);
        cut.truncate(0x100);
        assert!(imports(&mut Cursor::new(cut)).is_none());
    }

    #[test]
    fn missing_dlls_are_found_directly_and_through_libraries_that_were_found() {
        let base = std::env::temp_dir().join(format!("vipr-dll-{}", std::process::id()));
        let (app, sys) = (base.join("app"), base.join("sys"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::write(
            app.join("prog.exe"),
            fake_pe(&[
                "KERNEL32.dll",
                "api-ms-win-crt-runtime-l1-1-0.dll",
                "helper.dll",
                "cublas64_13.dll",
            ]),
        )
        .unwrap();
        std::fs::write(sys.join("KERNEL32.dll"), b"system").unwrap();
        // found next to the program, but it needs one that is nowhere
        std::fs::write(
            app.join("helper.dll"),
            fake_pe(&["deep.dll", "KERNEL32.dll"]),
        )
        .unwrap();
        let dirs = [app.clone(), sys.clone()];
        let found = missing_in(&app.join("prog.exe"), &[sys], &dirs);
        assert_eq!(found, ["cublas64_13.dll", "deep.dll"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn a_real_program_is_read() {
        let exe = std::env::current_exe().unwrap();
        let names = imports(&mut File::open(&exe).unwrap()).unwrap();
        assert!(names.iter().any(|n| n.eq_ignore_ascii_case("KERNEL32.dll")));
        // this very test program starts, so nothing it needs is missing
        assert!(missing(&exe).is_empty());
    }
}
