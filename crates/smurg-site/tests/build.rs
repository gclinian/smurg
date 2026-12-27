//! The generator: the site of this checkout builds, and a small made-up site shows each thing the
//! build refuses.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use smurg_site::build::{ANALYTICS_REPORTS, ANALYTICS_SCRIPT, LANGUAGES, Options, build};
use smurg_site::downloads::{DOWNLOADS, Version};

const V: Version = Version {
    major: 0,
    minor: 8,
    patch: 2,
};

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

#[test]
fn the_site_of_this_checkout_builds() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("dist");
    let options = Options {
        out: out.clone(),
        ..Options::of_this_checkout()
    };
    let report = build(&options).unwrap_or_else(|problems| panic!("{}", problems.join("\n")));

    for file in [
        "index.html",
        "zh-TW/index.html",
        "privacy/index.html",
        "zh-TW/privacy/index.html",
        "pricing/index.html",
        "zh-TW/pricing/index.html",
        "terms/index.html",
        "zh-TW/terms/index.html",
        "404.html",
        "zh-TW/404.html",
        "desktop/index.html",
        "zh-TW/desktop/index.html",
        "sitemap.xml",
        "robots.txt",
        "_headers",
        "_redirects",
        "style.css",
        "site.js",
        "favicon.ico",
        "favicon.svg",
        "apple-touch-icon.png",
        "og.png",
        "zh-TW/og.png",
        "install.sh",
        "install.ps1",
    ] {
        assert!(report.files.iter().any(|f| f == file), "{file} is missing");
    }

    // Each home page offers every file of a release, in its own language.
    let en = read(&out, "index.html");
    let zh = read(&out, "zh-TW/index.html");
    for d in &DOWNLOADS {
        assert!(en.contains(&format!("href=\"{}\"", d.path())), "{}", d.name);
        assert!(zh.contains(&format!("href=\"{}\"", d.path())), "{}", d.name);
    }
    assert!(en.contains("<html lang=\"en\">") && zh.contains("<html lang=\"zh-Hant-TW\">"));

    // The installer is the file of scripts/, and both home pages give the one line that runs it.
    assert_eq!(
        read(&out, "install.sh"),
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.sh")).unwrap()
    );
    for page in [&en, &zh] {
        assert!(page.contains("<code>curl -fsSL https://smurg.ai/install.sh | sh</code>"));
    }
    // The installer for Windows is the file of scripts/ too, and both are served as text that a browser shows.
    assert_eq!(
        read(&out, "install.ps1"),
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1")).unwrap()
    );
    let headers = read(&out, "_headers");
    for installer in ["/install.sh", "/install.ps1"] {
        let block: Vec<&str> = headers
            .lines()
            .skip_while(|l| *l != installer)
            .skip(1)
            .take_while(|l| l.starts_with("  "))
            .map(str::trim)
            .collect();
        assert!(
            block.contains(&"Content-Type: text/plain; charset=utf-8"),
            "{installer}: {block:?}"
        );
    }
    // The fonts are files of this site: each one the stylesheet names is published with its license, and
    // the policy lets a page load fonts from this origin only.
    let style = read(&out, "style.css");
    let fonts: Vec<&str> = style
        .split("url('")
        .skip(1)
        .filter_map(|rest| rest.split("')").next())
        .collect();
    assert_eq!(fonts.len(), 2, "{fonts:?}");
    for font in fonts {
        let file = font
            .strip_prefix("/fonts/")
            .unwrap_or_else(|| panic!("{font} is not of this site"));
        assert!(
            report.files.iter().any(|f| f == &format!("fonts/{file}")),
            "{font} is missing"
        );
        let license = format!("fonts/{}-LICENSE.txt", file.split("-latin-").next().unwrap());
        assert!(
            read(&out, &license).contains("SIL Open Font License"),
            "{license}"
        );
    }
    assert!(headers.contains("font-src 'self';"));
    // Every page counts its visit with the one script from elsewhere, and the policy allows exactly that
    // script and the address it reports to: no other origin is named in it.
    for file in report.files.iter().filter(|f| f.ends_with(".html")) {
        let page = read(&out, file);
        assert_eq!(
            page.matches(&format!(
                "<script type=\"module\" src=\"{ANALYTICS_SCRIPT}\" data-cf-beacon="
            ))
            .count(),
            1,
            "{file}"
        );
    }
    let policy = headers
        .lines()
        .find(|l| l.trim_start().starts_with("Content-Security-Policy:"))
        .unwrap();
    assert!(policy.contains(&format!("script-src 'self' {ANALYTICS_SCRIPT};")));
    assert!(policy.contains(&format!("connect-src {ANALYTICS_REPORTS};")));
    assert_eq!(policy.matches("https://").count(), 2, "{policy}");
    // The one line stands right under the buttons, before anything else of the page, and the
    // part about agents across computers and accounts follows with its drawing in both sizes. The
    // recording is not on the pages any more.
    for page in [&en, &zh] {
        let at = |words: &str| page.find(words).unwrap_or_else(|| panic!("no {words}"));
        assert!(at("id=\"get-note\"") < at("id=\"cli\""));
        assert!(at("id=\"cli\"") < at("install.sh | sh</code>"));
        assert!(at("install.sh | sh</code>") < at("id=\"together\""));
        assert!(at("id=\"together\"") < at("id=\"features\""));
        assert_eq!(page.matches("<svg class=\"dg ").count(), 2);
        // Both lines stand there for every visitor, the one for macOS and Linux first.
        assert_eq!(page.matches("install.sh | sh</code>").count(), 1);
        assert!(at("install.sh | sh</code>") < at("install.ps1 | iex</code>"));
        assert!(at("install.ps1 | iex</code>") < at("class=\"cmd cmd-big cmd-prompt\""));
        assert!(at("class=\"cmd cmd-big cmd-prompt\"") < at("id=\"together\""));
        // The prompt for the agent names the command that does the setup and the words it ends with.
        let prompt = &page[at("class=\"cmd cmd-big cmd-prompt\"")..at("id=\"together\"")];
        assert!(prompt.contains("smurg setup") && prompt.contains("Next:") && prompt.contains("ready: yes"));
        assert!(
            !page.contains("id=\"cli-cmd\""),
            "one of the two lines is hidden again"
        );
        assert!(!page.contains("demo"), "the recording is back");
    }
    assert!(en.contains("<link rel=\"canonical\" href=\"https://smurg.ai/\">"));
    assert!(zh.contains("<link rel=\"canonical\" href=\"https://smurg.ai/zh-TW/\">"));
    assert!(en.contains("hreflang=\"x-default\" href=\"https://smurg.ai/\""));
    // The two pages are one template: the same elements in the same order.
    let shape = |html: &str| -> Vec<String> {
        html.split('<')
            .skip(1)
            .filter_map(|t| t.split([' ', '>', '\n']).next().map(str::to_owned))
            .collect()
    };
    assert_eq!(
        shape(&en.replace("<q>", "").replace("</q>", "")),
        shape(&zh.replace("<q>", "").replace("</q>", ""))
    );

    // What the pages must say plainly, whatever else changes.
    assert!(en.contains("not affiliated with Anthropic"));
    // The pages name the agents and the systems smurg works with, under the first sentence.
    assert!(en.contains("Works with Claude Code, Codex and Antigravity, on macOS, Linux and Windows."));
    assert!(zh.contains("支援 Claude Code、Codex 和 Antigravity，可在 macOS、Linux 和 Windows 上使用。"));
    // Both pages say that Windows is new and little tested, and give its one line once.
    assert!(en.contains("Windows is new here, and little tested yet"));
    assert!(zh.contains("與 Anthropic 沒有關係") && zh.contains("Windows 版是新的，測試還不多"));
    // The way in is the browser: "Log in" and "Sign up" in the top bar of every page, and the first
    // button of each home page. No page offers the desktop app, which was removed in 0.11.0.
    let web = [
        "<a class=\"login\" href=\"https://web.smurg.ai/\">",
        "<a class=\"signup\" href=\"https://web.smurg.ai/?signup\">",
    ];
    for file in [
        "index.html",
        "zh-TW/index.html",
        "privacy/index.html",
        "zh-TW/privacy/index.html",
        "pricing/index.html",
        "zh-TW/pricing/index.html",
        "terms/index.html",
        "zh-TW/terms/index.html",
        "desktop/index.html",
        "zh-TW/desktop/index.html",
        "404.html",
        "zh-TW/404.html",
    ] {
        let page = read(&out, file);
        for link in web {
            assert_eq!(page.matches(link).count(), 1, "{file}: {link}");
        }
        assert!(!page.contains("/download/smurg-desktop-"), "{file}");
    }
    assert!(en.contains(">Log in</a>") && en.contains(">Sign up</a>"));
    assert!(zh.contains(">登入</a>") && zh.contains(">註冊</a>"));
    let open = "<a class=\"btn btn-primary\" href=\"https://web.smurg.ai/?signup\">";
    for page in [&en, &zh] {
        let at = |words: &str| page.find(words).unwrap_or_else(|| panic!("no {words}"));
        assert!(at("<div class=\"cta\" id=\"get\">") < at(open));
        assert!(at(open) < at("id=\"get-note\""));
        assert_eq!(page.matches("install.ps1 | iex</code>").count(), 1);
        for gone in [".dmg", ".deb", "AppImage", "setup.exe", "data-for="] {
            assert!(!page.contains(gone), "{gone} is still on a home page");
        }
    }
    // The page that the old addresses of the app's files lead to says that the app ended, in each
    // language, and how the computer keeps its smurg.
    for (file, words, cli) in [
        (
            "desktop/index.html",
            "Version 0.10.0 was its last",
            "href=\"/#cli\"",
        ),
        (
            "zh-TW/desktop/index.html",
            "0.10.0 是最後一版",
            "href=\"/zh-TW/#cli\"",
        ),
    ] {
        let page = read(&out, file);
        assert!(page.contains(words) && page.contains(cli), "{file}");
        assert!(page.contains("<code>smurg setup</code>"), "{file}");
        assert!(
            page.contains("<meta name=\"robots\" content=\"noindex\">"),
            "{file}"
        );
        assert!(
            page.contains("href=\"https://github.com/gclinian/smurg/releases/tag/v0.10.0\""),
            "{file}"
        );
    }
    assert!(read(&out, "desktop/index.html").contains("href=\"/zh-TW/desktop/\""));
    assert!(read(&out, "zh-TW/desktop/index.html").contains("href=\"/desktop/\""));
    // The home page is short on purpose: the warnings are in the security model, which each page links.
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    for (page, doc, warning) in [
        (&en, "SECURITY-MODEL.md", "There is no sandbox"),
        (&zh, "zh-TW/SECURITY-MODEL.md", "沒有沙箱"),
    ] {
        assert!(page.contains(&format!("/docs/{doc}\"")), "no link to {doc}");
        assert!(read(&docs, doc).contains(warning), "{doc}: {warning}");
    }
    // smurg is for agents, not for one agent: the titles and the main sentence name none.
    for (page, word) in [(&en, "agents"), (&zh, "agent")] {
        for (open, close) in [("<title>", "</title>"), ("<h1>", "</h1>")] {
            let text = page.split(open).nth(1).unwrap().split(close).next().unwrap();
            assert!(text.contains(word) && !text.contains("Claude"), "{open} {text}");
        }
    }

    // The privacy policy keeps its two addresses and what Google's review reads there.
    for (file, other) in [
        ("privacy/index.html", "/zh-TW/privacy/"),
        ("zh-TW/privacy/index.html", "/privacy/"),
    ] {
        let page = read(&out, file);
        for id in [
            "who",
            "scope",
            "google",
            "email",
            "relay",
            "stored",
            "plan",
            "statistics",
            "browser",
            "sharing",
            "choices",
            "security",
            "changes",
        ] {
            assert!(page.contains(&format!("<h2 id=\"{id}\">")), "{file}: #{id}");
        }
        assert!(
            page.contains("https://developers.google.com/terms/api-services-user-data-policy"),
            "{file}"
        );
        assert!(
            page.contains("relay.smurg.ai") && page.contains("github.com"),
            "{file}"
        );
        // Who keeps the addresses is said by name, and the old promise to keep none is gone.
        assert!(page.contains("Resend") && page.contains("Polar"), "{file}");
        assert!(
            !page.contains("keep no list of names, email") && !page.contains("中繼站不保存姓名"),
            "{file}"
        );
        // What is counted is said where it is counted: the page names both counters of the site and
        // every installer the site counts, and no longer says that nothing is counted.
        for words in [
            "Cloudflare Web Analytics",
            "<code>install.sh</code>",
            "<code>install.ps1</code>",
            "<code>utm_source</code>",
        ] {
            assert!(page.contains(words), "{file}: {words}");
        }
        assert!(
            !page.contains("no analytics") && !page.contains("沒有流量分析"),
            "{file}"
        );
        assert!(
            page.contains(&format!("href=\"{other}\"")),
            "{file} links its other language"
        );
    }

    // The price is said the same in the prices and in the terms, and so is the promise to pay back.
    for prefix in ["", "zh-TW/"] {
        for page in ["pricing", "terms"] {
            let page = read(&out, &format!("{prefix}{page}/index.html"));
            for words in ["US$20", "US$5", "14 ", "gclin@smurg.ai"] {
                assert!(page.contains(words), "{prefix}: {words}");
            }
        }
    }

    // The 404 pages are not for search results, and the sitemap lists the eight pages that are.
    assert!(read(&out, "404.html").contains("<meta name=\"robots\" content=\"noindex\">"));
    let sitemap = read(&out, "sitemap.xml");
    assert_eq!(sitemap.matches("<loc>").count(), 8);
    assert!(sitemap.contains("<loc>https://smurg.ai/zh-TW/privacy/</loc>") && !sitemap.contains("404"));
    assert!(!sitemap.contains("desktop"));

    // No page carries the version: the download links follow the newest release by themselves.
    assert!(
        !en.contains(&Version::of_this_build().to_string()),
        "the home page names a version"
    );
}

