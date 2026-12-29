//! The generator of the site's pages.
//!
//! It reads `apps/site/` and writes `apps/site/dist/`, which is what the Worker's static assets
//! serve:
//!
//! - `public/` is copied as it is (the stylesheet, the script, the pictures, `_headers`,
//!   `_redirects`, `robots.txt`).
//! - Every page of [`PAGES`] is written once per language of [`LANGUAGES`], from its template in
//!   `pages/` and the words in `strings/<language>.json`.
//! - `sitemap.xml` lists the pages with their other language.
//!
//! A template is HTML with two kinds of marks. `{{name}}` is replaced by a value: one of the
//! page's own (see [`page_values`]) or else the string of that name. `{{>name}}` is replaced by
//! the partial `pages/partials/name.<language>.html` when it exists and `pages/partials/name.html`
//! otherwise, which may hold marks itself. Values are put in as they are: a string is HTML, written
//! by whoever writes the site.
//!
//! The build refuses, and lists every problem, when the two languages do not have the same
//! strings, a mark names nothing, a string is used by no page, a link of a page leads nowhere, a
//! download link is not in the list of release files ([`crate::downloads`]), a home page misses a
//! file of that list, or a page holds what the site's Content-Security-Policy would block (an
//! inline script or style, or a script from elsewhere other than the visit counter's,
//! [`ANALYTICS_SCRIPT`]).
//!
//! The two installers of the command are copied from `scripts/`: `install.sh` (Linux, macOS) and
//! `install.ps1` (Windows).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::downloads::{DOWNLOAD_PREFIX, DOWNLOADS, Download, Version};

/// The site's origin.
pub const ORIGIN: &str = "https://smurg.ai";

/// A language of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// The name of its strings file and of its partials (`en`, `zh-TW`).
    pub code: &'static str,
    /// What its pages' paths start with (empty for English).
    pub prefix: &'static str,
    /// `<html lang>` and `hreflang`.
    pub html_lang: &'static str,
    /// `og:locale`.
    pub og_locale: &'static str,
}

/// The languages. The first is the default one (`x-default`), and its pages have no prefix.
pub const LANGUAGES: [Language; 2] = [
    Language {
        code: "en",
        prefix: "",
        html_lang: "en",
        og_locale: "en_US",
    },
    Language {
        code: "zh-TW",
        prefix: "/zh-TW",
        html_lang: "zh-Hant-TW",
        og_locale: "zh_TW",
    },
];

/// The one script a page may load from elsewhere: Cloudflare Web Analytics' beacon, which counts the
/// visit (no cookie; the privacy page says what it sends). `public/_headers` allows exactly this
/// address, and [`ANALYTICS_REPORTS`] as the only address a page may send to.
pub const ANALYTICS_SCRIPT: &str = "https://static.cloudflareinsights.com/beacon.min.js";

/// Where [`ANALYTICS_SCRIPT`] reports a visit to.
pub const ANALYTICS_REPORTS: &str = "https://cloudflareinsights.com";

/// A page of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// Its template (`pages/<template>.html`) and the first part of the names of its own strings
    /// (`<template>.title`, `<template>.description`).
    pub template: &'static str,
    /// Its path after the language's prefix: `/` or `/<name>/` for a page that is its folder's
    /// `index.html`, or a file name such as `/404.html`.
    pub path: &'static str,
    /// Whether search engines are told about it (the sitemap, the canonical and alternate links).
    pub listed: bool,
}

/// The pages.
pub const PAGES: [Page; 6] = [
    Page {
        template: "home",
        path: "/",
        listed: true,
    },
    Page {
        template: "privacy",
        path: "/privacy/",
        listed: true,
    },
    Page {
        template: "pricing",
        path: "/pricing/",
        listed: true,
    },
    Page {
        template: "terms",
        path: "/terms/",
        listed: true,
    },
    // Where the addresses of the desktop app's files lead (it was removed in 0.11.0): what an app
    // that is still installed opens for "Download". It says that the app ended and what replaces it.
    Page {
        template: "desktop",
        path: "/desktop/",
        listed: false,
    },
    Page {
        template: "404",
        path: "/404.html",
        listed: false,
    },
];

