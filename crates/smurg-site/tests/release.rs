//! The release scripts that this computer can run: `scripts/release-notes.sh` against the files of
//! the download list, and `scripts/windows-exe-check.sh` against small made-up Windows programs. The
//! Windows collection itself (`scripts/release-collect-windows.sh`) runs only on the Windows runner
//! of `.github/workflows/release.yml`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use smurg_site::downloads::{DOWNLOADS, Version};

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name)
}

fn run(name: &str, args: &[&Path]) -> Output {
    Command::new("bash")
        .arg(script(name))
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_notes_name_every_file_and_say_how_to_install_on_windows() {
    // The newest version of CHANGELOG.md is the one of this build.
    let version = Version::of_this_build();
    let tmp = tempfile::tempdir().unwrap();
    for d in DOWNLOADS {
        fs::write(tmp.path().join(d.release_name(version)), d.name).unwrap();
    }
    let o = run("release-notes.sh", &[Path::new(&version.to_string()), tmp.path()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let notes = text(&o.stdout);

    let sums = fs::read_to_string(tmp.path().join("SHA256SUMS")).unwrap();
    for d in DOWNLOADS.iter().filter(|d| d.name != "SHA256SUMS") {
        let name = d.release_name(version);
        assert!(sums.contains(&format!("  {name}\n")), "SHA256SUMS: {name}");
        assert!(
            notes.contains(&format!("  {name}\n")),
            "the checksums in the notes: {name}"
        );
    }
    // Windows: the app's installer, the one line, the file, and plainly that it is new, tested only by
    // automated checks and not signed.
    let zip = format!("smurg-{version}-windows-x64.zip");
    let setup = format!("smurg-desktop-{version}-windows-x64-setup.exe");
    assert!(notes.contains("\nirm https://smurg.ai/install.ps1 | iex\n"));
    for file in [&zip, &setup] {
        assert!(notes.contains(&format!(
            "[{file}](https://github.com/gclinian/smurg/releases/download/v{version}/{file})"
        )));
    }
    assert!(notes.contains("(Windows is new and tested only by automated checks)"));
    assert!(notes.contains("The Windows installer is not signed either, so SmartScreen warns"));
    assert!(!notes.contains("app has no Windows build yet"));
    // The line for macOS and Linux is still there.
    assert!(notes.contains(&format!(
        "curl -fsSL https://smurg.ai/install.sh | SMURG_VERSION={version} sh"
    )));
}

/// A Windows program of one section that imports `imports` and delay-loads `delayed`: the parts of
/// the PE format that `windows-exe-check.sh` reads, and nothing else.
struct Pe {
    machine: u16,
    characteristics: u16,
    magic: u16,
    subsystem: u16,
    imports: Vec<&'static str>,
    delayed: Vec<&'static str>,
}

impl Pe {
    /// An x86-64 console program, as `cargo build --target x86_64-pc-windows-msvc` makes one.
    fn program(imports: &[&'static str]) -> Self {
        Self {
            machine: 0x8664,
            characteristics: 0x0022,
            magic: 0x20b,
            subsystem: 3,
            imports: imports.to_vec(),
            delayed: Vec::new(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        fn put16(f: &mut [u8], at: usize, v: u16) {
            f[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        fn put32(f: &mut [u8], at: usize, v: u32) {
            f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        const PE: usize = 0x80;
        const OPT: usize = PE + 24;
        const RAW: usize = 0x200;
        const RVA: u32 = 0x1000;
        let mut f = vec![0u8; RAW];
        f[0..2].copy_from_slice(b"MZ");
        put32(&mut f, 0x3c, PE as u32);
        f[PE..PE + 4].copy_from_slice(b"PE\0\0");
        put16(&mut f, PE + 4, self.machine);
        put16(&mut f, PE + 6, 1);
        put16(&mut f, PE + 20, 240);
        put16(&mut f, PE + 22, self.characteristics);
        put16(&mut f, OPT, self.magic);
        put16(&mut f, OPT + 68, self.subsystem);
        put32(&mut f, OPT + 108, 16);

        // The section: the import descriptors (20 bytes each, then one of zeros), the delay-load
        // descriptors (32 bytes each, then one of zeros), then the names.
        let imports_size = (self.imports.len() + 1) * 20;
        let delayed_size = (self.delayed.len() + 1) * 32;
        let mut data = vec![0u8; imports_size + delayed_size];
        let name_rva = |name: &str, data: &mut Vec<u8>| {
            let rva = RVA + data.len() as u32;
            data.extend_from_slice(name.as_bytes());
            data.push(0);
            rva
        };
        for (i, dll) in self.imports.iter().enumerate() {
            let rva = name_rva(dll, &mut data);
            put32(&mut data, i * 20 + 12, rva);
        }
        for (i, dll) in self.delayed.iter().enumerate() {
            let rva = name_rva(dll, &mut data);
            put32(&mut data, imports_size + i * 32, 1);
            put32(&mut data, imports_size + i * 32 + 4, rva);
        }
        if !self.imports.is_empty() {
            put32(&mut f, OPT + 112 + 8, RVA);
            put32(&mut f, OPT + 112 + 12, imports_size as u32);
        }
        if !self.delayed.is_empty() {
            put32(&mut f, OPT + 112 + 13 * 8, RVA + imports_size as u32);
            put32(&mut f, OPT + 112 + 13 * 8 + 4, delayed_size as u32);
        }
        let section = OPT + 240;
        f[section..section + 8].copy_from_slice(b".idata\0\0");
        put32(&mut f, section + 8, data.len() as u32);
        put32(&mut f, section + 12, RVA);
        put32(&mut f, section + 16, data.len() as u32);
        put32(&mut f, section + 20, RAW as u32);
        f.extend_from_slice(&data);
        f
    }
}

/// Runs the check on `bytes` as `smurg.exe`.
fn check(bytes: &[u8]) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("smurg.exe");
    fs::write(&exe, bytes).unwrap();
    run("windows-exe-check.sh", &[&exe])
}

fn refused(bytes: &[u8], words: &str) {
    let o = check(bytes);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    assert!(
        text(&o.stderr).contains(words),
        "{words:?} not in {}",
        text(&o.stderr)
    );
}

#[test]
fn a_program_with_the_c_runtime_linked_in_passes_and_its_dlls_are_listed() {
    let mut pe = Pe::program(&["KERNEL32.dll", "WS2_32.dll", "api-ms-win-core-synch-l1-2-0.dll"]);
    pe.delayed = vec!["bcrypt.dll"];
    let o = check(&pe.bytes());
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout),
        "x86-64 console program; imports: KERNEL32.dll WS2_32.dll api-ms-win-core-synch-l1-2-0.dll bcrypt.dll\n"
    );
}

#[test]
fn a_program_that_imports_nothing_passes() {
    let o = check(&Pe::program(&[]).bytes());
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "x86-64 console program; imports: nothing\n");
}

#[test]
fn a_program_that_needs_a_c_runtime_of_its_own_is_refused() {
    for dll in [
        "VCRUNTIME140.dll",
        "vcruntime140_1.dll",
        "MSVCP140.dll",
        "api-ms-win-crt-runtime-l1-1-0.dll",
        "ucrtbase.dll",
        "msvcrt.dll",
        "libgcc_s_seh-1.dll",
        "libwinpthread-1.dll",
    ] {
        refused(
            &Pe::program(&["KERNEL32.dll", dll]).bytes(),
            &format!("it needs {dll}: the C runtime is not linked in"),
        );
    }
    // Delay-loaded counts as well.
    let mut pe = Pe::program(&["KERNEL32.dll"]);
    pe.delayed = vec!["VCRUNTIME140.dll"];
    refused(&pe.bytes(), "it needs VCRUNTIME140.dll");
}

#[test]
fn only_a_64_bit_x86_console_program_passes() {
    let base = || Pe::program(&["KERNEL32.dll"]);
    refused(
        &Pe {
            machine: 0xaa64,
            ..base()
        }
        .bytes(),
        "it is not for x86-64 (machine 0xaa64)",
    );
    refused(
        &Pe {
            machine: 0x014c,
            magic: 0x10b,
            ..base()
        }
        .bytes(),
        "it is not for x86-64",
    );
    refused(
        &Pe {
            magic: 0x10b,
            ..base()
        }
        .bytes(),
        "it is not PE32+",
    );
    refused(
        &Pe {
            characteristics: 0x2022,
            ..base()
        }
        .bytes(),
        "it is a DLL",
    );
    refused(
        &Pe {
            characteristics: 0x0020,
            ..base()
        }
        .bytes(),
        "not marked as an executable image",
    );
    refused(
        &Pe {
            subsystem: 2,
            ..base()
        }
        .bytes(),
        "it is not a console program (subsystem 2)",
    );
}

/// Runs the check of the desktop app (`--gui`) on `bytes` as `smurg-desktop.exe`.
fn check_gui(bytes: &[u8]) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("smurg-desktop.exe");
    fs::write(&exe, bytes).unwrap();
    run("windows-exe-check.sh", &[Path::new("--gui"), &exe])
}

#[test]
fn the_app_is_a_program_with_a_window_that_may_use_the_ucrt_of_windows() {
    let app = |imports: &[&'static str]| Pe {
        subsystem: 2,
        ..Pe::program(imports)
    };
    let o = check_gui(
        &app(&[
            "KERNEL32.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "ucrtbase.dll",
        ])
        .bytes(),
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout),
        "x86-64 program with a window; imports: KERNEL32.dll api-ms-win-crt-runtime-l1-1-0.dll ucrtbase.dll\n"
    );
    // The Visual C++ runtime is not part of Windows: refused.
    let o = check_gui(&app(&["KERNEL32.dll", "VCRUNTIME140.dll"]).bytes());
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("it needs VCRUNTIME140.dll"),
        "{}",
        text(&o.stderr)
    );
    // A console program is not the app.
    let o = check_gui(&Pe::program(&["KERNEL32.dll"]).bytes());
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("it is not a program with a window (subsystem 3, not 2)"),
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn what_is_not_a_whole_windows_program_is_refused() {
    refused(b"#!/bin/sh\necho smurg 0.9.1\n", "no MZ header");
    let mut no_pe = Pe::program(&["KERNEL32.dll"]).bytes();
    no_pe[0x80] = b'X';
    refused(&no_pe, "no PE header");
    let whole = Pe::program(&["KERNEL32.dll"]).bytes();
    refused(&whole[..0x150], "it is cut short or damaged");
    refused(b"M", "it is cut short or damaged");

    let tmp = tempfile::tempdir().unwrap();
    let o = run("windows-exe-check.sh", &[&tmp.path().join("none.exe")]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn the_windows_files_are_collected_only_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let o = run(
        "release-collect-windows.sh",
        &[Path::new("9.9.9"), &tmp.path().join("out")],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("the Windows files are made on Windows (Git Bash)"));
    assert!(!tmp.path().join("out").exists());
    let o = run("release-collect-windows.sh", &[Path::new("9.9.9")]);
    assert_eq!(o.status.code(), Some(2));
}
