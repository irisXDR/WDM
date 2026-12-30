//  WDM - Web Download Manager, an open sourced
//  multi platform Download Manager written in RUST
//
//  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
//
//  This file is part of WDM.
//
//  WDM is free software: you can redistribute it and/or modify
//  it under the terms of the GNU Affero General Public License v3.0 as published
//  by the Free Software Foundation, either version 3 of the License, or
//  (at your option) any later version.
//
//  WDM is distributed in the hope that it will be useful,
//  but WITHOUT ANY WARRANTY; without even the implied warranty of
//  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//  GNU Affero General Public License v3.0 for more details.
//
//  WDM is inspired from IDM
//
//  You should have received a copy of the GNU Affero General Public License v3.0
//  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::crawl::{file_matches, GrabRun, GrabStatus, RunOpts};
use super::html::{self, Extract, LinkKind};
use super::*;

// ------------------------------------------------------------- server

type Routes = HashMap<String, (u16, &'static str, Vec<u8>)>;

/// A tiny HTTP/1.1 server: path → (status, content type, body). Logs
/// "METHOD path [auth]" per request.
struct Site {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

fn serve(routes: Routes) -> Site {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let lg = log.clone();
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let routes = routes.clone();
            let lg = lg.clone();
            std::thread::spawn(move || {
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if rd.read_line(&mut line).is_err() {
                    return;
                }
                let mut auth = String::new();
                let mut cookie = String::new();
                loop {
                    let mut h = String::new();
                    if rd.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    let low = h.to_ascii_lowercase();
                    if low.starts_with("authorization:") {
                        auth = h[14..].trim().to_string();
                    }
                    if low.starts_with("cookie:") {
                        cookie = h[7..].trim().to_string();
                    }
                }
                let mut it = line.split_whitespace();
                let method = it.next().unwrap_or("").to_string();
                let path = it.next().unwrap_or("/").to_string();
                lg.lock().unwrap().push(
                    format!("{method} {path} {auth} {cookie}")
                        .trim()
                        .to_string(),
                );
                let (code, ct, body) =
                    routes
                        .get(&path)
                        .cloned()
                        .unwrap_or((404, "text/html", b"nope".to_vec()));
                let reason = if code == 200 {
                    "OK"
                } else if code == 404 {
                    "Not Found"
                } else {
                    "Err"
                };
                let mut head = format!(
                    "HTTP/1.1 {code} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                if path == "/login.html" {
                    head.push_str("Set-Cookie: sid=42; Path=/\r\n");
                }
                // A 3xx route's body is its Location; the hop sets a cookie.
                let redirect = (300..400).contains(&code);
                if redirect {
                    head.push_str(&format!(
                        "Location: {}\r\nSet-Cookie: hop=1; Path=/\r\n",
                        String::from_utf8_lossy(&body)
                    ));
                }
                head.push_str("\r\n");
                let _ = s.write_all(head.as_bytes());
                if method != "HEAD" && !redirect {
                    let _ = s.write_all(&body);
                }
            });
        }
    });
    Site { base, log }
}

fn page(s: &str) -> (u16, &'static str, Vec<u8>) {
    (200, "text/html", s.as_bytes().to_vec())
}

fn file(n: usize) -> (u16, &'static str, Vec<u8>) {
    (200, "application/octet-stream", vec![7u8; n])
}