/// Where the generator reads and writes.
#[derive(Debug, Clone)]
pub struct Options {
    /// The site's directory (`apps/site`): `pages/`, `strings/`, `public/`.
    pub site: PathBuf,
    /// The directory to write (`apps/site/dist`). It is emptied first, so its name must be `dist`.
    pub out: PathBuf,
    /// The version the pages name as the one this site was built from.
    pub version: Version,
    /// The installer of the command (`scripts/install.sh`), published as `/install.sh`; `None`
    /// publishes none.
    pub installer: Option<PathBuf>,
    /// The installer of the command on Windows (`scripts/install.ps1`), published as
    /// `/install.ps1`; `None` publishes none.
    pub windows_installer: Option<PathBuf>,
}

impl Options {
    /// The site of this checkout: `apps/site` next to `crates/`, written into `apps/site/dist`.
    pub fn of_this_checkout() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let site = root.join("apps/site");
        Self {
            out: site.join("dist"),
            site,
            version: Version::of_this_build(),
            installer: Some(root.join("scripts/install.sh")),
            windows_installer: Some(root.join("scripts/install.ps1")),
        }
    }
}

/// What a build wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The files of the output directory, as paths from its root, sorted.
    pub files: Vec<String>,
}

/// Builds the site. On failure nothing useful is left in the output directory, and the error
/// lists every problem found, one per line.
pub fn build(options: &Options) -> Result<Report, Vec<String>> {
    let mut problems = Vec::new();
    let source = Source::read(&options.site, &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    copy_public(&options.site.join("public"), &mut files, &mut problems);
    let installers: [(&str, &Option<PathBuf>, CheckInstaller); 2] = [
        (INSTALLER, &options.installer, check_installer),
        (
            WINDOWS_INSTALLER,
            &options.windows_installer,
            check_windows_installer,
        ),
    ];
    for (name, installer, check_it) in installers {
        let Some(installer) = installer else {
            continue;
        };
        match fs::read(installer) {
            Ok(bytes) => {
                check_it(installer, &bytes, &mut problems);
                if files.insert(name.to_owned(), bytes).is_some() {
                    problems.push(format!("{name}: the installer would replace a file of public/"));
                }
            }
            Err(e) => problems.push(format!("{}: {e}", installer.display())),
        }
    }

    let mut used = BTreeSet::new();
    for page in PAGES {
        for language in LANGUAGES {
            let html = source.render(page, language, options.version, &mut used, &mut problems);
            let file = output_file(page, language);
            if files.insert(file.clone(), html.into_bytes()).is_some() {
                problems.push(format!("{file}: the page would replace a file of public/"));
            }
        }
    }
    for key in source.strings[LANGUAGES[0].code].keys() {
        if !used.contains(key) {
            problems.push(format!("the string {key:?} is used by no page"));
        }
    }
    if files
        .insert("sitemap.xml".to_owned(), sitemap().into_bytes())
        .is_some()
    {
        problems.push("sitemap.xml: the sitemap would replace a file of public/".to_owned());
    }

    check(&files, &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }
    write(&options.out, &files).map_err(|problem| vec![problem])?;
    Ok(Report {
        files: files.into_keys().collect(),
    })
}

/// The file a page is written to, from the root of the output directory.
fn output_file(page: Page, language: Language) -> String {
    let path = format!("{}{}", language.prefix, page.path);
    let file = if path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path
    };
    file.trim_start_matches('/').to_owned()
}

/// The address of a page in a language.
fn url(page: Page, language: Language) -> String {
    format!("{ORIGIN}{}{}", language.prefix, page.path)
}

/// The values a template can name besides the strings.
///
/// | Name | Value |
/// |---|---|
/// | `title`, `description` | the page's own strings `<template>.title` and `<template>.description` |
/// | `html_lang`, `og_locale` | of the page's language |
/// | `prefix` | what the language's paths start with (empty in English) |
/// | `path` | the page's path in its language (`/zh-TW/privacy/`) |
/// | `url` | its address |
/// | `other_path` | the same page in the other language |
/// | `head_links` | the canonical and alternate links of a listed page, `noindex` for the others |
/// | `version` | the version the site was built from |
fn page_values(page: Page, language: Language, version: Version) -> BTreeMap<&'static str, String> {
    let other = LANGUAGES
        .iter()
        .find(|l| l.code != language.code)
        .copied()
        .unwrap_or(language);
    let mut head_links = String::new();
    if page.listed {
        head_links.push_str(&format!(
            "<link rel=\"canonical\" href=\"{}\">\n",
            url(page, language)
        ));
        for l in LANGUAGES {
            head_links.push_str(&format!(
                "<link rel=\"alternate\" hreflang=\"{}\" href=\"{}\">\n",
                l.html_lang,
                url(page, l)
            ));
        }
        head_links.push_str(&format!(
            "<link rel=\"alternate\" hreflang=\"x-default\" href=\"{}\">",
            url(page, LANGUAGES[0])
        ));
    } else {
        head_links.push_str("<meta name=\"robots\" content=\"noindex\">");
    }
    // The 404 page is shown for any address, so it links the other language's home page instead
    // of "itself" there.
    let other_path = if page.path.ends_with('/') {
        format!("{}{}", other.prefix, page.path)
    } else {
        format!("{}/", other.prefix)
    };
    BTreeMap::from([
        ("html_lang", language.html_lang.to_owned()),
        ("og_locale", language.og_locale.to_owned()),
        ("prefix", language.prefix.to_owned()),
        ("path", format!("{}{}", language.prefix, page.path)),
        ("url", url(page, language)),
        ("other_path", other_path),
        ("head_links", head_links),
        ("version", version.to_string()),
    ])
}

