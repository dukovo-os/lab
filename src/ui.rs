// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! `dukovo-lab ui`: the runner page, served to a browser on the lab PC.
//!
//! The page does nothing a command cannot: each of its buttons runs a
//! `dukovo-lab` command with `--json` (`run --detach`, `status`, `stop`,
//! `done`, `results`, `runs`, `list`, `show`, `machines`, `grid`, `fleet`,
//! `findings`, `send`, `schedule`)
//! and shows the answer,
//! and every answer names the command it ran. So whatever a person does
//! on the page, an agent can do with the same commands, and the page can
//! never drift from them.
//!
//! The page is for the lab PC alone, and guarded as such:
//!
//! - It listens on 127.0.0.1 only, so no other machine can reach it.
//! - It answers only requests addressed to `127.0.0.1:<port>` or
//!   `localhost:<port>`, so a web page elsewhere cannot reach it by
//!   pointing a name of its own at 127.0.0.1 (DNS rebinding).
//! - Each start makes a new random key. The address `ui` prints carries
//!   it once; the page trades it for a cookie (SameSite=Strict,
//!   HttpOnly), and every request needs that cookie. So a web page in the
//!   same browser gets nothing without the printed address. (Opening the
//!   browser passes it the address as an argument, which other accounts
//!   on the PC can see while it runs: on a PC with other accounts, use
//!   `--no-open`; docs/runner-page.md says so.)
//! - Actions are POSTs that need a header a cross-site form cannot send.
//! - It serves its own page, the commands' answers, and files inside
//!   results bundles; nothing else on the PC. The lab key is never in a
//!   bundle, so the page can never hand it out.
//!
//! `--share <address>` adds a second listener, for a phone, on one
//! address of this PC (its Tailscale one: only the owner's own devices
//! reach that). It serves the same page read only: it has a key of its
//! own, in a cookie of its own, answers only to its own address, serves
//! GET requests alone and refuses every other method with 403, so the
//! page's actions, which are POSTs, cannot be made through it even with
//! its key. The page is told it is read only (`read_only` in
//! `/api/page`) and shows no action buttons. The full page's key opens
//! nothing there, and the share key opens nothing on the full page.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Value, json};

use crate::http::{Request, Response, read_request, write_response};
use crate::machines::{is_machine_ref, is_plain_name};
use crate::{Arguments, Error, findings, notify, send, store};

/// The port `ui` listens on unless told otherwise.
const DEFAULT_PORT: u16 = 7420;

/// The page's cookie, which carries its key, and the read-only listener's,
/// which carries its own: both can live in one browser.
const COOKIE: &str = "dukovo_lab";
const SHARE_COOKIE: &str = "dukovo_lab_share";

/// The page and what it loads, built into the program.
const PAGE_HTML: &str = include_str!("ui/page.html");
const PAGE_CSS: &str = include_str!("ui/page.css");
const PAGE_JS: &str = include_str!("ui/page.js");

/// Sent with every answer: nothing loads from elsewhere, nothing is kept
/// by the browser's cache, nothing frames the page.
const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("Cache-Control", "no-store"),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
];

/// What the server knows. A read-only listener is served by a copy of the
/// full page's, with a key, a cookie and a name of its own.
#[derive(Clone)]
struct Page {
    /// The `Host` values this listener answers to: its address and port.
    names: Vec<String>,
    key: String,
    cookie: &'static str,
    /// Whether this listener serves GET requests alone.
    read_only: bool,
    /// The configuration folder, where `notify.toml` is.
    config: PathBuf,
    /// This program, which the page's commands run.
    program: PathBuf,
    /// The folder options every command gets, with absolute paths.
    folders: Vec<OsString>,
    store: PathBuf,
    /// The lab-results clone that Send commits to.
    results: PathBuf,
    /// The image under test and its build, which runs from the page use.
    image: Option<PathBuf>,
    build: Option<String>,
    /// The Linux kit runs from the page hold Dukovo to, when given.
    linux: Option<PathBuf>,
    /// The further Linux kits runs from the page are given, by name.
    kits: BTreeMap<String, PathBuf>,
    /// The red-team kit runs from the page attack from, when given.
    redteam: Option<PathBuf>,
    /// The console's fonts, the browser kit and the install stick and DVD
    /// runs from the page use, when given.
    fonts: Option<PathBuf>,
    browsers: Option<PathBuf>,
    stick: Option<PathBuf>,
    dvd: Option<PathBuf>,
    /// Dukovo's ob, which holds the music CDs of runs from the page in
    /// QEMU, when given.
    ob: Option<PathBuf>,
    /// When the image was made, as the page opened: a later one is a new
    /// build, which `build` no longer names.
    image_made: Option<SystemTime>,
}