/// A site of one page, `home`, that builds: each test below breaks one thing in it.
struct Site {
    dir: tempfile::TempDir,
}

impl Site {
    fn new() -> Self {
        let site = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let downloads: String = DOWNLOADS
            .iter()
            .map(|d| format!("<a href=\"{}\">{}</a>\n", d.path(), d.name))
            .collect();
        let home = format!(
            "<!doctype html>\n<html lang=\"{{{{html_lang}}}}\">\n<head><title>{{{{title}}}}</title>\n\
             <meta name=\"description\" content=\"{{{{description}}}}\">\n{{{{head_links}}}}\n\
             <link rel=\"stylesheet\" href=\"/style.css\"></head>\n<body>\n{{{{>hello}}}}\n\
             <h1 id=\"top\">{{{{hello}}}}</h1>\n<a href=\"{{{{other_path}}}}\">other</a> <a href=\"#top\">top</a>\n\
             <a href=\"{{{{prefix}}}}/privacy/#who\">privacy</a>\n{downloads}</body>\n</html>\n"
        );
        site.write("pages/home.html", &home);
        site.write(
            "pages/privacy.html",
            "<html><body><h2 id=\"who\">{{privacy.title}} {{description}}</h2></body></html>",
        );
        for page in ["pricing", "terms"] {
            site.write(
                &format!("pages/{page}.html"),
                "<html><body>{{title}} {{description}}</body></html>",
            );
        }
        site.write(
            "pages/desktop.html",
            "<html><head>{{head_links}}</head><body>{{title}} {{description}} <a href=\"{{other_path}}\">other</a></body></html>",
        );
        site.write(
            "pages/404.html",
            "<html><head>{{head_links}}</head><body>{{title}} {{description}}</body></html>",
        );
        site.write(
            "pages/partials/hello.html",
            "<p>any language, version {{version}}</p>",
        );
        site.write("pages/partials/hello.zh-TW.html", "<p>這個語言自己的</p>");
        for (code, hello) in [("en", "Hello"), ("zh-TW", "你好")] {
            site.write(
                &format!("strings/{code}.json"),
                &format!(
                    "{{\"home.title\":\"t\",\"home.description\":\"d\",\"privacy.title\":\"p\",\
                     \"privacy.description\":\"d\",\"pricing.title\":\"p\",\
                     \"pricing.description\":\"d\",\"terms.title\":\"t\",\"terms.description\":\"d\",\"404.title\":\"n\",\"404.description\":\"d\",\
                     \"desktop.title\":\"e\",\"desktop.description\":\"d\",\"hello\":\"{hello}\"}}"
                ),
            );
        }
        site.write("public/style.css", "body{}");
        site.write("public/_redirects", "/old /\n/docs/* https://example.com/\n");
        site
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn edit(&self, file: &str, from: &str, to: &str) {
        let text = read(self.dir.path(), file);
        assert!(text.contains(from), "{file} has no {from:?}");
        self.write(file, &text.replacen(from, to, 1));
    }

    fn out(&self) -> std::path::PathBuf {
        self.dir.path().join("dist")
    }

    fn build(&self) -> Result<Vec<String>, Vec<String>> {
        let options = Options {
            site: self.dir.path().to_owned(),
            out: self.out(),
            version: V,
            installer: None,
            windows_installer: None,
        };
        build(&options).map(|report| report.files)
    }

    /// The build fails with exactly one problem, which has `words` in it; nothing is written.
    fn refuses(&self, words: &str) {
        let problems = self.build().expect_err("the build should refuse");
        assert!(
            problems.iter().any(|p| p.contains(words)),
            "no problem says {words:?}: {problems:#?}"
        );
        assert!(!self.out().exists(), "a refused build wrote files");
    }
}

#[test]
fn a_small_site_builds_in_every_language() {
    let site = Site::new();
    let files = site
        .build()
        .unwrap_or_else(|problems| panic!("{}", problems.join("\n")));
    assert_eq!(
        files,
        [
            "404.html",
            "_redirects",
            "desktop/index.html",
            "index.html",
            "pricing/index.html",
            "privacy/index.html",
            "sitemap.xml",
            "style.css",
            "terms/index.html",
            "zh-TW/404.html",
            "zh-TW/desktop/index.html",
            "zh-TW/index.html",
            "zh-TW/pricing/index.html",
            "zh-TW/privacy/index.html",
            "zh-TW/terms/index.html",
        ]
    );
    let en = read(&site.out(), "index.html");
    let zh = read(&site.out(), "zh-TW/index.html");
    // A language's own partial wins over the common one; values and strings are put in.
    assert!(en.contains("<p>any language, version 0.8.2</p>") && en.contains("<h1 id=\"top\">Hello</h1>"));
    assert!(zh.contains("<p>這個語言自己的</p>") && zh.contains("<h1 id=\"top\">你好</h1>"));
    assert!(en.contains("<a href=\"/zh-TW/\">other</a>") && zh.contains("<a href=\"/\">other</a>"));
    assert!(en.contains("href=\"/privacy/#who\"") && zh.contains("href=\"/zh-TW/privacy/#who\""));
    // The 404 page stands for any address, so "itself in the other language" is the other home page.
    assert_eq!(LANGUAGES.len(), 2);
    assert!(read(&site.out(), "zh-TW/404.html").contains("noindex"));
    // A page with an address of its own links itself in the other language, listed or not.
    let ended = read(&site.out(), "desktop/index.html");
    assert!(ended.contains("noindex") && ended.contains("<a href=\"/zh-TW/desktop/\">other</a>"));
}

#[test]
fn a_rebuild_removes_what_is_no_longer_part_of_the_site() {
    let site = Site::new();
    site.build().unwrap();
    fs::write(site.out().join("left-over.html"), "old").unwrap();
    site.build().unwrap();
    assert!(!site.out().join("left-over.html").exists());
}

#[test]
fn only_a_directory_named_dist_is_emptied() {
    let site = Site::new();
    let keep = site.dir.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("mine.txt"), "mine").unwrap();
    let options = Options {
        site: site.dir.path().to_owned(),
        out: keep.clone(),
        version: V,
        installer: None,
        windows_installer: None,
    };
    let problems = build(&options).expect_err("the build should refuse");
    assert!(problems[0].contains("must be named dist"), "{problems:?}");
    assert_eq!(fs::read_to_string(keep.join("mine.txt")).unwrap(), "mine");
}