/// The templates, partials and strings of the site.
struct Source {
    /// `pages/<name>.html` by name.
    templates: BTreeMap<String, String>,
    /// `pages/partials/<name>.html` by name; a language's own is named `<name>.<language>`.
    partials: BTreeMap<String, String>,
    /// The strings of each language, by its code.
    strings: BTreeMap<&'static str, BTreeMap<String, String>>,
}

impl Source {
    fn read(site: &Path, problems: &mut Vec<String>) -> Self {
        let mut source = Self {
            templates: BTreeMap::new(),
            partials: BTreeMap::new(),
            strings: BTreeMap::new(),
        };
        for (dir, into) in [
            (site.join("pages"), &mut source.templates),
            (site.join("pages/partials"), &mut source.partials),
        ] {
            match fs::read_dir(&dir) {
                Err(e) => problems.push(format!("{}: {e}", dir.display())),
                Ok(entries) => {
                    for path in entries.flatten().map(|e| e.path()) {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.strip_suffix(".html"));
                        if let (Some(name), true) = (name, path.is_file()) {
                            match fs::read_to_string(&path) {
                                Ok(text) => drop(into.insert(name.to_owned(), text)),
                                Err(e) => problems.push(format!("{}: {e}", path.display())),
                            }
                        }
                    }
                }
            }
        }
        for language in LANGUAGES {
            let path = site.join("strings").join(format!("{}.json", language.code));
            let strings = fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    serde_json::from_str::<BTreeMap<String, String>>(&text).map_err(|e| e.to_string())
                });
            match strings {
                Ok(strings) => drop(source.strings.insert(language.code, strings)),
                Err(e) => problems.push(format!("{}: {e}", path.display())),
            }
        }
        if source.strings.len() == LANGUAGES.len() {
            let first = &source.strings[LANGUAGES[0].code];
            for language in &LANGUAGES[1..] {
                let other = &source.strings[language.code];
                for key in first.keys().filter(|k| !other.contains_key(*k)) {
                    problems.push(format!("strings/{}.json has no {key:?}", language.code));
                }
                for key in other.keys().filter(|k| !first.contains_key(*k)) {
                    problems.push(format!("strings/{}.json has no {key:?}", LANGUAGES[0].code));
                }
            }
            for (code, strings) in &source.strings {
                for (key, value) in strings {
                    if value.trim().is_empty() {
                        problems.push(format!("strings/{code}.json: {key:?} is empty"));
                    }
                }
            }
        }
        source
    }

    fn render(
        &self,
        page: Page,
        language: Language,
        version: Version,
        used: &mut BTreeSet<String>,
        problems: &mut Vec<String>,
    ) -> String {
        let strings = &self.strings[language.code];
        let mut values = page_values(page, language, version);
        for name in ["title", "description"] {
            let key = format!("{}.{name}", page.template);
            match strings.get(&key) {
                // These two are also written into attributes, so they must be plain text.
                Some(text) if text.contains(['<', '"']) => {
                    problems.push(format!(
                        "strings/{}.json: {key:?} must be plain text (no < and no \")",
                        language.code
                    ));
                }
                Some(text) => {
                    used.insert(key);
                    values.insert(name, text.clone());
                }
                None => problems.push(format!("strings/{}.json has no {key:?}", language.code)),
            }
        }
        let Some(template) = self.templates.get(page.template) else {
            problems.push(format!("pages/{}.html is missing", page.template));
            return String::new();
        };
        let context = Context {
            source: self,
            language,
            strings,
            values: &values,
        };
        let mut out = String::new();
        let at = format!("pages/{}.html ({})", page.template, language.code);
        context.expand(template, &at, 0, &mut out, used, problems);
        out
    }
}