/// Serves the page until the process is stopped (Ctrl+C). Runs started
/// from the page carry on without it.
pub fn serve(arguments: &Arguments) -> Result<u8, Error> {
    // Broken test or machine files stop the page here, not on its first
    // request.
    let tests = arguments.load_tests()?;
    arguments.load_presets(&tests)?;
    arguments.load_machines()?;
    let absolute = |path: PathBuf| -> Result<PathBuf, Error> {
        std::path::absolute(&path).map_err(|err| Error::Usage(format!("{}: {err}", path.display())))
    };
    let store = absolute(arguments.store_dir()?)?;
    let mut folders = vec![
        "--tests".into(),
        absolute(arguments.tests_dir())?.into(),
        "--config".into(),
        absolute(arguments.config_dir()?)?.into(),
        "--store".into(),
        store.clone().into(),
    ];
    let results = absolute(send::clone_dir(&store, arguments.results.as_deref()))?;
    if arguments.results.is_some() {
        folders.extend(["--results".into(), results.clone().into()]);
    }
    let image = match &arguments.image {
        Some(image) if !image.is_file() => {
            return Err(Error::Usage(format!("the image {} does not exist", image.display())));
        }
        Some(image) => Some(absolute(image.clone())?),
        None => None,
    };
    let linux = match &arguments.linux {
        Some(dir) => {
            crate::bench::Kit::read(dir).map_err(Error::Usage)?;
            Some(absolute(dir.clone())?)
        }
        None => None,
    };
    let mut kits = BTreeMap::new();
    for (name, dir) in &arguments.kits {
        crate::read_named_kit(name, dir)?;
        kits.insert(name.clone(), absolute(dir.clone())?);
    }
    let redteam = match &arguments.redteam {
        Some(dir) => {
            crate::redteam::RedteamKit::read(dir).map_err(Error::Usage)?;
            Some(absolute(dir.clone())?)
        }
        None => None,
    };
    let fonts = match &arguments.fonts {
        Some(dir) => {
            crate::screen::Font::read_dir(dir).map_err(Error::Usage)?;
            Some(absolute(dir.clone())?)
        }
        None => None,
    };
    let browsers = match &arguments.browsers {
        Some(browsers) if !browsers.is_dir() => {
            return Err(Error::Usage(format!(
                "the browser kit {} does not exist",
                browsers.display()
            )));
        }
        Some(browsers) => Some(absolute(browsers.clone())?),
        None => None,
    };
    let stick = match &arguments.stick {
        Some(stick) if !stick.is_file() => {
            return Err(Error::Usage(format!(
                "the install stick {} does not exist",
                stick.display()
            )));
        }
        Some(stick) => Some(absolute(stick.clone())?),
        None => None,
    };
    let dvd = match &arguments.dvd {
        Some(dvd) if !dvd.is_file() => {
            return Err(Error::Usage(format!("the install DVD {} does not exist", dvd.display())));
        }
        Some(dvd) => Some(absolute(dvd.clone())?),
        None => None,
    };
    let ob = match &arguments.ob {
        Some(ob) if !ob.is_file() => {
            return Err(Error::Usage(format!("Dukovo's ob {} does not exist", ob.display())));
        }
        Some(ob) => Some(absolute(ob.clone())?),
        None => None,
    };
    let port = arguments.port.unwrap_or(DEFAULT_PORT);
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|err| {
        Error::Usage(format!(
            "cannot listen on 127.0.0.1:{port} ({err}); is the page already open? Pick another port with --port"
        ))
    })?;
    let port = listener.local_addr().map_err(|err| Error::Harness(err.to_string()))?.port();
    let page = Arc::new(Page {
        names: vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        key: new_key()?,
        cookie: COOKIE,
        read_only: false,
        config: absolute(arguments.config_dir()?)?,
        program: std::env::current_exe()
            .map_err(|err| Error::Harness(format!("finding this program: {err}")))?,
        folders,
        image_made: image.as_deref().and_then(modified),
        store,
        results,
        image,
        build: arguments.build.clone(),
        linux,
        kits,
        redteam,
        fonts,
        browsers,
        stick,
        dvd,
        ob,
    });
    let address = format!("http://127.0.0.1:{port}/?key={}", page.key);
    let shared = match &arguments.share {
        Some(share) => Some(share_page(&page, share, port, arguments.new_share_key)?),
        None => None,
    };
    let share_address = shared
        .as_ref()
        .map(|(page, _)| format!("http://{}/?key={}#phone", page.names[0], page.key));
    if arguments.json {
        println!(
            "{}",
            json!({ "event": "ui-started", "address": address, "port": port, "share": share_address })
        );
    } else {
        println!("The runner page is at {address}");
        println!("Only this PC can open it. Ctrl+C closes it; runs carry on without it.");
        if page.image.is_none() {
            println!("No --image was given, so the page cannot start runs; `ob lab ui` gives one.");
        }
        if let Some(share_address) = &share_address {
            println!("The phone view is at {share_address}");
            println!(
                "It is read only, and its key is not the page's. Share it only over Tailscale: anyone who reaches that address with its key can read the lab's status."
            );
        }
    }
    if !arguments.no_open
        && (std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some())
    {
        let _ = Command::new("xdg-open")
            .arg(&address)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    if let Some((shared, listener)) = shared {
        let shared = Arc::new(shared);
        std::thread::spawn(move || accept(&listener, &shared));
    }
    accept(&listener, &page);
    Ok(0)
}

/// Answers each connection on `listener`, one thread for each.
fn accept(listener: &TcpListener, page: &Arc<Page>) {
    for stream in listener.incoming().flatten() {
        let page = Arc::clone(page);
        std::thread::spawn(move || page.answer(&stream));
    }
}

/// The read-only copy of `page` for `--share <share>`, with the listener
/// it serves on: `share` on the page's port.
fn share_page(
    page: &Page,
    share: &str,
    port: u16,
    renew: bool,
) -> Result<(Page, TcpListener), Error> {
    let ip: IpAddr = share.parse().map_err(|_| {
        Error::Usage(format!(
            "--share takes an IP address of this PC, such as its Tailscale one, not \"{share}\""
        ))
    })?;
    // 0.0.0.0 and :: are every network at once, a LAN or the internet too.
    if ip.is_unspecified() {
        return Err(Error::Usage(format!(
            "--share {share} would listen on every network; give one address, the lab PC's Tailscale one"
        )));
    }
    let at = SocketAddr::new(ip, port);
    let listener = TcpListener::bind(at).map_err(|err| {
        Error::Usage(format!(
            "cannot listen on {at} for --share ({err}); give an address this PC has, and a --port that is free on it"
        ))
    })?;
    if !ip.is_loopback() && !tailscale(ip) {
        eprintln!(
            "warning: {ip} is not a Tailscale address, so anyone on its network who learns the key can read the lab's status"
        );
    }
    let shared = Page {
        names: vec![at.to_string()],
        key: share_key(&page.config, renew)?,
        cookie: SHARE_COOKIE,
        read_only: true,
        ..page.clone()
    };
    Ok((shared, listener))
}

