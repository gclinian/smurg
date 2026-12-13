//! The files of a smurg release and the site's addresses for them.
//!
//! A release on GitHub carries fourteen files whose names hold the version
//! (`smurg-desktop-0.8.2-darwin-arm64.dmg`). The site has an address for each one without it
//! (`/download/smurg-desktop-darwin-arm64.dmg`), and the site's Worker answers that address with a
//! redirect to the file of the newest release. This module is the one list of those files: the
//! pages are checked against it and the Worker answers from it, so the two cannot disagree.
//!
//! The home page links every file of the list except the ones marked as not on the pages: the
//! command for Windows (from 0.9.1 on) has its address and its redirect, and the pages give the
//! PowerShell line that installs it instead. The desktop app for Windows (from 0.9.2 on) is on the
//! pages.

use std::fmt;

/// The repository whose releases hold the files.
pub const REPOSITORY: &str = "https://github.com/gclinian/smurg";

/// The address that GitHub redirects to the newest release that is not a pre-release.
pub const LATEST_RELEASE: &str = "https://github.com/gclinian/smurg/releases/latest";

/// The path under which the site answers downloads.
pub const DOWNLOAD_PREFIX: &str = "/download/";

/// The first version whose release files have the names below. Older releases named them
/// differently, so a "newest release" below this is never used.
pub const FIRST_VERSION: Version = Version {
    major: 0,
    minor: 8,
    patch: 0,
};

/// A released version `X.Y.Z`. Pre-releases are not versions here: GitHub's "latest" never names
/// one, and the site never offers one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    /// X
    pub major: u32,
    /// Y
    pub minor: u32,
    /// Z
    pub patch: u32,
}

impl Version {
    /// Parses exactly `X.Y.Z`: three numbers of at most six digits, no sign, no leading zero, and
    /// nothing before or after.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let version = Self {
            major: number(parts.next()?)?,
            minor: number(parts.next()?)?,
            patch: number(parts.next()?)?,
        };
        parts.next().is_none().then_some(version)
    }

    /// The version this crate was built as: the version of the workspace, which is the version
    /// of the release the site was deployed from.
    pub fn of_this_build() -> Self {
        // The workspace version is checked by scripts/release-check.sh; a test below holds that it parses.
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(FIRST_VERSION)
    }
}

fn number(text: &str) -> Option<u32> {
    let plain = !text.is_empty()
        && text.len() <= 6
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if plain { text.parse().ok() } else { None }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// What a release file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The desktop app, which carries the `smurg` command.
    Desktop,
    /// Only the `smurg` command.
    Command,
    /// A text of the release (the checksums, the third-party notices).
    Text,
}

/// One file of a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Download {
    /// The name on the site, after [`DOWNLOAD_PREFIX`]: the file's name without the version.
    pub name: &'static str,
    /// What it is.
    pub kind: Kind,
    /// `darwin`, `linux` or `windows`; empty for a text.
    pub os: &'static str,
    /// `arm64` or `x64`; empty for a text.
    pub arch: &'static str,
    /// The part of the release file's name before the version (with its hyphen), or the whole
    /// name of a file that has no version in it.
    stem: &'static str,
    /// The part after the version (with its hyphen); empty for a file without a version.
    rest: &'static str,
    /// Whether the home page must link it. The site's build refuses a home page that misses a
    /// file that is on the pages.
    pub on_pages: bool,
}

const fn file(kind: Kind, name: &'static str, stem: &'static str, rest: &'static str) -> Download {
    let (os, arch) = match rest.as_bytes() {
        [b'-', b'd', b'a', b'r', b'w', b'i', b'n', b'-', b'a', ..] => ("darwin", "arm64"),
        [b'-', b'd', b'a', b'r', b'w', b'i', b'n', ..] => ("darwin", "x64"),
        [b'-', b'l', b'i', b'n', b'u', b'x', b'-', b'a', ..] => ("linux", "arm64"),
        [b'-', b'l', b'i', b'n', b'u', b'x', ..] => ("linux", "x64"),
        [b'-', b'w', b'i', b'n', b'd', b'o', b'w', b's', ..] => ("windows", "x64"),
        _ => ("", ""),
    };
    Download {
        name,
        kind,
        os,
        arch,
        stem,
        rest,
        on_pages: true,
    }
}