struct Context<'a> {
    source: &'a Source,
    language: Language,
    strings: &'a BTreeMap<String, String>,
    values: &'a BTreeMap<&'static str, String>,
}

impl Context<'_> {
    /// Writes `text` with its marks replaced. A value is put in as it is and is not expanded
    /// again; a partial is expanded (at most 8 deep, so a partial that includes itself ends).
    fn expand(
        &self,
        text: &str,
        at: &str,
        depth: usize,
        out: &mut String,
        used: &mut BTreeSet<String>,
        problems: &mut Vec<String>,
    ) {
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                problems.push(format!("{at}: a mark {{{{ is not closed"));
                return;
            };
            let name = after[..end].trim();
            // A name is a word. Anything else between the braces means that this mark's own end is missing
            // and a later mark's end was found.
            let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
            if !name.trim_start_matches('>').trim().chars().all(word) || name.is_empty() {
                problems.push(format!("{at}: a mark {{{{ is not closed"));
                return;
            }
            rest = &after[end + 2..];
            if let Some(partial) = name.strip_prefix('>') {
                let partial = partial.trim();
                let own = format!("{partial}.{}", self.language.code);
                match self
                    .source
                    .partials
                    .get(&own)
                    .or_else(|| self.source.partials.get(partial))
                {
                    Some(_) if depth >= 8 => {
                        problems.push(format!("{at}: the partial {partial:?} includes itself"))
                    }
                    Some(body) => {
                        let inner = format!("pages/partials/{partial}.html ({})", self.language.code);
                        self.expand(body, &inner, depth + 1, out, used, problems);
                    }
                    None => problems.push(format!("{at}: there is no partial {partial:?}")),
                }
            } else if let Some(value) = self.values.get(name) {
                out.push_str(value);
            } else if let Some(value) = self.strings.get(name) {
                used.insert(name.to_owned());
                out.push_str(value);
            } else {
                problems.push(format!("{at}: nothing is named {name:?}"));
            }
        }
        out.push_str(rest);
    }
}

/// `sitemap.xml`: every listed page in every language, each with all its languages.
fn sitemap() -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" \
         xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
    );
    for page in PAGES.iter().filter(|p| p.listed) {
        for language in LANGUAGES {
            xml.push_str(&format!("  <url>\n    <loc>{}</loc>\n", url(*page, language)));
            for l in LANGUAGES {
                xml.push_str(&format!(
                    "    <xhtml:link rel=\"alternate\" hreflang=\"{}\" href=\"{}\"/>\n",
                    l.html_lang,
                    url(*page, l)
                ));
            }
            xml.push_str(&format!(
                "    <xhtml:link rel=\"alternate\" hreflang=\"x-default\" href=\"{}\"/>\n  </url>\n",
                url(*page, LANGUAGES[0])
            ));
        }
    }
    xml.push_str("</urlset>\n");
    xml
}

/// A check of an installer's bytes; it adds what is wrong to the problems.
type CheckInstaller = fn(&Path, &[u8], &mut Vec<String>);

/// The name of the installer on the site: `curl -fsSL https://smurg.ai/install.sh | sh`.
pub const INSTALLER: &str = "install.sh";

/// The installer is piped into `sh` as it arrives: a copy that the network cut short must run
/// nothing, so the file is functions and settings only, and its last line starts everything.
fn check_installer(path: &Path, bytes: &[u8], problems: &mut Vec<String>) {
    let text = String::from_utf8_lossy(bytes);
    if !text.starts_with("#!/bin/sh\n") {
        problems.push(format!("{}: the first line must be #!/bin/sh", path.display()));
    }
    if !text.ends_with("\nmain \"$@\"\n") {
        problems.push(format!(
            "{}: the last line must be `main \"$@\"`, and nothing may run before it",
            path.display()
        ));
    }
}

/// The name of the installer on the site for Windows: `irm https://smurg.ai/install.ps1 | iex`.
pub const WINDOWS_INSTALLER: &str = "install.ps1";

/// `irm` reads the whole answer before `iex` runs it, as text in the charset that `public/_headers`
/// names (UTF-8): the file must be UTF-8 and must not be empty.
fn check_windows_installer(path: &Path, bytes: &[u8], problems: &mut Vec<String>) {
    match std::str::from_utf8(bytes) {
        Ok(text) if text.trim().is_empty() => {
            problems.push(format!("{}: the installer is empty", path.display()))
        }
        Ok(_) => {}
        Err(_) => problems.push(format!("{}: the installer is not UTF-8", path.display())),
    }
}