#[test]
fn the_languages_must_have_the_same_strings() {
    let site = Site::new();
    site.edit(
        "strings/zh-TW.json",
        "\"hello\":\"你好\"",
        "\"hello\":\"你好\",\"extra\":\"多的\"",
    );
    site.refuses("strings/en.json has no \"extra\"");

    let site = Site::new();
    site.edit("strings/zh-TW.json", ",\"hello\":\"你好\"", "");
    site.refuses("strings/zh-TW.json has no \"hello\"");

    let site = Site::new();
    site.edit("strings/en.json", "\"hello\":\"Hello\"", "\"hello\":\" \"");
    site.refuses("\"hello\" is empty");

    let site = Site::new();
    site.write("strings/en.json", "{ not json");
    site.refuses("strings/en.json");
}

#[test]
fn a_mark_must_name_something_and_a_string_must_be_used() {
    let site = Site::new();
    site.edit("pages/home.html", "{{hello}}", "{{helo}}");
    site.refuses("nothing is named \"helo\"");

    let site = Site::new();
    site.edit("pages/home.html", "{{>hello}}", "{{>goodbye}}");
    site.refuses("there is no partial \"goodbye\"");

    let site = Site::new();
    site.edit(
        "pages/home.html",
        "<h1 id=\"top\">{{hello}}</h1>",
        "<h1 id=\"top\">hi</h1>",
    );
    site.refuses("the string \"hello\" is used by no page");

    let site = Site::new();
    site.edit("pages/home.html", "{{hello}}", "{{hello");
    site.refuses("is not closed");

    let site = Site::new();
    site.write("pages/partials/hello.html", "{{>hello}}");
    site.write("pages/partials/hello.zh-TW.html", "{{>hello}}");
    site.refuses("includes itself");
}