/// A file that has its address and its redirect but that no page has to link.
const fn not_on_pages(mut download: Download) -> Download {
    download.on_pages = false;
    download
}

/// Every file of a release, in the order the download list shows them.
pub const DOWNLOADS: [Download; 14] = [
    file(
        Kind::Desktop,
        "smurg-desktop-darwin-arm64.dmg",
        "smurg-desktop-",
        "-darwin-arm64.dmg",
    ),
    file(
        Kind::Desktop,
        "smurg-desktop-darwin-x64.dmg",
        "smurg-desktop-",
        "-darwin-x64.dmg",
    ),
    file(
        Kind::Desktop,
        "smurg-desktop-linux-x64.deb",
        "smurg-desktop-",
        "-linux-x64.deb",
    ),
    file(
        Kind::Desktop,
        "smurg-desktop-linux-x64.AppImage",
        "smurg-desktop-",
        "-linux-x64.AppImage",
    ),
    file(
        Kind::Desktop,
        "smurg-desktop-linux-arm64.deb",
        "smurg-desktop-",
        "-linux-arm64.deb",
    ),
    file(
        Kind::Desktop,
        "smurg-desktop-linux-arm64.AppImage",
        "smurg-desktop-",
        "-linux-arm64.AppImage",
    ),
    // From 0.9.2 on: the installer (NSIS) of the desktop app for Windows.
    file(
        Kind::Desktop,
        "smurg-desktop-windows-x64-setup.exe",
        "smurg-desktop-",
        "-windows-x64-setup.exe",
    ),
    file(
        Kind::Command,
        "smurg-darwin-arm64.tar.gz",
        "smurg-",
        "-darwin-arm64.tar.gz",
    ),
    file(
        Kind::Command,
        "smurg-darwin-x64.tar.gz",
        "smurg-",
        "-darwin-x64.tar.gz",
    ),
    file(
        Kind::Command,
        "smurg-linux-x64.tar.gz",
        "smurg-",
        "-linux-x64.tar.gz",
    ),
    file(
        Kind::Command,
        "smurg-linux-arm64.tar.gz",
        "smurg-",
        "-linux-arm64.tar.gz",
    ),
    // From 0.9.1 on. `irm https://smurg.ai/install.ps1 | iex` installs it; the pages show that line.
    not_on_pages(file(
        Kind::Command,
        "smurg-windows-x64.zip",
        "smurg-",
        "-windows-x64.zip",
    )),
    file(Kind::Text, "SHA256SUMS", "SHA256SUMS", ""),
    file(
        Kind::Text,
        "THIRD-PARTY-NOTICES.txt",
        "THIRD-PARTY-NOTICES.txt",
        "",
    ),
];

impl Download {
    /// The file with this name on the site (the part of the path after [`DOWNLOAD_PREFIX`]).
    /// Names are matched exactly, letter case included.
    pub fn named(name: &str) -> Option<&'static Download> {
        DOWNLOADS.iter().find(|d| d.name == name)
    }

    /// The path of this file on the site.
    pub fn path(&self) -> String {
        format!("{DOWNLOAD_PREFIX}{}", self.name)
    }

    /// The file's name in the release of `version`.
    pub fn release_name(&self, version: Version) -> String {
        if self.rest.is_empty() {
            self.stem.to_owned()
        } else {
            format!("{}{version}{}", self.stem, self.rest)
        }
    }

    /// The address of this file in the release of `version`.
    pub fn release_url(&self, version: Version) -> String {
        format!(
            "{REPOSITORY}/releases/download/v{version}/{}",
            self.release_name(version)
        )
    }
}

/// The version that the `Location` of GitHub's answer for [`LATEST_RELEASE`] names: exactly
/// `https://github.com/gclinian/smurg/releases/tag/vX.Y.Z` with a version from [`FIRST_VERSION`] on.
/// Anything else (another host, another repository, a pre-release tag, more path, a query) is `None`,
/// and the caller then answers with the version it was built as.
pub fn version_of_latest(location: &str) -> Option<Version> {
    let tag = location
        .strip_prefix(REPOSITORY)?
        .strip_prefix("/releases/tag/v")?;
    Version::parse(tag).filter(|v| *v >= FIRST_VERSION)
}