fn copy_public(dir: &Path, files: &mut BTreeMap<String, Vec<u8>>, problems: &mut Vec<String>) {
    fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>, problems: &mut Vec<String>) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => return problems.push(format!("{}: {e}", dir.display())),
        };
        for path in entries.flatten().map(|e| e.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            // A link is not followed: the site is made only of files that are in the repository.
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if name.starts_with('.') || meta.file_type().is_symlink() {
                problems.push(format!(
                    "{}: hidden files and links are not published",
                    path.display()
                ));
            } else if meta.is_dir() {
                walk(root, &path, files, problems);
            } else if let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) {
                match fs::read(&path) {
                    Ok(bytes) => drop(files.insert(relative.replace('\\', "/"), bytes)),
                    Err(e) => problems.push(format!("{}: {e}", path.display())),
                }
            } else {
                problems.push(format!("{}: the name is not UTF-8", path.display()));
            }
        }
    }
    walk(dir, dir, files, problems);
}

fn write(out: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    // The directory is emptied, so it must be one that is only ever this build's output.
    if out.file_name().and_then(|n| n.to_str()) != Some("dist") {
        return Err(format!(
            "{}: the output directory must be named dist (it is emptied first)",
            out.display()
        ));
    }
    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    match fs::remove_dir_all(out) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failed(out, e)),
    }
    for (file, bytes) in files {
        let path = out.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| failed(parent, e))?;
        }
        fs::write(&path, bytes).map_err(|e| failed(&path, e))?;
    }
    Ok(())
}

/// The checks on what would be written: links, downloads, and what the Content-Security-Policy
/// of `public/_headers` would block.
fn check(files: &BTreeMap<String, Vec<u8>>, problems: &mut Vec<String>) {
    let redirects = redirect_sources(files);
    let pages: BTreeMap<&str, &str> = files
        .iter()
        .filter(|(name, _)| name.ends_with(".html"))
        .filter_map(|(name, bytes)| Some((name.as_str(), std::str::from_utf8(bytes).ok()?)))
        .collect();
    let ids: BTreeMap<&str, BTreeSet<&str>> = pages
        .iter()
        .map(|(name, html)| (*name, attribute_values(html, "id").collect()))
        .collect();

    // The file that answers a path of the site, as the static assets resolve it.
    let file_for = |path: &str| -> Option<String> {
        let path = path.trim_start_matches('/');
        let file = if path.is_empty() || path.ends_with('/') {
            format!("{path}index.html")
        } else {
            path.to_owned()
        };
        files.contains_key(&file).then_some(file)
    };

    for (name, html) in &pages {
        if html.contains("{{") || html.contains("}}") {
            problems.push(format!("{name}: a mark is left in the page"));
        }
        // What the policy (script-src 'self'; style-src 'self') would block.
        if html.contains("<style") || html.contains(" style=") {
            problems.push(format!(
                "{name}: an inline style (the Content-Security-Policy blocks it)"
            ));
        }
        for tag in tags(html, "script") {
            if tag.matches(" src=").count() == 1 && tag.contains(&format!(" src=\"{ANALYTICS_SCRIPT}\"")) {
                // The one script from elsewhere: the policy must name it, and where it reports to.
                // (Only the policy's own lines count, not a comment of the file.)
                let policy: String = files
                    .get("_headers")
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .unwrap_or("")
                    .lines()
                    .filter(|l| l.trim_start().starts_with("Content-Security-Policy:"))
                    .collect();
                for needed in [
                    format!("script-src 'self' {ANALYTICS_SCRIPT};"),
                    format!("connect-src {ANALYTICS_REPORTS};"),
                ] {
                    if !policy.contains(&needed) {
                        problems.push(format!(
                            "{name}: the visit counter's script needs `{needed}` in the \
                             Content-Security-Policy of public/_headers"
                        ));
                    }
                }
            } else if !tag.contains(" src=\"/") && !tag.contains("type=\"application/ld+json\"") {
                problems.push(format!(
                    "{name}: an inline script (the Content-Security-Policy blocks it)"
                ));
            }
        }
        if let Some(handler) = attribute_names(html).find(|a| a.starts_with("on") && !a.contains('-')) {
            problems.push(format!(
                "{name}: the attribute {handler} (the Content-Security-Policy blocks it)"
            ));
        }

        let mut downloads = BTreeSet::new();
        let links = attribute_values(html, "href")
            .chain(attribute_values(html, "src"))
            .chain(attribute_values(html, "poster"))
            .chain(attribute_values(html, "srcset").flat_map(|set| {
                set.split(',')
                    .filter_map(|candidate| candidate.split_whitespace().next())
            }))
            .chain(attribute_values(html, "content").filter(|c| c.starts_with(ORIGIN)));
        for link in links {
            let local = link
                .strip_prefix(ORIGIN)
                .map(|rest| if rest.is_empty() { "/" } else { rest });
            let target = match local {
                Some(local) => local,
                None if link.starts_with('/') || link.starts_with('#') => link,
                None if link.starts_with("https://") || link.starts_with("mailto:") => continue,
                None => {
                    problems.push(format!(
                        "{name}: the link {link:?} is neither https nor a path from the root"
                    ));
                    continue;
                }
            };
            let (path, fragment) = target
                .split_once('#')
                .map_or((target, None), |(p, f)| (p, Some(f)));
            if let Some(download) = path.strip_prefix(DOWNLOAD_PREFIX) {
                match Download::named(download) {
                    Some(d) => drop(downloads.insert(d.name)),
                    None => problems.push(format!("{name}: {path} is not a file of a release")),
                }
                continue;
            }
            let file = if path.is_empty() {
                Some((*name).to_owned())
            } else {
                file_for(path)
            };
            match (file, fragment) {
                (Some(file), Some(fragment)) if !fragment.is_empty() => {
                    if !ids.get(file.as_str()).is_some_and(|ids| ids.contains(fragment)) {
                        problems.push(format!(
                            "{name}: the link {link:?} names a part that {file} does not have"
                        ));
                    }
                }
                (Some(_), _) => {}
                (None, _) if redirects.iter().any(|r| r.matches(path)) => {}
                (None, _) => problems.push(format!("{name}: the link {link:?} leads to no file")),
            }
        }
        // A home page offers every file of a release.
        if LANGUAGES.iter().any(|l| *name == output_file(PAGES[0], *l)) {
            for d in &DOWNLOADS {
                if !downloads.contains(d.name) {
                    problems.push(format!("{name}: no link to {}", d.path()));
                }
            }
        }
    }
}