#[test]
fn a_title_is_plain_text_because_it_is_also_an_attribute() {
    let site = Site::new();
    site.edit(
        "strings/en.json",
        "\"home.title\":\"t\"",
        "\"home.title\":\"a <b>\"",
    );
    site.refuses("\"home.title\" must be plain text");
}

#[test]
fn a_link_must_lead_somewhere() {
    let site = Site::new();
    site.edit("pages/home.html", "href=\"/style.css\"", "href=\"/styles.css\"");
    site.refuses("the link \"/styles.css\" leads to no file");

    let site = Site::new();
    site.edit("pages/home.html", "href=\"#top\"", "href=\"#bottom\"");
    site.refuses("names a part that index.html does not have");

    let site = Site::new();
    site.edit("pages/home.html", "/privacy/#who", "/privacy/#whom");
    site.refuses("names a part that privacy/index.html does not have");

    let site = Site::new();
    site.edit("pages/home.html", "href=\"#top\"", "href=\"http://example.com/\"");
    site.refuses("is neither https nor a path from the root");

    // A path that `_redirects` answers is not a dead link; an https address is not checked.
    let site = Site::new();
    site.edit("pages/home.html", "href=\"#top\"", "href=\"/old\"");
    site.build().unwrap();
    let site = Site::new();
    site.edit("pages/home.html", "href=\"#top\"", "href=\"/docs/any/thing/\"");
    site.build().unwrap();
    let site = Site::new();
    site.edit(
        "pages/home.html",
        "href=\"#top\"",
        "href=\"https://example.com/x#y\"",
    );
    site.build().unwrap();
}