/// Whether `ip` is in the range Tailscale gives its devices: 100.64.0.0/10
/// or fd7a:115c:a1e0::/48.
fn tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 0x40,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// The read-only listener's key, kept in `share_key` in the configuration
/// folder (readable by its owner alone, as the lab key is) so that the
/// `link` of notify.toml still opens the page after `ui` restarts. `renew`
/// replaces it, for when a link has leaked.
fn share_key(config: &Path, renew: bool) -> Result<String, Error> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = config.join("share_key");
    if !renew && let Ok(text) = fs::read_to_string(&file) {
        let key = text.trim();
        if key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(key.to_string());
        }
        return Err(Error::Usage(format!(
            "{} is not a key `ui` made: delete it, or give --new-share-key, to make a new one",
            file.display()
        )));
    }
    let key = new_key()?;
    let written = fs::create_dir_all(config).and_then(|()| {
        // Removed first: the mode of an existing file is not changed by a write.
        let _ = fs::remove_file(&file);
        fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)
    });
    written
        .and_then(|mut out| out.write_all(key.as_bytes()))
        .map_err(|err| Error::Harness(format!("writing {}: {err}", file.display())))?;
    Ok(key)
}

/// A new random key: 128 bits from the system's random source.
fn new_key() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .map_err(|err| Error::Harness(format!("reading /dev/urandom for the page's key: {err}")))?;
    Ok(bytes.iter().fold(String::new(), |mut key, byte| {
        key.push_str(&format!("{byte:02x}"));
        key
    }))
}

/// Whether two strings are the same, taking as long whatever they hold.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

impl Page {
    fn answer(&self, stream: &TcpStream) {
        let mut response = match read_request(stream) {
            Ok(request) => self.route(&request),
            Err(err) => Response::text(400, &err),
        };
        for &(name, value) in SECURITY_HEADERS {
            response.headers.push((name, value.into()));
        }
        write_response(stream, &response);
    }

    /// The names this page answers to.
    fn our_host(&self, host: &str) -> bool {
        self.names.iter().any(|name| name == host)
    }