/// A source of `_redirects`: a whole path, or everything under a path (`/docs/*`).
struct RedirectSource {
    path: String,
    under: bool,
}

impl RedirectSource {
    fn matches(&self, path: &str) -> bool {
        if self.under {
            path.starts_with(&self.path)
        } else {
            path == self.path
        }
    }
}

fn redirect_sources(files: &BTreeMap<String, Vec<u8>>) -> Vec<RedirectSource> {
    let text = files
        .get("_redirects")
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or_default();
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_whitespace().next())
        .map(|source| match source.strip_suffix('*') {
            Some(prefix) => RedirectSource {
                path: prefix.to_owned(),
                under: true,
            },
            None => RedirectSource {
                path: source.to_owned(),
                under: false,
            },
        })
        .collect()
}

/// The values of every `name="…"` attribute in `html`, in order.
fn attribute_values<'a>(html: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let mark = format!(" {name}=\"");
    let mut rest = html;
    std::iter::from_fn(move || {
        let start = rest.find(&mark)? + mark.len();
        let end = rest[start..].find('"')?;
        let value = &rest[start..start + end];
        rest = &rest[start + end..];
        Some(value)
    })
}

/// The opening tags `<name …>` in `html`.
fn tags<'a>(html: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let mark = format!("<{name}");
    let mut rest = html;
    std::iter::from_fn(move || {
        let start = rest.find(&mark)?;
        let end = rest[start..].find('>')?;
        let tag = &rest[start..start + end];
        rest = &rest[start + end..];
        Some(tag)
    })
}

/// The names of the attributes of every tag in `html` (the word before each `="`).
fn attribute_names(html: &str) -> impl Iterator<Item = &str> {
    let mut rest = html;
    std::iter::from_fn(move || {
        loop {
            let open = rest.find('<')?;
            let close = open + rest[open..].find('>')?;
            let tag = &rest[open..close];
            rest = &rest[close..];
            if !tag.starts_with("</") && !tag.starts_with("<!") {
                return Some(tag);
            }
        }
    })
    .flat_map(|tag| {
        tag.match_indices("=\"").filter_map(move |(at, _)| {
            let name = tag[..at].rsplit(|c: char| c.is_whitespace()).next()?;
            // Inside an attribute's value an `="` can only follow a quote, never a plain word.
            (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(name)
        })
    })
}