#[test]
fn a_download_link_must_be_a_file_of_a_release_and_the_home_page_links_them_all() {
    let site = Site::new();
    site.edit(
        "pages/home.html",
        "/download/SHA256SUMS\"",
        "/download/SHA256SUM\"",
    );
    let problems = site.build().expect_err("the build should refuse");
    assert!(
        problems
            .iter()
            .any(|p| p.contains("/download/SHA256SUM is not a file of a release")),
        "{problems:#?}"
    );
    assert!(
        problems
            .iter()
            .any(|p| p.contains("index.html: no link to /download/SHA256SUMS")),
        "{problems:#?}"
    );
}

#[test]
fn both_installers_are_published_and_checked() {
    let site = Site::new();
    site.write("scripts/install.sh", "#!/bin/sh\nmain() { :; }\nmain \"$@\"\n");
    site.write(
        "scripts/install.ps1",
        "function Install-Smurg { }\nInstall-Smurg\n",
    );
    let with = |sh: &str, ps1: &str| Options {
        site: site.dir.path().to_owned(),
        out: site.out(),
        version: V,
        installer: Some(site.dir.path().join(sh)),
        windows_installer: Some(site.dir.path().join(ps1)),
    };
    let files = build(&with("scripts/install.sh", "scripts/install.ps1"))
        .unwrap_or_else(|problems| panic!("{}", problems.join("\n")))
        .files;
    assert!(files.iter().any(|f| f == "install.sh") && files.iter().any(|f| f == "install.ps1"));
    assert_eq!(
        read(&site.out(), "install.ps1"),
        "function Install-Smurg { }\nInstall-Smurg\n"
    );

    let refused = |options: Options, words: &str| {
        let problems = build(&options).expect_err("the build should refuse");
        assert!(
            problems.iter().any(|p| p.contains(words)),
            "no problem says {words:?}: {problems:#?}"
        );
    };
    site.write("scripts/empty.ps1", " \n");
    refused(
        with("scripts/install.sh", "scripts/empty.ps1"),
        "the installer is empty",
    );
    fs::write(site.dir.path().join("scripts/latin1.ps1"), b"# caf\xe9\n").unwrap();
    refused(
        with("scripts/install.sh", "scripts/latin1.ps1"),
        "the installer is not UTF-8",
    );
    refused(with("scripts/install.sh", "scripts/none.ps1"), "none.ps1");
    site.write("public/install.ps1", "mine");
    refused(
        with("scripts/install.sh", "scripts/install.ps1"),
        "install.ps1: the installer would replace a file of public/",
    );
}