/// Where a request for `path` goes when the newest release is `version`: the release file for a
/// path `/download/<name>` of the list, `None` for every other path.
pub fn redirect_for(path: &str, version: Version) -> Option<String> {
    Download::named(path.strip_prefix(DOWNLOAD_PREFIX)?).map(|d| d.release_url(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: Version = Version {
        major: 0,
        minor: 8,
        patch: 2,
    };

    #[test]
    fn the_list_is_the_twelve_files_of_the_0_8_2_release_and_the_two_for_windows() {
        // The names GitHub lists for v0.8.2 (gh release view v0.8.2 --json assets), the zip that
        // release.yml adds from 0.9.1 on, and the app's installer from 0.9.2 on.
        let mut released = [
            "SHA256SUMS",
            "smurg-0.8.2-darwin-arm64.tar.gz",
            "smurg-0.8.2-darwin-x64.tar.gz",
            "smurg-0.8.2-linux-arm64.tar.gz",
            "smurg-0.8.2-linux-x64.tar.gz",
            "smurg-desktop-0.8.2-darwin-arm64.dmg",
            "smurg-desktop-0.8.2-darwin-x64.dmg",
            "smurg-desktop-0.8.2-linux-arm64.AppImage",
            "smurg-desktop-0.8.2-linux-arm64.deb",
            "smurg-desktop-0.8.2-linux-x64.AppImage",
            "smurg-desktop-0.8.2-linux-x64.deb",
            "THIRD-PARTY-NOTICES.txt",
            "smurg-0.8.2-windows-x64.zip",
            "smurg-desktop-0.8.2-windows-x64-setup.exe",
        ]
        .map(str::to_owned);
        let mut ours = DOWNLOADS.map(|d| d.release_name(V));
        released.sort();
        ours.sort();
        assert_eq!(ours, released);
    }

    #[test]
    fn a_site_name_is_the_release_name_without_the_version() {
        for d in DOWNLOADS {
            assert_eq!(d.name, d.release_name(V).replace("-0.8.2", ""), "{}", d.name);
            assert_eq!(Download::named(d.name), Some(&d));
        }
        let mut names = DOWNLOADS.map(|d| d.name);
        names.sort_unstable();
        assert!(names.windows(2).all(|w| w[0] != w[1]), "two files share a name");
    }

    #[test]
    fn each_file_knows_its_system() {
        let of = |name: &str| Download::named(name).map(|d| (d.os, d.arch));
        assert_eq!(of("smurg-desktop-darwin-arm64.dmg"), Some(("darwin", "arm64")));
        assert_eq!(of("smurg-desktop-darwin-x64.dmg"), Some(("darwin", "x64")));
        assert_eq!(of("smurg-desktop-linux-arm64.AppImage"), Some(("linux", "arm64")));
        assert_eq!(of("smurg-linux-x64.tar.gz"), Some(("linux", "x64")));
        assert_eq!(of("smurg-windows-x64.zip"), Some(("windows", "x64")));
        assert_eq!(
            of("smurg-desktop-windows-x64-setup.exe"),
            Some(("windows", "x64"))
        );
        assert_eq!(of("SHA256SUMS"), Some(("", "")));
        for d in DOWNLOADS {
            assert_eq!(d.kind == Kind::Text, d.os.is_empty(), "{}", d.name);
        }
    }

    #[test]
    fn only_the_command_for_windows_is_off_the_pages() {
        let off: Vec<_> = DOWNLOADS.iter().filter(|d| !d.on_pages).map(|d| d.name).collect();
        assert_eq!(off, ["smurg-windows-x64.zip"]);
        assert_eq!(
            Download::named("smurg-windows-x64.zip").map(|d| d.kind),
            Some(Kind::Command)
        );
    }

    #[test]
    fn a_download_path_redirects_to_the_file_of_that_release() {
        assert_eq!(
            redirect_for("/download/smurg-desktop-darwin-arm64.dmg", V).as_deref(),
            Some(
                "https://github.com/gclinian/smurg/releases/download/v0.8.2/smurg-desktop-0.8.2-darwin-arm64.dmg"
            )
        );
        assert_eq!(
            redirect_for(
                "/download/SHA256SUMS",
                Version {
                    major: 1,
                    minor: 20,
                    patch: 3
                }
            )
            .as_deref(),
            Some("https://github.com/gclinian/smurg/releases/download/v1.20.3/SHA256SUMS")
        );
        assert_eq!(
            redirect_for(
                "/download/smurg-windows-x64.zip",
                Version {
                    major: 0,
                    minor: 9,
                    patch: 1
                }
            )
            .as_deref(),
            Some("https://github.com/gclinian/smurg/releases/download/v0.9.1/smurg-0.9.1-windows-x64.zip")
        );
        assert_eq!(
            redirect_for(
                "/download/smurg-desktop-windows-x64-setup.exe",
                Version {
                    major: 0,
                    minor: 9,
                    patch: 2
                }
            )
            .as_deref(),
            Some(
                "https://github.com/gclinian/smurg/releases/download/v0.9.2/smurg-desktop-0.9.2-windows-x64-setup.exe"
            )
        );
    }

    #[test]
    fn every_other_path_has_no_redirect() {
        for path in [
            "/download/",
            "/download",
            "/download/smurg-desktop-darwin-arm64.DMG",
            "/download/smurg-desktop-0.8.2-darwin-arm64.dmg",
            "/download/smurg-desktop-darwin-arm64.dmg/",
            "/download/../download/SHA256SUMS",
            "/download/%53HA256SUMS",
            "/download//SHA256SUMS",
            "/downloads/SHA256SUMS",
            "/SHA256SUMS",
            "",
        ] {
            assert_eq!(redirect_for(path, V), None, "{path:?}");
        }
    }

    #[test]
    fn a_version_is_three_plain_numbers() {
        assert_eq!(Version::parse("0.8.2"), Some(V));
        assert_eq!(
            Version::parse("10.0.123456"),
            Some(Version {
                major: 10,
                minor: 0,
                patch: 123_456
            })
        );
        for bad in [
            "",
            "0.8",
            "0.8.2.1",
            "0.8.2-rc.1",
            "v0.8.2",
            "0.08.2",
            "00.8.2",
            "0.8.+2",
            "0.8.-2",
            "0.8. 2",
            " 0.8.2",
            "0.8.2\n",
            "0.8.1234567",
            "０.8.2",
            "0..2",
            "a.b.c",
            "0.8.2/../x",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
        assert_eq!(V.to_string(), "0.8.2");
        assert!(Version::parse("0.10.0") > Version::parse("0.9.9"));
    }

    #[test]
    fn this_build_has_a_version_of_its_own() {
        assert_eq!(
            Version::parse(env!("CARGO_PKG_VERSION")),
            Some(Version::of_this_build())
        );
        assert!(Version::of_this_build() >= FIRST_VERSION);
    }

    #[test]
    fn only_githubs_own_answer_names_the_newest_version() {
        let latest = |l| version_of_latest(l);
        assert_eq!(
            latest("https://github.com/gclinian/smurg/releases/tag/v0.8.2"),
            Some(V)
        );
        assert_eq!(
            latest("https://github.com/gclinian/smurg/releases/tag/v0.9.0"),
            Some(Version {
                major: 0,
                minor: 9,
                patch: 0
            })
        );
        for bad in [
            // before the files had these names
            "https://github.com/gclinian/smurg/releases/tag/v0.7.0",
            // not a release: GitHub answers this when a repository has none
            "https://github.com/gclinian/smurg/releases",
            "https://github.com/gclinian/smurg/releases/tag/v0.9.0-rc.1",
            "https://github.com/gclinian/smurg/releases/tag/0.8.2",
            "https://github.com/gclinian/smurg/releases/tag/v0.8.2/",
            "https://github.com/gclinian/smurg/releases/tag/v0.8.2?x=1",
            "https://github.com/gclinian/smurg/releases/tag/v0.8.2#x",
            "https://github.com/gclinian/smurg-other/releases/tag/v0.8.2",
            "https://github.com/someone/smurg/releases/tag/v0.8.2",
            "https://github.com.example/gclinian/smurg/releases/tag/v0.8.2",
            "http://github.com/gclinian/smurg/releases/tag/v0.8.2",
            "/gclinian/smurg/releases/tag/v0.8.2",
            "",
        ] {
            assert_eq!(latest(bad), None, "{bad:?}");
        }
    }
}