/// Test site: four pages and seventeen files at two link levels.
fn ref_site() -> Routes {
    let mut r = Routes::new();
    r.insert("/index.html".into(), page(
        r#"<html><head><link rel="stylesheet" href="style.css"></head><body>
        <a href="page2.html">Page 2</a> <a href="sub/page3.html">Page 3</a> <img src="pic1.jpg">
        <a href="files/a.zip">Archive A</a> <a href="files/b.mp3">Song B</a> <a href="files/d.pdf">Manual D</a>
        <a href="files/e.exe">Setup E</a> <a href="files/f.mp4">Video F</a></body></html>"#));
    r.insert("/page2.html".into(), page(
        r#"<a href="index.html">Home</a><a href="files/g.rar">Archive G</a><img src="pic2.png"><a href="sub/i.wav">Sound I</a>"#));
    r.insert("/sub/page3.html".into(), page(
        r#"<a href="../files/j.zip">Archive J</a><a href="k.avi">Clip K</a><a href="deeper.html">Deeper</a>"#));
    r.insert(
        "/sub/deeper.html".into(),
        page(r#"<a href="../files/l.7z">Archive L</a>"#),
    );
    r.insert("/style.css".into(), (200, "text/css", b"body{}".to_vec()));
    for (p, n) in [
        ("/files/a.zip", 2048),
        ("/files/b.mp3", 4096),
        ("/files/d.pdf", 1500),
        ("/files/e.exe", 8192),
        ("/files/f.mp4", 12000),
        ("/files/g.rar", 3000),
        ("/sub/i.wav", 5000),
        ("/files/j.zip", 700),
        ("/sub/k.avi", 9000),
        ("/files/l.7z", 600),
        ("/pic1.jpg", 900),
        ("/pic2.png", 800),
    ] {
        r.insert(p.into(), file(n));
    }
    r
}

fn opts(dir: &std::path::Path) -> RunOpts {
    RunOpts {
        explore_n: 4,
        download_n: 4,
        advanced: true,
        include_filters: default_include_filters(),
        exclude_filters: default_exclude_filters(),
        cats: crate::model::Settings::default().categories,
        download_dir: dir.to_path_buf(),
        proxy: crate::net::shared_proxy(&crate::model::ProxyCfg::default()),
        user_agent: "WDM-test".into(),
        max_pages: 1000,
        max_files: 10000,
    }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "wdm_grab_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(p: GrabProject, dir: &std::path::Path, action: GrabAction) -> super::crawl::RunState {
    let r = GrabRun::start(p, opts(dir), action);
    assert!(r.wait_idle(Duration::from_secs(30)), "run finished");
    r.snapshot()
}

fn names(st: &super::crawl::RunState) -> Vec<String> {
    let mut v: Vec<String> = st.project.results.listed().map(|(_, f)| f.name()).collect();
    v.sort();
    v
}

// ------------------------------------------------------------- pure

#[test]
fn masks_lists_and_domains() {
    let s = "http://h.com/";
    assert!(mask_matches("*.zip,*.rar", "http://h.com/a/B.ZIP?x=1", s));
    assert!(!mask_matches("*.zip,*.rar", "http://h.com/a/b.zipx", s));
    assert!(
        mask_matches("*.*", "http://h.com/dir/", s),
        "*.* takes everything"
    );
    assert!(mask_matches("<start page>,*.css", "http://h.com/", s));
    assert!(!mask_matches("<start page>", "http://h.com/other.html", s));
    assert!(mask_matches("img*.jpg", "http://h.com/img007.jpg", s));
    assert!(path_list_matches(
        "h.com/files;x.org",
        "https://h.com/files/a.zip"
    ));
    assert!(path_list_matches("x.org", "http://cdn.x.org/a"));
    assert!(!path_list_matches("h.com/files", "http://h.com/pics/a.jpg"));
    assert!(path_list_matches("*/pics/*", "http://h.com/pics/a.jpg"));
    assert_eq!(main_domain("a.b.example.com"), "example.com");
    assert_eq!(main_domain("127.0.0.1"), "127.0.0.1");
    assert!(has_subdomain("http://www.example.com/x"));
    assert!(!has_subdomain("http://example.com/"));
    assert!(!has_subdomain("http://127.0.0.1:8765/"));
}

#[test]
fn templates_fill_the_steps_like_reference() {
    let dl = PathBuf::from("D:/dl");
    let mut p = GrabProject::new("p", "http://127.0.0.1:8765/index.html");
    for (i, f) in [
        // (include, exclude, this_site, hide_dups, start_now, whole, levels, mode, add_on_close)
        (
            "All Files",
            None,
            false,
            true,
            false,
            false,
            2,
            SaveMode::ByCategory,
            false,
        ),
        (
            "Images Files",
            None,
            true,
            true,
            false,
            true,
            2,
            SaveMode::ByCategory,
            false,
        ),
        (
            "Audio Files",
            None,
            false,
            true,
            false,
            false,
            1,
            SaveMode::OneCategory,
            true,
        ),
        (
            "Video Files",
            None,
            true,
            true,
            false,
            true,
            2,
            SaveMode::OneCategory,
            true,
        ),
        (
            "All Files",
            Some("Web content"),
            true,
            true,
            false,
            true,
            2,
            SaveMode::ByCategory,
            true,
        ),
        (
            "All Files",
            None,
            true,
            false,
            true,
            true,
            2,
            SaveMode::Folder,
            true,
        ),
        (
            "Complete start page",
            None,
            false,
            false,
            true,
            false,
            0,
            SaveMode::Folder,
            true,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        apply_template(&mut p, i, &dl);
        assert_eq!(p.template, i);
        assert_eq!(p.files.include, f.0, "template {i}");
        assert_eq!(p.files.exclude.as_deref(), f.1, "template {i}");
        assert_eq!(p.files.this_site_only, f.2, "template {i}");
        assert_eq!(p.files.hide_dups, f.3, "template {i}");
        assert_eq!(p.files.start_now, f.4, "template {i}");
        assert_eq!(p.explore.whole_site, f.5, "template {i}");
        assert_eq!(p.explore.levels, f.6, "template {i}");
        assert_eq!(p.save.mode, f.7, "template {i}");
        assert_eq!(p.save.add_on_close, f.8, "template {i}");
    }
    apply_template(&mut p, 2, &dl);
    assert_eq!(p.save.category, "Music");
    apply_template(&mut p, 5, &dl);
    assert!(p.save.relative && p.save.convert_links);
    assert!(
        p.save.folder.ends_with("127.0.0.1_8765"),
        "{}",
        p.save.folder
    );
    assert!(template_reserved("the whole web site"));
    assert!(!template_reserved("My pictures"));
}

#[test]
fn save_paths_follow_step_two() {
    let cats = crate::model::Settings::default().categories;
    let dl = PathBuf::from("/dl");
    let mut s = SaveCfg::default();
    let zip = save_path(&s, "http://h/x/a.zip", &cats, &dl);
    assert_eq!(zip, PathBuf::from("/dl/Compressed/a.zip"));
    s.mode = SaveMode::OneCategory;
    s.category = "Music".into();
    assert_eq!(
        save_path(&s, "http://h/x/a.zip", &cats, &dl),
        PathBuf::from("/dl/Music/a.zip")
    );
    s.mode = SaveMode::Folder;
    s.folder = "/site".into();
    assert_eq!(
        save_path(&s, "http://h/x/y/a.zip", &cats, &dl),
        PathBuf::from("/site/a.zip")
    );
    s.relative = true;
    assert_eq!(
        save_path(&s, "http://h/x/y/a%20b.zip", &cats, &dl),
        PathBuf::from("/site/x/y/a b.zip")
    );
    assert_eq!(
        save_path(&s, "http://h/x/", &cats, &dl),
        PathBuf::from("/site/x/index.html")
    );
}

#[test]
fn labels_match_reference_columns() {
    assert_eq!(size_label(Some(361)), "361  Bytes");
    assert_eq!(size_label(Some(2048)), "2.00  KB");
    assert_eq!(size_label(Some(11990)), "11.71  KB");
    assert_eq!(size_label(None), "");
    assert_eq!(type_label("http://h/a.zip", None), "ZIP Archive");
    assert_eq!(type_label("http://h/", Some("text/html")), "HTML Document");
    assert_eq!(type_label("http://h/a.xyz", None), "XYZ File");
    assert_eq!(FileStatus::NotFound.label(), "Not Found");
    assert_eq!(GrabStatus::Exploring.label(), "Exploring site");
}

#[test]
fn schedules_fire_like_the_queue_scheduler() {
    let tod_of = |t: u64| t % 86400;
    let mut s = GrabSchedule {
        enabled: true,
        start_on: true,
        start_at: Some(1000),
        ..Default::default()
    };
    assert!(!schedule_due(&mut s, 990, 0, 990, tod_of));
    assert!(schedule_due(&mut s, 1010, 0, 1010, tod_of));
    assert!(
        !schedule_due(&mut s, 1020, 0, 1020, tod_of),
        "one-time fires once"
    );
    let mut stale = GrabSchedule {
        enabled: true,
        start_on: true,
        start_at: Some(1000),
        ..Default::default()
    };
    assert!(
        !schedule_due(&mut stale, 5000, 0, 5000, tod_of),
        "missed while closed"
    );
    let mut per = GrabSchedule {
        enabled: true,
        periodic: true,
        every_on: true,
        every_h: 1,
        ..Default::default()
    };
    assert!(schedule_due(&mut per, 10_000, 3, 10_000, tod_of));
    assert!(!schedule_due(&mut per, 12_000, 3, 12_000, tod_of));
    assert!(schedule_due(&mut per, 13_700, 3, 13_700, tod_of));
    per.days = [false, true, false, false, false, false, false];
    assert!(
        !schedule_due(&mut per, 30_000, 3, 30_000, tod_of),
        "not a ticked weekday"
    );
    let mut daily = GrabSchedule {
        enabled: true,
        periodic: true,
        start_on: true,
        start_at: Some(7200),
        ..Default::default()
    };
    assert!(schedule_due(&mut daily, 86_400 + 7210, 1, 7210, tod_of));
    assert!(!schedule_due(&mut daily, 86_400 + 7230, 1, 7230, tod_of));
    assert!(schedule_stop_due(
        &GrabSchedule {
            enabled: true,
            stop_on: true,
            stop_at: Some(500),
            ..Default::default()
        },
        510,
        tod_of
    ));
}

#[test]
fn html_links_with_text_and_kinds() {
    let base = "http://h.com/dir/page.html";
    let src = r##"<html><head><base href="http://h.com/root/"><link rel=stylesheet href='s.css'>
        <meta http-equiv="Refresh" content="5; URL=next.html"><style>body{background:url("bg.png")}</style></head>
        <body><a href="a.zip"><b>Big</b> &amp; archive</a><a href="#top">top</a><a href="mailto:x@y">m</a>
        <img src="i.jpg" alt="Picture" srcset="i2.jpg 2x, i3.jpg 3x"><iframe src="/frame.html"></iframe>
        <a href="javascript:void(0)" onclick="window.open('pop.html')">Pop</a>
        <video src="v.mp4" poster="p.jpg"></video><a href="a.zip">again</a>
        <script>var u = "files/data.json"; var s='http://cdn.h.com/lib.js'; window.open("w2.html");</script>
        <!-- <a href="hidden.zip">x</a> --></body></html>"##;
    let simple = html::extract(base, src, Extract::default());
    let get = |v: &[html::Link], tail: &str| v.iter().find(|l| l.url.ends_with(tail)).cloned();
    let a = get(&simple, "/root/a.zip").expect("base href applies");
    assert_eq!(a.text, "Big & archive");
    assert_eq!(a.kind, LinkKind::Anchor);
    assert_eq!(
        simple.iter().filter(|l| l.url.ends_with("a.zip")).count(),
        1,
        "deduplicated"
    );
    assert_eq!(get(&simple, "i.jpg").unwrap().text, "Picture");
    assert_eq!(get(&simple, "/frame.html").unwrap().kind, LinkKind::Frame);
    assert_eq!(get(&simple, "pop.html").unwrap().kind, LinkKind::Popup);
    assert_eq!(get(&simple, "s.css").unwrap().kind, LinkKind::Style);
    assert!(get(&simple, "hidden.zip").is_none(), "comments skipped");
    assert!(
        get(&simple, "i2.jpg").is_none() && get(&simple, "bg.png").is_none(),
        "advanced off"
    );
    assert!(get(&simple, "data.json").is_none(), "scripts off");
    assert!(simple
        .iter()
        .all(|l| !l.url.contains('#') && l.url.starts_with("http")));
    let adv = html::extract(
        base,
        src,
        Extract {
            advanced: true,
            js: true,
        },
    );
    assert!(get(&adv, "i3.jpg").is_some() && get(&adv, "bg.png").is_some());
    assert_eq!(get(&adv, "next.html").unwrap().kind, LinkKind::Refresh);
    assert_eq!(
        get(&adv, "files/data.json").unwrap().kind,
        LinkKind::ScriptUrl
    );
    assert!(get(&adv, "cdn.h.com/lib.js").is_some());
    assert_eq!(get(&adv, "w2.html").unwrap().kind, LinkKind::Popup);
    assert!(get(&adv, "p.jpg").is_some());
}

#[test]
fn rewrite_points_pages_at_saved_files() {
    let page = PathBuf::from("/site/sub/page.html");
    let map: HashMap<String, PathBuf> = [
        (
            "http://h/files/a.zip".to_string(),
            PathBuf::from("/site/files/a.zip"),
        ),
        (
            "http://h/sub/pic.png".to_string(),
            PathBuf::from("/site/sub/pic.png"),
        ),
    ]
    .into();
    let src = r#"<a href="../files/a.zip">A</a> <img src='pic.png'> <a href="http://other/x.zip">X</a> <a data-href="../files/a.zip">"#;
    let out = html::rewrite_links(src, "http://h/sub/page.html", |u| {
        map.get(u).map(|t| html::relative_path(&page, t))
    });
    assert!(out.contains(r#"href="../files/a.zip""#));
    assert!(out.contains("src='pic.png'"));
    assert!(out.contains("http://other/x.zip"), "unknown links kept");
    assert!(
        out.contains(r#"data-href="../files/a.zip""#),
        "only real attributes"
    );
    assert_eq!(
        html::relative_path(&PathBuf::from("/s/a/b.html"), &PathBuf::from("/s/c/d.zip")),
        "../c/d.zip"
    );
}

#[test]
fn exclude_only_with_all_files() {
    let mut p = GrabProject::new("p", "http://h/");
    let f = GrabFile {
        url: "http://h/a.jpg".into(),
        ..Default::default()
    };
    p.files.exclude = Some("Images Files".into());
    let (inc, exc) = (default_include_filters(), default_exclude_filters());
    assert!(!file_matches(&p, &f, &inc, &exc));
    p.files.include = "Images Files".into();
    assert!(
        file_matches(&p, &f, &inc, &exc),
        "exclude ignored unless All Files"
    );
    p.files.min_on = true;
    p.files.min = 1;
    p.files.min_unit = SizeUnit::KB;
    let small = GrabFile {
        size: Some(100),
        ..f.clone()
    };
    assert!(!file_matches(&p, &small, &inc, &exc));
    assert!(file_matches(&p, &f, &inc, &exc), "unknown size passes");
}

// ------------------------------------------------------------- crawls

#[test]
fn custom_settings_find_what_reference_finds() {
    let site = serve(ref_site());
    let dir = tmp("custom");
    let st = run(
        GrabProject::new("p", &format!("{}/index.html", site.base)),
        &dir,
        GrabAction::ExploreOnly,
    );
    let n = names(&st);
    assert_eq!(n.len(), 17, "{n:?}");
    assert!(
        n.contains(&"l.7z".to_string()),
        "files of level-2 pages listed"
    );
    assert_eq!(st.project.results.pages.len(), 4);
    assert_eq!(st.status, GrabStatus::Complete);
    assert_eq!(st.stats.matched, 17);
    assert_eq!(st.stats.downloaded, 0);
    let f = |name: &str| {
        st.project
            .results
            .files
            .iter()
            .find(|f| f.name() == name)
            .unwrap()
            .clone()
    };
    assert_eq!(f("a.zip").size, Some(2048));
    assert_eq!(f("a.zip").link_text, "Archive A");
    assert_eq!(
        f("index.html").link_text,
        "Home",
        "the link back names the start page"
    );
    assert!(!f("a.zip").checked, "nothing checked without start-now");
    // Link View: deeper.html hangs under page3.html.
    let pages = &st.project.results.pages;
    let deeper = pages
        .iter()
        .find(|p| p.url.ends_with("deeper.html"))
        .unwrap();
    assert!(pages[deeper.parent.unwrap()]
        .url
        .ends_with("sub/page3.html"));
    assert_eq!(deeper.level, 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn levels_whole_site_filters_and_this_site() {
    let site = serve(ref_site());
    let dir = tmp("levels");
    let start = format!("{}/index.html", site.base);
    let mut p = GrabProject::new("p", &start);
    p.explore.levels = 1;
    let st = run(p.clone(), &dir, GrabAction::ExploreOnly);
    assert!(
        !names(&st).contains(&"l.7z".to_string()),
        "deeper.html not explored at 1 level"
    );
    assert!(
        names(&st).contains(&"deeper.html".to_string()),
        "but listed as a link"
    );
    p.explore.whole_site = true;
    p.files.include = "Compressed Files".into();
    let st = run(p.clone(), &dir, GrabAction::ExploreOnly);
    assert_eq!(
        names(&st),
        ["a.zip", "g.rar", "j.zip"],
        "the compressed file mask excludes 7z"
    );
    p.files.include = ALL_FILES.into();
    p.files.exclude = Some("Web content".into());
    let st = run(p.clone(), &dir, GrabAction::ExploreOnly);
    let n = names(&st);
    assert!(
        !n.iter()
            .any(|x| x.ends_with(".html") || x.ends_with(".jpg") || x.ends_with(".css")),
        "{n:?}"
    );
    assert!(n.contains(&"l.7z".to_string()));
    p.files.exclude = None;
    p.files.max_on = true;
    p.files.max = 2;
    p.files.max_unit = SizeUnit::KB;
    let st = run(p, &dir, GrabAction::ExploreOnly);
    assert!(names(&st)
        .iter()
        .all(|n| !matches!(n.as_str(), "b.mp3" | "e.exe" | "f.mp4")));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn duplicates_hidden_and_popups_followed_on_request() {
    let mut r = Routes::new();
    r.insert("/".into(), page(
        r#"<a href="a/same.zip">1</a><a href="b/same.zip">2</a><a href="javascript:x" onclick="window.open('pop.html')">P</a>"#));
    r.insert("/a/same.zip".into(), file(500));
    r.insert("/b/same.zip".into(), file(500));
    r.insert("/pop.html".into(), page(r#"<a href="popfile.zip">x</a>"#));
    r.insert("/popfile.zip".into(), file(10));
    let site = serve(r);
    let dir = tmp("dups");
    let mut p = GrabProject::new("p", &format!("{}/", site.base));
    let st = run(p.clone(), &dir, GrabAction::ExploreOnly);
    let zips: Vec<_> = names(&st).into_iter().filter(|n| n == "same.zip").collect();
    assert_eq!(zips.len(), 1, "a duplicate is hidden");
    assert!(
        !names(&st).contains(&"popfile.zip".to_string()),
        "popups ignored by default"
    );
    p.explore.ignore_popups = false;
    p.files.hide_dups = false;
    let st = run(p, &dir, GrabAction::ExploreOnly);
    assert!(names(&st).contains(&"popfile.zip".to_string()));
    assert_eq!(names(&st).iter().filter(|n| *n == "same.zip").count(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn start_page_missing_reports_like_reference() {
    let site = serve(Routes::new());
    let dir = tmp("404");
    let r = GrabRun::start(
        GrabProject::new("p", &format!("{}/gone.html", site.base)),
        opts(&dir),
        GrabAction::ExploreOnly,
    );
    assert!(r.wait_idle(Duration::from_secs(10)));
    let err = r.take_error().expect("start page error");
    assert!(
        err.starts_with("The requested file doesn't exist."),
        "{err}"
    );
    assert!(err.contains("404 Not Found"));
    assert!(r.take_error().is_none(), "shown once");
    let st = r.snapshot();
    assert_eq!(st.project.results.files[0].status, FileStatus::NotFound);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn whole_site_downloads_relative_and_converts_links() {
    let site = serve(ref_site());
    let dir = tmp("whole");
    let mut p = GrabProject::new("p", &format!("{}/index.html", site.base));
    apply_template(&mut p, 5, &dir);
    let st = run(p.clone(), &dir, GrabAction::ExploreOnly);
    let root = PathBuf::from(&p.save.folder);
    assert_eq!(
        st.stats.downloaded, st.stats.matched,
        "start-now downloads every match"
    );
    assert!(st.project.results.listed().all(|(_, f)| f.checked));
    let a = root.join("files").join("a.zip");
    assert_eq!(std::fs::metadata(&a).unwrap().len(), 2048);
    assert!(root.join("sub").join("k.avi").exists());
    let index = std::fs::read_to_string(root.join("index.html")).unwrap();
    assert!(index.contains(r#"href="files/a.zip""#), "{index}");
    assert!(index.contains(r#"href="sub/page3.html""#));
    let page3 = std::fs::read_to_string(root.join("sub").join("page3.html")).unwrap();
    assert!(page3.contains(r#"href="../files/j.zip""#), "{page3}");
    // Again, overwrite off: same-size files are kept, not re-fetched.
    let before = site
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("GET /files/a.zip"))
        .count();
    let st2 = run(p, &dir, GrabAction::ExploreOnly);
    let after = site
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("GET /files/a.zip"))
        .count();
    assert_eq!(
        before, after,
        "an existing file of the same size is skipped"
    );
    assert_eq!(st2.stats.downloaded, st2.stats.matched);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn checked_downloads_and_controls() {
    let site = serve(ref_site());
    let dir = tmp("checked");
    let r = GrabRun::start(
        GrabProject::new("p", &format!("{}/index.html", site.base)),
        opts(&dir),
        GrabAction::ExploreOnly,
    );
    assert!(r.wait_idle(Duration::from_secs(30)));
    let st = r.snapshot();
    let zips: Vec<usize> = st
        .project
        .results
        .listed()
        .filter(|(_, f)| f.name().ends_with(".zip"))
        .map(|(i, _)| i)
        .collect();
    for &i in &zips {
        r.set_checked(i, true);
    }
    r.download_checked();
    assert!(r.wait_idle(Duration::from_secs(30)));
    let st = r.snapshot();
    assert_eq!(st.stats.downloaded, 2);
    for &i in &zips {
        let f = &st.project.results.files[i];
        assert_eq!(f.status, FileStatus::Complete);
        let saved = f.saved.clone().unwrap();
        assert!(saved.starts_with(dir.join("Compressed")), "{saved:?}");
    }
    r.check_all(false, None);
    assert!(r
        .snapshot()
        .project
        .results
        .files
        .iter()
        .all(|f| !f.checked));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn login_cookies_logout_and_parent_rules() {
    let mut r = Routes::new();
    r.insert("/login.html".into(), page("welcome"));
    r.insert("/site/index.html".into(), page(
        r#"<a href="logout.php">Log out</a><a href="sub/p.html">P</a><a href="../up.html">Up</a><a href="f.zip">F</a>"#));
    r.insert("/site/logout.php".into(), page("bye"));
    r.insert("/site/sub/p.html".into(), page("ok"));
    r.insert("/up.html".into(), page("up"));
    r.insert("/site/f.zip".into(), file(10));
    let site = serve(r);
    let dir = tmp("auth");
    let mut p = GrabProject::new("p", &format!("{}/site/index.html", site.base));
    p.auth.use_auth = true;
    p.auth.user = "u".into();
    p.auth.pass = "pw".into();
    p.auth.manual = true;
    p.auth.manual_url = format!("{}/login.html", site.base);
    p.auth.skip_logout = true;
    p.auth.logout = "*logout*".into();
    p.explore.no_parent = true;
    run(p, &dir, GrabAction::ExploreOnly);
    let log = site.log.lock().unwrap().clone();
    assert!(log[0].starts_with("GET /login.html"), "{log:?}");
    assert!(
        log.iter()
            .any(|l| l.starts_with("GET /site/index.html Basic dTpwdw== sid=42")),
        "{log:?}"
    );
    assert!(
        !log.iter().any(|l| l.starts_with("GET /site/logout.php")),
        "logout page never opened"
    );
    assert!(log.iter().any(|l| l.starts_with("GET /site/sub/p.html")));
    assert!(
        !log.iter().any(|l| l.starts_with("GET /up.html")),
        "parent directory not explored"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// GRAB-1: an `&` followed by multi-byte text used to slice the str at
/// byte 10 inside a character and panic the crawl worker (which then
/// never lowered `active`, hanging the whole exploration).
#[test]
fn decode_entities_survives_multibyte_text() {
    assert_eq!(
        html::decode_entities("a&日本語テキスト"),
        "a&日本語テキスト"
    );
    assert_eq!(html::decode_entities("&ééééé; x"), "&ééééé; x");
    assert_eq!(
        html::decode_entities("R&D — 東京 &amp; 大阪"),
        "R&D — 東京 & 大阪"
    );
    assert_eq!(html::decode_entities("&#26085;&#x672C;"), "日本");
}

/// GRAB-2/3/8: redirects are followed hop by hop, so the site login and
/// the cookie a redirect sets reach the next hop (ureq dropped both),
/// and "Don't open the logout page" also covers the size probe — a HEAD
/// to the logout URL ends the session just as well.
#[test]
fn redirects_keep_login_and_cookies_and_logout_is_never_probed() {
    let mut r = Routes::new();
    r.insert(
        "/site/start.html".into(),
        (302, "text/html", b"/site/index.html".to_vec()),
    );
    r.insert(
        "/site/index.html".into(),
        page(r#"<a href="logout.php">Log out</a><a href="f.zip">F</a>"#),
    );
    r.insert("/site/logout.php".into(), page("bye"));
    r.insert("/site/f.zip".into(), file(10));
    let site = serve(r);
    let dir = tmp("redir");
    let mut p = GrabProject::new("p", &format!("{}/site/start.html", site.base));
    p.auth.use_auth = true;
    p.auth.user = "u".into();
    p.auth.pass = "pw".into();
    p.auth.skip_logout = true;
    p.auth.logout = "*logout*".into();
    run(p, &dir, GrabAction::ExploreOnly);
    let log = site.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|l| l.starts_with("GET /site/start.html Basic dTpwdw==")),
        "{log:?}"
    );
    assert!(
        log.iter()
            .any(|l| l.starts_with("GET /site/index.html Basic dTpwdw==") && l.contains("hop=1")),
        "login + the redirect's cookie on the next hop: {log:?}"
    );
    assert!(
        !log.iter().any(|l| l.contains("/site/logout.php")),
        "logout page neither opened nor probed: {log:?}"
    );
    assert!(
        log.iter().any(|l| l.starts_with("HEAD /site/f.zip")),
        "other files are still probed: {log:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Another port is another server, even on the same host; without
/// explicit ports the scheme default applies and http→https still matches.
#[test]
fn base_site_requires_the_same_port() {
    let p = GrabProject::new("p", "http://example.com:8080/");
    assert!(p.on_base_site("http://example.com:8080/x"));
    assert!(!p.on_base_site("http://example.com:9090/x"));
    assert!(!p.on_base_site("http://example.com/x"));
    // No explicit ports: the scheme's default applies on both sides, so
    // an http→https link still belongs to the site.
    let q = GrabProject::new("q", "http://example.com/");
    assert!(q.on_base_site("https://example.com/x"));
    // Main-domain exploration keeps the port requirement.
    let mut r = GrabProject::new("r", "http://www.example.com:8080/");
    r.explore.main_domain = true;
    assert!(r.on_base_site("http://files.example.com:8080/x"));
    assert!(!r.on_base_site("http://files.example.com:9090/x"));
}

/// GRAB-4: the base site is where the start page actually came from —
/// a start URL redirecting to another host (http->https, apex->www)
/// must not turn the whole site into "other sites".
#[test]
fn base_site_follows_the_start_redirect() {
    let mut r = Routes::new();
    r.insert(
        "/a/index.html".into(),
        page(r#"<a href="next.html">Next</a>"#),
    );
    r.insert("/a/next.html".into(), page("ok"));
    let site = serve(r);
    // A front server reached as "localhost" redirects to the site on
    // 127.0.0.1 — another host name, the way an apex redirects to www.
    let mut f = Routes::new();
    f.insert(
        "/a/start.html".into(),
        (
            301,
            "text/html",
            format!("{}/a/index.html", site.base).into_bytes(),
        ),
    );
    let front = serve(f);
    let start = format!(
        "{}/a/start.html",
        front.base.replace("127.0.0.1", "localhost")
    );
    let dir = tmp("rebase");
    let mut p = GrabProject::new("p", &start);
    p.explore.levels = 2;
    p.explore.other_levels = 0;
    p.explore.main_domain = false;
    let st = run(p, &dir, GrabAction::ExploreOnly);
    let log = site.log.lock().unwrap().clone();
    assert!(st.error.is_none(), "{:?}", st.error);
    assert!(
        log.iter().any(|l| l.starts_with("GET /a/next.html")),
        "a link on the redirected host is on the base site: {log:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