#[test]
fn what_the_content_security_policy_would_block_is_refused() {
    let site = Site::new();
    site.edit("pages/home.html", "<body>", "<body><script>alert(1)</script>");
    site.refuses("an inline script");

    let site = Site::new();
    site.edit(
        "pages/home.html",
        "<body>",
        "<body><script src=\"https://example.com/x.js\"></script>",
    );
    site.refuses("an inline script");

    let site = Site::new();
    site.edit("pages/home.html", "<body>", "<body><p style=\"color:red\">x</p>");
    site.refuses("an inline style");

    let site = Site::new();
    site.edit("pages/home.html", "<body>", "<body><p onclick=\"x()\">x</p>");
    site.refuses("the attribute onclick");

    // A script of the site's own and a data block are fine.
    let site = Site::new();
    site.write("public/site.js", "");
    site.edit(
        "pages/home.html",
        "<body>",
        "<body><script src=\"/site.js\" defer></script><script type=\"application/ld+json\">{}</script>",
    );
    site.build()
        .unwrap_or_else(|problems| panic!("{}", problems.join("\n")));

    // The visit counter's script is the one script from elsewhere, and only when the policy names it and
    // the address it reports to.
    let counter = format!("<body><script type=\"module\" src=\"{ANALYTICS_SCRIPT}\"></script>");
    let site = Site::new();
    site.edit("pages/home.html", "<body>", &counter);
    site.refuses("the visit counter's script needs `script-src 'self'");
    site.write(
        "public/_headers",
        &format!("/*\n  Content-Security-Policy: default-src 'none'; script-src 'self' {ANALYTICS_SCRIPT}; style-src 'self'\n"),
    );
    site.refuses(&format!(
        "the visit counter's script needs `connect-src {ANALYTICS_REPORTS};`"
    ));
    // naming it in a comment is not allowing it
    site.write(
        "public/_headers",
        &format!(
            "# script-src 'self' {ANALYTICS_SCRIPT}; connect-src {ANALYTICS_REPORTS};\n/*\n  \
             Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'\n"
        ),
    );
    site.refuses("the visit counter's script needs `script-src 'self'");
    site.write(
        "public/_headers",
        &format!(
            "/*\n  Content-Security-Policy: default-src 'none'; script-src 'self' {ANALYTICS_SCRIPT}; \
             connect-src {ANALYTICS_REPORTS}; style-src 'self'\n"
        ),
    );
    site.build()
        .unwrap_or_else(|problems| panic!("{}", problems.join("\n")));
    // and it cannot carry another script in beside it (a browser takes a tag's first `src`)
    let allowing = read(site.dir.path(), "public/_headers");
    let site = Site::new();
    site.write("public/_headers", &allowing);
    site.edit(
        "pages/home.html",
        "<body>",
        &format!("<body><script src=\"https://example.com/x.js\" src=\"{ANALYTICS_SCRIPT}\"></script>"),
    );
    site.refuses("an inline script");
}

#[test]
fn public_holds_only_plain_files_and_no_page_replaces_one() {
    let site = Site::new();
    site.write("public/.secret", "x");
    site.refuses("hidden files and links are not published");

    let site = Site::new();
    site.write("public/index.html", "mine");
    site.refuses("index.html: the page would replace a file of public/");

    let site = Site::new();
    site.write("public/sitemap.xml", "mine");
    site.refuses("sitemap.xml: the sitemap would replace a file of public/");
}