    fn route(&self, request: &Request) -> Response {
        if !request.header("host").is_some_and(|host| self.our_host(host)) {
            return Response::text(
                421,
                &format!("This page answers only to {}.", self.names.join(" and ")),
            );
        }
        // Every action is a POST, and a read-only address takes none.
        if self.read_only && request.method != "GET" {
            return Response::text(
                403,
                "This address is read only: it shows the lab's status and takes no actions.",
            );
        }
        // The printed address: trade its key for the cookie, and drop the
        // key from the address bar.
        if request.method == "GET"
            && request.path == "/"
            && let Some(key) = request.query("key")
        {
            if !same(key, &self.key) {
                return Response::text(
                    403,
                    "That key is old: `dukovo-lab ui` makes a new one each time it starts.",
                );
            }
            return Response::text(303, "").with("Location", "/").with(
                "Set-Cookie",
                format!("{}={}; HttpOnly; SameSite=Strict; Path=/", self.cookie, self.key),
            );
        }
        if !request.cookie(self.cookie).is_some_and(|key| same(key, &self.key)) {
            return Response::text(
                403,
                "Open the address `dukovo-lab ui` printed: it carries this page's key.",
            );
        }
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/") => Response::new(200, "text/html; charset=utf-8", PAGE_HTML),
            ("GET", "/page.css") => Response::new(200, "text/css; charset=utf-8", PAGE_CSS),
            ("GET", "/page.js") => Response::new(200, "text/javascript; charset=utf-8", PAGE_JS),
            ("GET", "/api/page") => Response::json(
                200,
                &json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "build": self.build,
                    "image": self.image,
                    "can_run": self.image.is_some(),
                    // Send needs a lab-results clone (docs/sending.md).
                    "can_send": self.results.join(".git").exists(),
                    "results": self.results,
                    // A read-only page shows no action buttons.
                    "read_only": self.read_only,
                    // The phone view says whether a notice is set up; the
                    // topic itself never leaves the PC through the page.
                    "notify": notify::is_set_up(&self.config),
                }),
            ),
            ("GET", "/api/list") => self.command(&["list"]),
            ("GET", "/api/machines") => self.command(&["machines"]),
            ("GET", "/api/grid") => self.command(&["grid"]),
            ("GET", "/api/fleet") => self.command(&["fleet"]),
            ("GET", "/api/test") => match request.query("id") {
                Some(id) if plain_test(id) => self.command(&["show", id]),
                _ => bad("which test?"),
            },
            ("GET", "/api/runs") => self.command(&["runs", "--limit", "20"]),
            ("GET", "/api/schedules") => self.command(&["schedule"]),
            ("GET", "/api/findings") => match request.query("run") {
                None => self.command(&["findings", "--all"]),
                Some(id) if store::valid_run_id(id) => self.command(&["findings", "--run", id]),
                Some(_) => bad("not a run id"),
            },
            ("GET", "/api/status" | "/api/results") => {
                let command = request.path.trim_start_matches("/api/");
                match request.query("run") {
                    None => self.command(&[command]),
                    Some(id) if store::valid_run_id(id) => self.command(&[command, id]),
                    Some(_) => bad("not a run id"),
                }
            }
            ("POST", path) if path.starts_with("/api/") => {
                if !self.trusted_post(request) {
                    return Response::text(403, "Actions come from the runner page only.");
                }
                let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
                    return bad("the body is not JSON");
                };
                match path {
                    "/api/run" => self.start_run(&body),
                    "/api/stop" => match run_id(&body) {
                        Some(id) => self.command(&["stop", id]),
                        None => bad("which run?"),
                    },
                    "/api/done" => match (run_id(&body), body["machine"].as_str()) {
                        (Some(id), Some(machine)) if is_plain_name(machine) => {
                            self.command(&["done", id, "--machine", machine])
                        }
                        _ => bad("which run and machine?"),
                    },
                    "/api/send" => self.send(&body),
                    "/api/findings" => self.change_finding(&body),
                    "/api/schedules" => self.change_schedule(&body),
                    _ => Response::text(404, "No such action."),
                }
            }
            ("GET", path) if path.starts_with("/files/") => self.bundle_file(path),
            ("GET", _) => Response::text(404, "Not here."),
            _ => Response::text(405, "The page only reads with GET and acts with POST."),
        }
    }

    /// Whether a POST comes from this page: it carries the header the
    /// page's script adds, which a form on another site cannot, and, if
    /// the browser names where it came from, it is this page.
    fn trusted_post(&self, request: &Request) -> bool {
        let from_page = request.header("x-dukovo-lab") == Some("1");
        let origin_ok = request.header("origin").is_none_or(|origin| {
            origin.strip_prefix("http://").is_some_and(|host| self.our_host(host))
        });
        from_page && origin_ok
    }

    /// Starts a run from the page: `run --detach` with the page's image.
    fn start_run(&self, body: &Value) -> Response {
        let Some(image) = &self.image else {
            return bad("the page has no image to test: open it with `ob lab ui`");
        };
        // Runs say which build they tested; a page left open across a
        // rebuild would name the old one.
        if modified(image) != self.image_made {
            return bad(
                "the image was rebuilt after this page opened, so the page no longer knows its build: close the page (Ctrl+C) and open it again with `ob lab ui`",
            );
        }
        let strings = |field: &str| -> Option<Vec<String>> {
            body[field].as_array().map(|items| {
                items.iter().filter_map(|item| item.as_str().map(String::from)).collect()
            })
        };
        let mut args: Vec<String> = vec!["run".into(), "--detach".into()];
        if let Some(preset) = body["preset"].as_str() {
            if !is_plain_name(preset) {
                return bad("not a preset name");
            }
            args.extend(["--preset".into(), preset.into()]);
        } else {
            let tests = strings("tests").unwrap_or_default();
            if tests.is_empty() || !tests.iter().all(|test| plain_test(test)) {
                return bad("pick tests to run");
            }
            args.extend(tests);
        }
        let machines = strings("machines").unwrap_or_default();
        if machines.is_empty() || !machines.iter().all(|machine| is_machine_ref(machine)) {
            return bad("pick machines to run on");
        }
        args.extend(["--machine".into(), machines.join(",")]);
        args.extend(["--image".into(), image.display().to_string()]);
        if let Some(linux) = &self.linux {
            args.extend(["--linux".into(), linux.display().to_string()]);
        }
        for (name, dir) in &self.kits {
            args.extend(["--kit".into(), format!("{name}={}", dir.display())]);
        }
        if let Some(redteam) = &self.redteam {
            args.extend(["--redteam".into(), redteam.display().to_string()]);
        }
        if let Some(fonts) = &self.fonts {
            args.extend(["--fonts".into(), fonts.display().to_string()]);
        }
        if let Some(browsers) = &self.browsers {
            args.extend(["--browsers".into(), browsers.display().to_string()]);
        }
        if let Some(stick) = &self.stick {
            args.extend(["--stick".into(), stick.display().to_string()]);
        }
        if let Some(dvd) = &self.dvd {
            args.extend(["--dvd".into(), dvd.display().to_string()]);
        }
        if let Some(ob) = &self.ob {
            args.extend(["--ob".into(), ob.display().to_string()]);
        }
        if let Some(build) = &self.build {
            args.extend(["--build".into(), build.clone()]);
        }
        if body["with_person"].as_bool() == Some(true) {
            args.push("--with-person".into());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.command(&args)
    }

    /// Sends to lab-results: `{"findings": [ids]}`, `{"run": id}` (a run
    /// and its findings) or `{"all": true}` (every finding not sent yet).
    fn send(&self, body: &Value) -> Response {
        let mut args: Vec<&str> = vec!["send"];
        if body["all"].as_bool() == Some(true) {
            args.push("--all");
        } else if let Some(id) = run_id(body) {
            args.extend(["--run", id]);
        } else {
            let ids: Vec<&str> = body["findings"]
                .as_array()
                .map(|ids| ids.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if ids.is_empty() || !ids.iter().all(|id| findings::valid_id(id)) {
                return bad("which findings?");
            }
            args.extend(ids);
        }
        self.command(&args)
    }

    /// Says a finding is not a bug, with an optional note, or reopens it, or
    /// gives it a class: `{"finding": id, "not_a_bug": true, "note": text}`,
    /// `{"finding": id, "reopen": true}` or `{"finding": id, "class": c}`,
    /// where `c` is a class or `auto`.
    fn change_finding(&self, body: &Value) -> Response {
        let Some(id) = body["finding"].as_str().filter(|id| findings::valid_id(id)) else {
            return bad("which finding?");
        };
        if body["reopen"].as_bool() == Some(true) {
            return self.command(&["findings", id, "--reopen"]);
        }
        if let Some(class) = body["class"].as_str() {
            let known = class == "auto" || findings::Class::parse(class).is_some();
            return if known {
                self.command(&["findings", id, "--class", class])
            } else {
                bad("not a class: lab, dukovo, flaky, known, test or auto")
            };
        }
        if body["not_a_bug"].as_bool() != Some(true) {
            return bad("say not_a_bug, reopen or a class");
        }
        // One line, kept short: it shows in lists and in lab-results.
        let note =
            body["note"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        if note.chars().count() > 500 {
            return bad("keep the note under 500 characters");
        }
        if note.is_empty() {
            self.command(&["findings", id, "--not-a-bug"])
        } else {
            self.command(&["findings", id, "--not-a-bug", "--note", &note])
        }
    }

    /// Makes, changes or starts a schedule: `{"save": {...}}`, or
    /// `{"remove" | "pause" | "resume" | "start": name}`. A save holds
    /// what `schedule save` takes: name, title, preset or tests or all,
    /// machines, at and days or each_build, and send.
    fn change_schedule(&self, body: &Value) -> Response {
        for action in ["remove", "pause", "resume", "start"] {
            if let Some(name) = body[action].as_str() {
                if !is_plain_name(name) {
                    return bad("not a schedule name");
                }
                return self.command(&["schedule", action, name]);
            }
        }
        let save = &body["save"];
        let Some(name) = save["name"].as_str().filter(|name| is_plain_name(name)) else {
            return bad("give the schedule a name: lowercase letters, digits and dashes");
        };
        let strings = |field: &str| -> Vec<String> {
            save[field]
                .as_array()
                .map(|items| {
                    items.iter().filter_map(|item| item.as_str().map(String::from)).collect()
                })
                .unwrap_or_default()
        };
        let mut args: Vec<String> = vec!["schedule".into(), "save".into(), name.into()];
        if let Some(preset) = save["preset"].as_str() {
            if !is_plain_name(preset) {
                return bad("not a preset name");
            }
            args.extend(["--preset".into(), preset.into()]);
        } else if save["all"].as_bool() == Some(true) {
            args.push("--all".into());
        } else {
            let tests = strings("tests");
            if tests.is_empty() || !tests.iter().all(|test| plain_test(test)) {
                return bad("pick what the schedule runs");
            }
            args.extend(tests);
        }
        let machines = strings("machines");
        if machines.is_empty() || !machines.iter().all(|machine| is_machine_ref(machine)) {
            return bad("pick the machines the schedule runs on");
        }
        args.extend(["--machine".into(), machines.join(",")]);
        if save["each_build"].as_bool() == Some(true) {
            args.push("--each-build".into());
        } else {
            let Some(at) = save["at"].as_str() else { return bad("give the time it runs") };
            // A time and day names only; `schedule save` checks them again.
            let time = |text: &str| {
                text.len() == 5 && text.chars().all(|c| c.is_ascii_digit() || c == ':')
            };
            let days = strings("days");
            if !time(at) || !days.iter().all(|day| day.len() == 3 && is_plain_name(day)) {
                return bad("not a time or days");
            }
            args.extend(["--at".into(), at.into()]);
            if !days.is_empty() {
                args.extend(["--days".into(), days.join(",")]);
            }
        }
        args.push(if save["send"].as_bool() == Some(false) { "--hold" } else { "--send" }.into());
        if let Some(title) = save["title"].as_str() {
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.chars().count() > 80 {
                return bad("keep the title under 80 characters");
            }
            if !title.is_empty() {
                args.extend(["--title".into(), title]);
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.command(&args)
    }

    /// Runs `dukovo-lab <args> --json` and answers with what it printed,
    /// the command, and its exit status.
    fn command(&self, args: &[&str]) -> Response {
        let output = Command::new(&self.program)
            .args(&self.folders)
            .arg("--json")
            .args(args)
            .stdin(Stdio::null())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(err) => return Response::text(500, &format!("running dukovo-lab: {err}")),
        };
        // Each command prints one JSON object; the last line is its answer.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let answer = stdout
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .unwrap_or(Value::Null);
        let shown: Vec<String> = args.iter().map(|arg| shell_word(arg)).collect();
        Response::json(
            200,
            &json!({
                "command": format!("dukovo-lab {} --json", shown.join(" ")),
                "exit": output.status.code(),
                "answer": answer,
            }),
        )
    }

    /// A file inside a results bundle: `/files/<run id>/<path>`.
    fn bundle_file(&self, path: &str) -> Response {
        let rest = path.trim_start_matches("/files/");
        let Some((id, relative)) = rest.split_once('/') else { return not_found() };
        if !store::valid_run_id(id) {
            return not_found();
        }
        let relative = Path::new(relative);
        // Plain names only, under the bundle's own folders and files.
        let plain = relative.components().all(|part| matches!(part, Component::Normal(_)));
        let first = relative.components().next().and_then(|part| part.as_os_str().to_str());
        let allowed = matches!(
            first,
            Some("logs" | "screenshots" | "run.json" | "results.json" | "events.jsonl")
        );
        if !plain || !allowed {
            return not_found();
        }
        let bundle = store::bundle_dir(&self.store, id);
        // Links inside a bundle must not lead out of it.
        let (Ok(root), Ok(file)) =
            (fs::canonicalize(&bundle), fs::canonicalize(bundle.join(relative)))
        else {
            return not_found();
        };
        if !file.starts_with(&root) || !file.is_file() {
            return not_found();
        }
        let content_type = match file.extension().and_then(|ext| ext.to_str()) {
            Some("png") => "image/png",
            Some("json") => "application/json",
            Some("log" | "jsonl" | "txt") => "text/plain; charset=utf-8",
            _ => "application/octet-stream",
        };
        match fs::read(&file) {
            Ok(bytes) => Response::new(200, content_type, bytes),
            Err(_) => not_found(),
        }
    }
}

/// When the file at `path` last changed.
fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|metadata| metadata.modified()).ok()
}

fn bad(why: &str) -> Response {
    Response::json(400, &json!({ "error": why }))
}

fn not_found() -> Response {
    Response::text(404, "Not here.")
}

/// Whether `test` is a test id or a category as commands take them: a
/// category and a name, never an option.
fn plain_test(test: &str) -> bool {
    test.split('/').all(is_plain_name) && test.split('/').count() <= 2
}

fn run_id(body: &Value) -> Option<&str> {
    body["run"].as_str().filter(|id| store::valid_run_id(id))
}

/// `word` as a shell would need it, for showing commands.
fn shell_word(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./,=:+".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn page(store: &Path) -> Page {
        Page {
            names: vec!["127.0.0.1:7420".into(), "localhost:7420".into()],
            key: "k".repeat(32),
            cookie: COOKIE,
            read_only: false,
            config: store.join("config"),
            program: "/bin/false".into(),
            folders: Vec::new(),
            store: store.to_path_buf(),
            results: store.join("lab-results"),
            image: None,
            build: None,
            linux: None,
            kits: BTreeMap::new(),
            redteam: None,
            fonts: None,
            browsers: None,
            stick: None,
            dvd: None,
            ob: None,
            image_made: None,
        }
    }

    /// A POST from the page itself.
    fn post(page: &Page, path: &str, body: &str) -> Response {
        let mut request = get(path, "127.0.0.1:7420", Some(&page.key));
        request.method = "POST".into();
        request.headers.push(("x-dukovo-lab".into(), "1".into()));
        request.body = body.as_bytes().to_vec();
        page.route(&request)
    }

    /// The command a page action ran, from its answer.
    fn command_of(response: &Response) -> String {
        let answer: Value = serde_json::from_slice(&response.body).unwrap();
        answer["command"].as_str().unwrap_or_default().to_string()
    }

    fn get(path: &str, host: &str, cookie: Option<&str>) -> Request {
        let mut headers = vec![("host".to_string(), host.to_string())];
        if let Some(cookie) = cookie {
            headers.push(("cookie".into(), format!("{COOKIE}={cookie}")));
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let query = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        Request { method: "GET".into(), path: path.into(), query, headers, body: Vec::new() }
    }

    #[test]
    fn answers_only_its_own_address_with_its_key() {
        let store = TempDir::new("ui-guard");
        let page = page(store.path());
        let key = page.key.clone();
        let host = "127.0.0.1:7420";
        assert_eq!(page.route(&get("/", "evil.example:7420", Some(&key))).status, 421);
        assert_eq!(page.route(&get("/", host, None)).status, 403);
        assert_eq!(page.route(&get("/", host, Some("wrong"))).status, 403);
        let entry = page.route(&get(&format!("/?key={key}"), host, None));
        assert_eq!(entry.status, 303);
        assert!(entry.headers.iter().any(|(name, value)| *name == "Set-Cookie"
            && value.contains("SameSite=Strict")
            && value.contains("HttpOnly")));
        assert_eq!(page.route(&get("/", "localhost:7420", Some(&key))).status, 200);

        // An action without the page's header, or from another site.
        let mut post = get("/api/stop", host, Some(&key));
        post.method = "POST".into();
        post.body = br#"{"run":"20261107-153012-4f2a"}"#.to_vec();
        assert_eq!(page.route(&post).status, 403);
        post.headers.push(("x-dukovo-lab".into(), "1".into()));
        post.headers.push(("origin".into(), "http://evil.example".into()));
        assert_eq!(page.route(&post).status, 403);
    }

    #[test]
    fn sends_and_marks_findings_only_by_their_ids() {
        let store = TempDir::new("ui-findings");
        let page = page(store.path());
        let id = "f-3a9c51d2e07b";
        let sent = post(&page, "/api/send", &format!(r#"{{"findings":["{id}"]}}"#));
        assert_eq!(command_of(&sent), format!("dukovo-lab send {id} --json"));
        let run = post(&page, "/api/send", r#"{"run":"20261107-153012-4f2a"}"#);
        assert_eq!(command_of(&run), "dukovo-lab send --run 20261107-153012-4f2a --json");
        // Anything else that would read as an option or a path is refused.
        for body in [r#"{"findings":["--all"]}"#, r#"{"findings":[]}"#, r#"{"run":"../x"}"#] {
            assert_eq!(post(&page, "/api/send", body).status, 400, "{body}");
        }
        let marked = post(
            &page,
            "/api/findings",
            &format!(r#"{{"finding":"{id}","not_a_bug":true,"note":"the cable\nwas out"}}"#),
        );
        assert_eq!(
            command_of(&marked),
            format!("dukovo-lab findings {id} --not-a-bug --note 'the cable was out' --json")
        );
        let classed =
            post(&page, "/api/findings", &format!(r#"{{"finding":"{id}","class":"flaky"}}"#));
        assert_eq!(command_of(&classed), format!("dukovo-lab findings {id} --class flaky --json"));
        let auto = post(&page, "/api/findings", &format!(r#"{{"finding":"{id}","class":"auto"}}"#));
        assert_eq!(command_of(&auto), format!("dukovo-lab findings {id} --class auto --json"));
        for class in ["--all", "other", ""] {
            let body = format!(r#"{{"finding":"{id}","class":"{class}"}}"#);
            assert_eq!(post(&page, "/api/findings", &body).status, 400, "{class}");
        }
        let reopened =
            post(&page, "/api/findings", &format!(r#"{{"finding":"{id}","reopen":true}}"#));
        assert_eq!(command_of(&reopened), format!("dukovo-lab findings {id} --reopen --json"));
        assert_eq!(post(&page, "/api/findings", r#"{"finding":"-x","reopen":true}"#).status, 400);
        let long = format!(r#"{{"finding":"{id}","not_a_bug":true,"note":"{}"}}"#, "x".repeat(501));
        assert_eq!(post(&page, "/api/findings", &long).status, 400);
    }

    #[test]
    fn reads_the_grid_the_fleet_and_one_test_only_by_plain_names() {
        let store = TempDir::new("ui-reads");
        let page = page(store.path());
        let key = page.key.clone();
        let fetch = |path: &str| page.route(&get(path, "127.0.0.1:7420", Some(&key)));
        assert_eq!(command_of(&fetch("/api/grid")), "dukovo-lab grid --json");
        assert_eq!(command_of(&fetch("/api/fleet")), "dukovo-lab fleet --json");
        assert_eq!(
            command_of(&fetch("/api/test?id=boot/ready")),
            "dukovo-lab show boot/ready --json"
        );
        for path in ["/api/test", "/api/test?id=--all", "/api/test?id=a/b/c", "/api/test?id="] {
            assert_eq!(fetch(path).status, 400, "{path}");
        }
    }

    #[test]
    fn makes_schedules_only_from_plain_names_and_times() {
        let store = TempDir::new("ui-schedules");
        let page = page(store.path());
        let saved = post(
            &page,
            "/api/schedules",
            r#"{"save":{"name":"nightly","title":"Full run","preset":"full","machines":["qemu","optiplex"],"at":"01:00","days":["sun"],"send":false}}"#,
        );
        assert_eq!(
            command_of(&saved),
            "dukovo-lab schedule save nightly --preset full --machine qemu,optiplex --at 01:00 --days sun --hold --title 'Full run' --json"
        );
        let each = post(
            &page,
            "/api/schedules",
            r#"{"save":{"name":"quick","tests":["boot","drivers/link-pull"],"machines":["qemu"],"each_build":true}}"#,
        );
        assert_eq!(
            command_of(&each),
            "dukovo-lab schedule save quick boot drivers/link-pull --machine qemu --each-build --send --json"
        );
        let started = post(&page, "/api/schedules", r#"{"start":"nightly"}"#);
        assert_eq!(command_of(&started), "dukovo-lab schedule start nightly --json");
        for body in [
            r#"{"start":"--all"}"#,
            r#"{"save":{"name":"-x","all":true,"machines":["qemu"],"each_build":true}}"#,
            r#"{"save":{"name":"x","tests":["--all"],"machines":["qemu"],"each_build":true}}"#,
            r#"{"save":{"name":"x","all":true,"machines":[],"each_build":true}}"#,
            r#"{"save":{"name":"x","all":true,"machines":["qemu"],"at":"--now"}}"#,
            r#"{"save":{"name":"x","all":true,"machines":["qemu"],"at":"01:00","days":["--x"]}}"#,
            r#"{"save":{"name":"x","all":true,"machines":["qemu"]}}"#,
        ] {
            assert_eq!(post(&page, "/api/schedules", body).status, 400, "{body}");
        }
    }

    #[test]
    fn serves_bundle_files_and_nothing_else() {
        let store = TempDir::new("ui-files");
        let page = page(store.path());
        let key = page.key.clone();
        let id = "20261107-153012-4f2a";
        let bundle = store::bundle_dir(store.path(), id);
        fs::create_dir_all(bundle.join("logs/qemu")).unwrap();
        fs::write(bundle.join("logs/qemu/boot-a.log"), "booted\n").unwrap();
        fs::write(store.path().join("secret"), "lab key").unwrap();
        let fetch = |path: &str| page.route(&get(path, "127.0.0.1:7420", Some(&key)));
        let log = fetch(&format!("/files/{id}/logs/qemu/boot-a.log"));
        assert_eq!((log.status, log.body.as_slice()), (200, b"booted\n".as_slice()));
        for path in [
            format!("/files/{id}/../../../secret"),
            format!("/files/{id}/logs/../../../../secret"),
            format!("/files/{id}/other/file"),
            "/files/..%2f/secret".to_string(),
            "/files/x/logs/qemu/boot-a.log".to_string(),
        ] {
            assert_eq!(fetch(&path).status, 404, "{path}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(store.path().join("secret"), bundle.join("logs/link.log"))
                .unwrap();
            assert_eq!(fetch(&format!("/files/{id}/logs/link.log")).status, 404);
        }
    }

    #[test]
    fn a_rebuilt_image_is_not_run_under_the_old_build_s_name() {
        let store = TempDir::new("ui-rebuilt");
        let image = store.write("dukovo-lab.img", "build one");
        let mut page = page(store.path());
        page.image = Some(image.clone());
        page.image_made = modified(&image);
        let body = json!({ "tests": ["boot/ready"], "machines": ["qemu"] });
        // As made when the page opened: the run starts (here /bin/false
        // stands in for dukovo-lab, so the answer is its exit status).
        assert_eq!(page.start_run(&body).status, 200);
        // Rebuilt since: refused, with what to do.
        page.image_made = Some(SystemTime::UNIX_EPOCH);
        let refused = page.start_run(&body);
        assert_eq!(refused.status, 400);
        assert!(String::from_utf8_lossy(&refused.body).contains("open it again with `ob lab ui`"));
    }

    const SHARE_HOST: &str = "100.64.0.7:7420";

    /// The read-only listener's page, as `--share 100.64.0.7` makes it.
    fn shared(page: &Page) -> Page {
        Page {
            names: vec![SHARE_HOST.into()],
            key: "s".repeat(32),
            cookie: SHARE_COOKIE,
            read_only: true,
            ..page.clone()
        }
    }

    fn share_get(page: &Page, path: &str) -> Response {
        let mut request = get(path, SHARE_HOST, None);
        request.headers.push(("cookie".into(), format!("{SHARE_COOKIE}={}", page.key)));
        page.route(&request)
    }

    #[test]
    fn a_share_listener_refuses_every_post_even_with_its_key() {
        let store = TempDir::new("ui-share-post");
        let page = shared(&page(store.path()));
        let id = "f-3a9c51d2e07b";
        let run = "20261107-153012-4f2a";
        for (path, body) in [
            ("/api/run", r#"{"tests":["boot/ready"],"machines":["qemu"]}"#.to_string()),
            ("/api/stop", format!(r#"{{"run":"{run}"}}"#)),
            ("/api/done", format!(r#"{{"run":"{run}","machine":"qemu"}}"#)),
            ("/api/send", r#"{"all":true}"#.to_string()),
            ("/api/findings", format!(r#"{{"finding":"{id}","reopen":true}}"#)),
            ("/api/schedules", r#"{"start":"nightly"}"#.to_string()),
        ] {
            let mut request = get(path, SHARE_HOST, Some(&page.key));
            request.headers.retain(|(name, _)| name != "cookie");
            request.headers.push(("cookie".into(), format!("{SHARE_COOKIE}={}", page.key)));
            request.headers.push(("x-dukovo-lab".into(), "1".into()));
            request.headers.push(("origin".into(), format!("http://{SHARE_HOST}")));
            request.body = body.into_bytes();
            for method in ["POST", "PUT", "DELETE", "PATCH"] {
                request.method = method.into();
                assert_eq!(page.route(&request).status, 403, "{method} {path}");
            }
        }
    }

    #[test]
    fn a_share_listener_refuses_a_request_without_its_key_or_with_the_page_s() {
        let store = TempDir::new("ui-share-key");
        let full = page(store.path());
        let page = shared(&full);
        // No key, a wrong key, or the full page's key as the cookie or in
        // the printed address.
        assert_eq!(page.route(&get("/api/grid", SHARE_HOST, None)).status, 403);
        let wrong = get("/api/grid", SHARE_HOST, Some("wrong"));
        assert_eq!(page.route(&wrong).status, 403);
        for cookie in [COOKIE, SHARE_COOKIE] {
            let mut request = get("/api/grid", SHARE_HOST, None);
            request.headers.push(("cookie".into(), format!("{cookie}={}", full.key)));
            assert_eq!(page.route(&request).status, 403, "{cookie}");
        }
        let entry = |key: &str| page.route(&get(&format!("/?key={key}"), SHARE_HOST, None));
        assert_eq!(entry(&full.key).status, 403);
        // Its own key trades for a cookie of its own.
        let own = entry(&page.key);
        assert_eq!(own.status, 303);
        assert!(own.headers.iter().any(|(name, value)| *name == "Set-Cookie"
            && value.starts_with(&format!("{SHARE_COOKIE}={}", page.key))
            && value.contains("HttpOnly")));
        // Only its own address: not localhost, not the full page's.
        for host in ["127.0.0.1:7420", "localhost:7420", "evil.example:7420"] {
            let mut request = get("/api/grid", host, None);
            request.headers.push(("cookie".into(), format!("{SHARE_COOKIE}={}", page.key)));
            assert_eq!(page.route(&request).status, 421, "{host}");
        }
        // And the share key opens nothing on the full page.
        let mut request = get("/api/grid", "127.0.0.1:7420", None);
        request.headers.push(("cookie".into(), format!("{COOKIE}={}", page.key)));
        assert_eq!(full.route(&request).status, 403);
    }

    #[test]
    fn a_share_listener_serves_what_the_phone_view_reads() {
        let store = TempDir::new("ui-share-reads");
        let page = shared(&page(store.path()));
        assert_eq!(share_get(&page, "/").status, 200);
        assert_eq!(share_get(&page, "/page.js").status, 200);
        for (path, command) in [
            ("/api/grid", "dukovo-lab grid --json"),
            ("/api/fleet", "dukovo-lab fleet --json"),
            ("/api/status", "dukovo-lab status --json"),
            ("/api/runs", "dukovo-lab runs --limit 20 --json"),
            (
                "/api/status?run=20261107-153012-4f2a",
                "dukovo-lab status 20261107-153012-4f2a --json",
            ),
        ] {
            assert_eq!(command_of(&share_get(&page, path)), command, "{path}");
        }
        let about: Value = serde_json::from_slice(&share_get(&page, "/api/page").body).unwrap();
        assert_eq!(
            (about["read_only"].as_bool(), about["notify"].as_bool()),
            (Some(true), Some(false))
        );
        // The page keeps its CSP on this listener too.
        assert!(SECURITY_HEADERS.iter().any(|(name, _)| *name == "Content-Security-Policy"));
        // What no view reads is not served.
        assert_eq!(share_get(&page, "/api/run").status, 404);
    }

    #[test]
    fn the_full_page_says_it_is_not_read_only_and_whether_a_notice_is_set_up() {
        let store = TempDir::new("ui-notify-line");
        let page = page(store.path());
        let key = page.key.clone();
        let about = |page: &Page| -> Value {
            let reply = page.route(&get("/api/page", "127.0.0.1:7420", Some(&key)));
            serde_json::from_slice(&reply.body).unwrap()
        };
        assert_eq!(about(&page)["read_only"], false);
        assert_eq!(about(&page)["notify"], false);
        store.write("config/notify.toml", "ntfy = \"https://ntfy.sh/a-long-random-topic\"\n");
        let set_up = about(&page);
        assert_eq!(set_up["notify"], true);
        assert!(!set_up.to_string().contains("a-long-random-topic"));
    }

    #[test]
    fn shares_on_one_address_of_this_pc_and_knows_tailscale_s() {
        let store = TempDir::new("ui-share-address");
        let page = page(store.path());
        for share in ["0.0.0.0", "::", "not-an-address", "lab-pc.tailnet.ts.net"] {
            assert!(matches!(share_page(&page, share, 0, false), Err(Error::Usage(_))), "{share}");
        }
        let (shared, _listener) = share_page(&page, "127.0.0.1", 0, false).unwrap();
        assert!(shared.read_only);
        assert_eq!(shared.cookie, SHARE_COOKIE);
        assert_ne!(shared.key, page.key);
        assert!(tailscale("100.64.0.1".parse().unwrap()));
        assert!(tailscale("100.127.255.254".parse().unwrap()));
        assert!(tailscale("fd7a:115c:a1e0::1".parse().unwrap()));
        for other in ["100.63.0.1", "100.128.0.1", "192.168.1.5", "10.0.0.2", "8.8.8.8"] {
            assert!(!tailscale(other.parse().unwrap()), "{other}");
        }
    }

    #[test]
    fn the_share_key_is_kept_private_reused_and_replaced_on_request() {
        use std::os::unix::fs::PermissionsExt as _;
        let store = TempDir::new("ui-share-keep");
        let config = store.path().join("config");
        let first = share_key(&config, false).unwrap();
        let file = config.join("share_key");
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(share_key(&config, false).unwrap(), first);
        let second = share_key(&config, true).unwrap();
        assert_ne!(second, first);
        assert_eq!(share_key(&config, false).unwrap(), second);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&file, "junk").unwrap();
        assert!(
            matches!(share_key(&config, false), Err(Error::Usage(why)) if why.contains("--new-share-key"))
        );
        // Not the page's own key, which is new at each start.
        assert_ne!(second, page(store.path()).key);
    }

    #[test]
    fn shows_commands_as_a_shell_reads_them() {
        assert_eq!(shell_word("drivers/link-pull"), "drivers/link-pull");
        assert_eq!(shell_word("0.13.0 fd2a9e8"), "'0.13.0 fd2a9e8'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
    }
}
