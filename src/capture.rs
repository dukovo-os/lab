// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A machine's screen as a picture from an HDMI capture stick on the lab
//! PC (an MS2130 or any UVC stick), for plug machines that have no screen
//! of their own to dump.
//!
//! A UVC device cannot be read with `read()` and its ioctls need `unsafe`,
//! so the pictures come from `v4l2-ctl` (Mint: the `v4l-utils` package),
//! which streams raw YUYV frames to the lab on its output. A frame is
//! converted to RGB here and handed to screen.rs, which reads the console's
//! text from it allowing for the stick's [`NOISE`].
//!
//! The stream runs from the first picture or [`Capture::hold`] until the
//! stick is dropped. An MS2130 shows the machine a monitor only while it
//! streams, so the plug driver holds it from before the machine powers
//! on: a machine started without it finds no monitor and draws nothing.
//! The frames of a stream's first [`WARM_UP`] are passed over, as the
//! stick sends black ones while it finds the signal.
//!
//! When a picture fails, the error holds `v4l2-ctl`'s own last line, and
//! its whole output is in the stream's log. Running
//! `v4l2-ctl -d /dev/video0 --list-formats-ext` by hand lists what the
//! stick offers. Two sticks on one hub can refuse to stream at the same
//! moment, which is why a failed try is made once more.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::driver::real::run_bounded;
use crate::screen::{self, Image};

/// How far, in levels of brightness (0 to 255), a captured pixel may stray
/// from what the machine drew: the stick's conversion to YUYV and back
/// rounds, and its colour is shared by each pair of pixels.
pub const NOISE: u8 = 8;

/// How long `v4l2-ctl` is given to set the stick's format, and a stream
/// to give a picture.
const TRY_TIME: Duration =
    if cfg!(test) { Duration::from_millis(500) } else { Duration::from_secs(15) };

/// How long a failed try waits before the second.
const RETRY_PAUSE: Duration =
    if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(1) };

/// How long after a stream starts its frames are passed over: an MS2130
/// gives black ones for up to 2 s while it finds the signal.
const WARM_UP: Duration =
    if cfg!(test) { Duration::from_millis(100) } else { Duration::from_secs(3) };

/// The frame rate the stick is asked for. A picture is never more than a
/// tenth of a second old, and a 1920x1080 stream takes 41 MB/s of the
/// USB bus, not the 249 MB/s of 60 frames a second, which two sticks on
/// one hub could not share. The stick takes the rate it offers nearest.
const FRAME_RATE: u32 = 10;

/// How often a picture's wait looks for a new frame.
const POLL: Duration = Duration::from_millis(10);

/// The lowest luma a pixel has to count as lit in [`lit_share`]: black on
/// a stick is not 0 but 16 in limited range, and rounds up from there.
const LIT_LUMA: u8 = 32;

/// A capture stick, as the lab PC sees it.
pub struct Capture {
    device: PathBuf,
    width: u32,
    height: u32,
    /// Where the stream's `v4l2-ctl` writes what it says.
    log: PathBuf,
    /// The program run, `v4l2-ctl` (tests put a stand-in here).
    pub program: PathBuf,
    stream: Mutex<Option<Stream>>,
}

/// A running `v4l2-ctl` that streams the stick's frames.
struct Stream {
    child: Child,
    latest: Arc<Mutex<Latest>>,
}

/// What the stream's reader has, shared with the pictures' waits.
#[derive(Default)]
struct Latest {
    /// The newest whole frame after the warm-up, and when it came.
    frame: Option<(Instant, Vec<u8>)>,
    /// Why the stream ended, once it has.
    ended: Option<String>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Killing a child that already ended is not a failure to report.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Capture {
    /// A stick at `device` (`/dev/video0`) asked for pictures of `width` by
    /// `height` pixels; its stream's `v4l2-ctl` says what it does in `log`.
    pub fn new(device: &Path, (width, height): (u32, u32), log: PathBuf) -> Capture {
        Capture {
            device: device.to_path_buf(),
            width,
            height,
            log,
            program: "v4l2-ctl".into(),
            stream: Mutex::new(None),
        }
    }

    /// The video device the pictures come from.
    pub fn device(&self) -> &Path {
        &self.device
    }

    /// The size of the pictures, width and height in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Starts the stream if it is not running, so that the machine sees a
    /// monitor from now on, and says whether it started one. A failed try
    /// is made once more after a pause.
    ///
    /// # Errors
    ///
    /// The second try's error: `v4l2-ctl` missing or failing, or a stick
    /// that does not offer the size in YUYV.
    pub fn hold(&self) -> Result<bool, String> {
        let (_, started) = self.latest().or_else(|_| {
            sleep(RETRY_PAUSE);
            self.latest()
        })?;
        Ok(started)
    }

    /// The screen now: the first frame that comes after the call, once the
    /// stream is past its warm-up. A failed try is made once more after a
    /// pause, on a stream started afresh.
    ///
    /// # Errors
    ///
    /// The second try's error: `v4l2-ctl` missing, failing or giving no
    /// frame in time, or a stick that does not offer the size in YUYV.
    pub fn frame(&self) -> Result<Image, String> {
        // The first error is dropped: when both tries fail the second says
        // what is wrong now.
        self.try_frame().or_else(|_| {
            sleep(RETRY_PAUSE);
            self.try_frame()
        })
    }

    fn try_frame(&self) -> Result<Image, String> {
        let asked = Instant::now();
        let (latest, _) = self.latest()?;
        // A stream that has just started gives its first frame after the
        // warm-up.
        let deadline = asked + WARM_UP + TRY_TIME;
        loop {
            // Copied out, so the reader is not kept waiting while the frame
            // is converted.
            let found = {
                let latest = latest.lock().unwrap_or_else(PoisonError::into_inner);
                match &latest.frame {
                    Some((at, frame)) if *at >= asked => Some(Ok(frame.clone())),
                    _ => latest.ended.clone().map(Err),
                }
            };
            match found {
                Some(Ok(frame)) => return from_yuyv(self.width, self.height, &frame),
                Some(Err(why)) => {
                    self.stop();
                    return Err(why);
                }
                None => {}
            }
            if Instant::now() >= deadline {
                self.stop();
                return Err(format!(
                    "v4l2-ctl gave no picture from {} within {} s",
                    self.device.display(),
                    (WARM_UP + TRY_TIME).as_secs_f64()
                ));
            }
            sleep(POLL);
        }
    }

    /// The running stream's frames, starting the stream first if none
    /// runs or the last one ended, and whether it started one.
    fn latest(&self) -> Result<(Arc<Mutex<Latest>>, bool), String> {
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = stream.as_ref() {
            let ended =
                running.latest.lock().unwrap_or_else(PoisonError::into_inner).ended.is_some();
            if !ended {
                return Ok((Arc::clone(&running.latest), false));
            }
        }
        *stream = None;
        self.set_format()?;
        let started = self.start_stream()?;
        let latest = Arc::clone(&started.latest);
        *stream = Some(started);
        Ok((latest, true))
    }

    /// Ends the stream, so the next picture starts one afresh.
    fn stop(&self) {
        self.stream.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// The arguments that ask the stick for YUYV pictures of the size, at
    /// [`FRAME_RATE`].
    fn format_args(&self) -> [String; 3] {
        [
            format!("--device={}", self.device.display()),
            format!("--set-fmt-video=width={},height={},pixelformat=YUYV", self.width, self.height),
            format!("--set-parm={FRAME_RATE}"),
        ]
    }

    /// Sets the stick's format, and checks the format it took: a stick
    /// takes the size it offers nearest, and a stream of another size
    /// would be read as pictures cut in the wrong places.
    fn set_format(&self) -> Result<(), String> {
        let device = self.device.display();
        let mut command = Command::new(&self.program);
        command.args(self.format_args()).arg("--get-fmt-video");
        let output = run_bounded(&mut command, b"", TRY_TIME).map_err(|err| {
            if err.contains("is not installed") {
                "v4l2-ctl is not installed: sudo apt install v4l-utils".to_string()
            } else {
                err
            }
        })?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            return Err(cannot_take(&device.to_string(), &last_line(&said, output.status)));
        }
        let said = String::from_utf8_lossy(&output.stdout);
        let taken = taken_format(&said);
        if taken == Some((self.width, self.height, "YUYV".into())) {
            return Ok(());
        }
        let taken = taken.map_or_else(
            || "a format v4l2-ctl did not name".to_string(),
            |(width, height, format)| format!("{width}x{height} {format}"),
        );
        Err(format!(
            "the capture stick at {device} took {taken}, not {w}x{h} YUYV: it may not offer \
             {w}x{h} in YUYV on this port (v4l2-ctl -d {device} --list-formats-ext lists what it \
             offers; 1920x1080 YUYV needs a USB 3 port)",
            w = self.width,
            h = self.height,
        ))
    }

    /// Starts `v4l2-ctl` streaming frames to its output, and a thread that
    /// keeps the newest.
    fn start_stream(&self) -> Result<Stream, String> {
        let log = File::create(&self.log)
            .map_err(|err| format!("making the capture log {}: {err}", self.log.display()))?;
        let mut child = Command::new(&self.program)
            .args(self.format_args())
            .args(["--stream-mmap=4", "--stream-to=-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .map_err(|err| {
                format!(
                    "starting {}: {err}; is it executable by this user?",
                    self.program.display()
                )
            })?;
        let Some(output) = child.stdout.take() else {
            unreachable!("the stream's output is piped");
        };
        let latest = Arc::new(Mutex::new(Latest::default()));
        let reader = Reader {
            output,
            size: self.width as usize * self.height as usize * 2,
            latest: Arc::clone(&latest),
            device: self.device.display().to_string(),
            log: self.log.clone(),
        };
        std::thread::spawn(move || reader.run());
        Ok(Stream { child, latest })
    }
}

/// The thread that reads a stream's frames.
struct Reader {
    output: ChildStdout,
    /// The bytes of one YUYV frame.
    size: usize,
    latest: Arc<Mutex<Latest>>,
    device: String,
    log: PathBuf,
}

impl Reader {
    /// Reads frames until the stream ends, keeping the newest past the
    /// warm-up, and then says why it ended.
    fn run(mut self) {
        let warm = Instant::now() + WARM_UP;
        let mut buffer = vec![0; self.size];
        let ended = loop {
            if let Err(err) = self.output.read_exact(&mut buffer) {
                break err;
            }
            if Instant::now() < warm {
                continue;
            }
            let mut latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
            let old = latest.frame.replace((Instant::now(), buffer));
            drop(latest);
            buffer = old.map_or_else(|| vec![0; self.size], |(_, frame)| frame);
        };
        // The program has closed its output, so it has ended, and its log
        // holds what it said.
        let said = String::from_utf8_lossy(&fs::read(&self.log).unwrap_or_default()).into_owned();
        let why = match said.lines().rev().map(str::trim).find(|line| !line.is_empty()) {
            Some(line) => line.to_string(),
            None => format!("its stream ended ({ended})"),
        };
        self.latest.lock().unwrap_or_else(PoisonError::into_inner).ended =
            Some(cannot_take(&self.device, &why));
    }
}

/// The error of a `v4l2-ctl` that could not take pictures from `device`.
fn cannot_take(device: &str, reason: &str) -> String {
    format!(
        "v4l2-ctl could not take a picture from {device}: {reason} (is the stick plugged in, is \
         this user in the video group, and is no other program showing its picture?)"
    )
}

/// The last line a program said, or its exit status when it said nothing.
fn last_line(said: &str, status: std::process::ExitStatus) -> String {
    let last = said.lines().rev().map(str::trim).find(|line| !line.is_empty());
    last.map_or_else(|| format!("it exited with {status}"), str::to_string)
}

/// The width, height and pixel format in `v4l2-ctl --get-fmt-video`'s
/// answer, whose lines include `Width/Height : 1920/1080` and
/// `Pixel Format : 'YUYV' (YUYV 4:2:2)`.
fn taken_format(said: &str) -> Option<(u32, u32, String)> {
    let value = |name: &str| {
        said.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim())
        })
    };
    let (width, height) = value("Width/Height")?.split_once('/')?;
    let format = value("Pixel Format")?.split('\'').nth(1)?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?, format.to_string()))
}

/// `WIDTHxHEIGHT`, as `plug.capture_size` is written: width even (YUYV
/// holds pixels in pairs), 2 to 7680, height 1 to 4320.
///
/// # Errors
///
/// Says what `text` should look like when it is not a size in range.
pub fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let number = |digits: &str| digits.parse::<u32>().ok();
    let size = text.split_once('x').and_then(|(w, h)| Some((number(w)?, number(h)?)));
    let Some((width, height)) = size else {
        return Err(format!("the capture size {text:?} is not WIDTHxHEIGHT, such as 1920x1080"));
    };
    if !width.is_multiple_of(2) || !(2..=7680).contains(&width) {
        return Err(format!(
            "the capture size {text:?} has a width of {width}: it must be even (YUYV holds \
             pixels in pairs) and from 2 to 7680"
        ));
    }
    if !(1..=4320).contains(&height) {
        return Err(format!(
            "the capture size {text:?} has a height of {height}: it must be from 1 to 4320"
        ));
    }
    Ok((width, height))
}

/// A YUYV picture (Y0 Cb Y1 Cr per pair) as RGB: BT.601, limited range.
///
/// # Errors
///
/// When `bytes` are not `width * height * 2`, or `width` is odd.
pub fn from_yuyv(width: u32, height: u32, bytes: &[u8]) -> Result<Image, String> {
    let wanted = u64::from(width) * u64::from(height) * 2;
    if !width.is_multiple_of(2) || bytes.len() as u64 != wanted {
        return Err(format!(
            "{} bytes are not a {width}x{height} YUYV picture ({wanted} bytes, and a width that is even)",
            bytes.len()
        ));
    }
    let mut pixels = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(4) {
        let (cb, cr) = (pair[1], pair[3]);
        pixels.push(rgb(pair[0], cb, cr));
        pixels.push(rgb(pair[2], cb, cr));
    }
    Image::new(width as usize, height as usize, pixels)
}

/// One pixel from its luma and its pair's chroma. A channel that the
/// chroma would push out of 0 to 255 is not clamped: the chroma part is
/// scaled down for all three channels alike, the most that fits, which
/// keeps the pixel's luma at `y`. The chroma of a pair is shared, so a
/// black pixel beside green text gets green chroma it cannot show;
/// clamping alone would raise its luma to about 30, and the text reader
/// compares luma.
fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let luma = ((f32::from(y) - 16.0) * 255.0 / 219.0).clamp(0.0, 255.0);
    let blue = (f32::from(cb) - 128.0) * 255.0 / 224.0;
    let red = (f32::from(cr) - 128.0) * 255.0 / 224.0;
    let chroma = [1.402 * red, -0.344_136 * blue - 0.714_136 * red, 1.772 * blue];
    let mut share = 1.0f32;
    for part in chroma {
        if part > 0.0 {
            share = share.min((255.0 - luma) / part);
        } else if part < 0.0 {
            share = share.min(luma / -part);
        }
    }
    // The share keeps each channel within 0 to 255; rounding may land on
    // the edge.
    chroma.map(|part| (luma + share * part).round().clamp(0.0, 255.0) as u8)
}

/// The share of pixels brighter than black (luma 32 and up), for
/// `machines check` to tell a picture from a dark one.
pub fn lit_share(image: &Image) -> f64 {
    let pixels = image.pixels();
    if pixels.is_empty() {
        return 0.0;
    }
    let lit = pixels.iter().filter(|&&pixel| screen::luma(pixel) >= LIT_LUMA).count();
    lit as f64 / pixels.len() as f64
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::testing::TempDir;

    /// A picture as a stick would send it: BT.601 limited range, the
    /// chroma of each pair the mean of its two pixels'.
    pub(crate) fn to_yuyv(image: &Image) -> Vec<u8> {
        let ycc = |[r, g, b]: [u8; 3]| {
            let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            [
                16.0 + y * 219.0 / 255.0,
                128.0 + (b - y) / 1.772 * 224.0 / 255.0,
                128.0 + (r - y) / 1.402 * 224.0 / 255.0,
            ]
        };
        let mut bytes = Vec::new();
        for pair in image.pixels().chunks_exact(2) {
            let (a, b) = (ycc(pair[0]), ycc(pair[1]));
            for value in [a[0], (a[1] + b[1]) / 2.0, b[0], (a[2] + b[2]) / 2.0] {
                bytes.push(value.round().clamp(0.0, 255.0) as u8);
            }
        }
        bytes
    }

    fn flat(width: usize, height: usize, colour: [u8; 3]) -> Image {
        Image::new(width, height, vec![colour; width * height]).unwrap()
    }

    /// A shell script in `dir` that stands in for `v4l2-ctl`, executable,
    /// and tried once with `--probe`, which it answers without running
    /// `body`, so that a test thread's fork still holding the file open for
    /// writing (ETXTBSY) is over before the test depends on it.
    pub(crate) fn stand_in(dir: &TempDir, body: &str) -> PathBuf {
        let script = format!("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\n{body}\n");
        let path = dir.write("v4l2-ctl", &script);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..200 {
            match Command::new(&path).arg("--probe").output() {
                Err(err) if err.raw_os_error() == Some(26) => sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
        path
    }

    /// The text of a stand-in `v4l2-ctl` that answers `--get-fmt-video`
    /// with `format` in `dir` and runs `stream` for a stream, recording
    /// each call's arguments in `args`, a line `--` after each call.
    fn program_text(dir: &Path, stream: &str) -> String {
        format!(
            "printf '%s\\n' \"$@\" -- >> '{args}'\n\
             case \"$*\" in *--get-fmt-video*) cat '{format}'; exit 0;; esac\n{stream}",
            args = dir.join("args").display(),
            format = dir.join("format").display(),
        )
    }

    /// The stream of a stick that sends `prepared.yuyv` in `dir` again and
    /// again, as a stick sends frames, after noting its process id.
    pub(crate) fn sending(dir: &Path) -> String {
        format!(
            "echo $$ > '{pid}'\nwhile cat '{frame}'; do sleep 0.01; done",
            pid = dir.join("pid").display(),
            frame = dir.join("prepared.yuyv").display(),
        )
    }

    /// Writes the format `v4l2-ctl --get-fmt-video` gives in `dir`.
    pub(crate) fn takes(dir: &Path, width: u32, height: u32, format: &str) {
        let answer = format!(
            "Format Video Capture:\n\tWidth/Height      : {width}/{height}\n\tPixel Format      : \
             '{format}' ({format} 4:2:2)\n\tField             : None\n"
        );
        fs::write(dir.join("format"), answer).unwrap();
    }

    /// A stand-in `v4l2-ctl` in `dir` for a 4x2 stick that sends a grey
    /// picture.
    pub(crate) fn grey_stick(dir: &TempDir) -> PathBuf {
        takes(dir.path(), 4, 2, "YUYV");
        // Y 126 is (126 - 16) * 255 / 219 = 128 in full range.
        fs::write(dir.path().join("prepared.yuyv"), [126, 128, 126, 128].repeat(4)).unwrap();
        stand_in(dir, &program_text(dir.path(), &sending(dir.path())))
    }

    /// A stick of 4x2 pixels whose stream is `stream`, and the folder; its
    /// format answer is 4x2 YUYV.
    fn stick(stream: impl Fn(&Path) -> String) -> (TempDir, Capture) {
        let dir = TempDir::new("capture");
        takes(dir.path(), 4, 2, "YUYV");
        let program = stand_in(&dir, &program_text(dir.path(), &stream(dir.path())));
        let mut capture =
            Capture::new(Path::new("/dev/video9"), (4, 2), dir.path().join("capture.log"));
        capture.program = program;
        (dir, capture)
    }

    fn grey(dir: &TempDir) {
        fs::write(dir.path().join("prepared.yuyv"), [126, 128, 126, 128].repeat(4)).unwrap();
    }

    /// The arguments of each call the stand-in got.
    fn calls(dir: &TempDir) -> Vec<Vec<String>> {
        let args = fs::read_to_string(dir.path().join("args")).unwrap_or_default();
        args.split_terminator("--\n").map(|call| call.lines().map(String::from).collect()).collect()
    }

    #[test]
    fn a_frame_is_what_the_stream_sent_converted_to_rgb() {
        let (dir, capture) = stick(sending);
        grey(&dir);
        let image = capture.frame().unwrap();
        assert_eq!((image.width, image.height), (4, 2));
        assert!(image.pixels().iter().all(|&pixel| pixel == [128, 128, 128]));
        assert_eq!(capture.size(), (4, 2));
        assert_eq!(capture.device(), Path::new("/dev/video9"));
    }

    #[test]
    fn the_stick_is_set_to_yuyv_at_ten_frames_a_second_and_then_streams() {
        let (dir, capture) = stick(sending);
        grey(&dir);
        capture.frame().unwrap();
        let format = [
            "--device=/dev/video9",
            "--set-fmt-video=width=4,height=2,pixelformat=YUYV",
            "--set-parm=10",
        ];
        assert_eq!(
            calls(&dir),
            [
                [&format[..], &["--get-fmt-video"]].concat(),
                [&format[..], &["--stream-mmap=4", "--stream-to=-"]].concat(),
            ]
        );
    }

    #[test]
    fn one_stream_serves_every_picture_from_the_hold_on() {
        let (dir, capture) = stick(sending);
        grey(&dir);
        assert!(capture.hold().unwrap());
        assert!(wait_for_file(&dir.path().join("pid")), "the stream did not start");
        assert!(!capture.hold().unwrap());
        capture.frame().unwrap();
        capture.frame().unwrap();
        assert_eq!(calls(&dir).len(), 2, "{:?}", calls(&dir));
    }

    #[test]
    fn the_frames_of_the_warm_up_are_passed_over() {
        // A black frame at once, then grey ones after the warm-up.
        let (dir, capture) = stick(|dir| {
            format!(
                "printf '\\020\\200\\020\\200\\020\\200\\020\\200\\020\\200\\020\\200\\020\\200\\020\\200'\n\
                 sleep 0.3\n{}",
                sending(dir)
            )
        });
        grey(&dir);
        let image = capture.frame().unwrap();
        assert!(
            image.pixels().iter().all(|&pixel| pixel == [128, 128, 128]),
            "{:?}",
            image.pixels()
        );
    }

    #[test]
    fn dropping_the_stick_ends_its_stream() {
        let (dir, capture) = stick(sending);
        grey(&dir);
        capture.frame().unwrap();
        let pid = fs::read_to_string(dir.path().join("pid")).unwrap();
        let process = PathBuf::from(format!("/proc/{}", pid.trim()));
        assert!(process.exists());
        drop(capture);
        assert!(!process.exists());
    }

    #[test]
    fn a_failed_try_is_made_once_more() {
        let (dir, capture) = stick(|dir| {
            format!(
                "if [ ! -f '{m}' ]; then touch '{m}'; echo 'busy' >&2; exit 1; fi\n{}",
                sending(dir),
                m = dir.join("tried").display(),
            )
        });
        grey(&dir);
        assert!(capture.frame().is_ok());
        assert_eq!(calls(&dir).len(), 4, "{:?}", calls(&dir));
    }

    #[test]
    fn a_stream_that_ends_gives_its_last_line_of_complaint() {
        let (dir, capture) = stick(|_| {
            "echo 'first' >&2; echo 'VIDIOC_STREAMON returned -1 (Device or resource busy)' >&2; \
             exit 1"
                .into()
        });
        let err = capture.frame().err().unwrap();
        assert!(
            err.starts_with(
                "v4l2-ctl could not take a picture from /dev/video9: VIDIOC_STREAMON returned -1 \
                 (Device or resource busy) ("
            ),
            "{err}"
        );
        assert!(err.contains("video group"), "{err}");
        // Each try started a stream afresh.
        assert_eq!(calls(&dir).len(), 4, "{:?}", calls(&dir));
    }

    #[test]
    fn a_format_that_fails_gives_the_program_s_last_line_or_its_exit_status() {
        let (dir, mut capture) = stick(sending);
        let failing = |body: &str| stand_in(&dir, &format!("{body}\n"));
        capture.program = failing("echo 'first' >&2; echo 'cannot open device' >&2; exit 1");
        let err = capture.frame().err().unwrap();
        assert!(
            err.starts_with(
                "v4l2-ctl could not take a picture from /dev/video9: cannot open device ("
            ),
            "{err}"
        );
        capture.program = failing("exit 3");
        assert!(capture.frame().err().unwrap().contains("it exited with exit status: 3"));
    }

    #[test]
    fn a_stick_that_takes_another_format_names_both() {
        let (dir, capture) = stick(sending);
        takes(dir.path(), 640, 480, "YUYV");
        let err = capture.frame().err().unwrap();
        assert!(err.contains("took 640x480 YUYV, not 4x2 YUYV"), "{err}");
        assert!(err.contains("--list-formats-ext") && err.contains("USB 3"), "{err}");
        takes(dir.path(), 4, 2, "MJPG");
        let err = capture.frame().err().unwrap();
        assert!(err.contains("took 4x2 MJPG, not 4x2 YUYV"), "{err}");
    }

    #[test]
    fn a_stream_that_sends_nothing_is_stopped_at_the_time_limit() {
        let (_dir, capture) = stick(|_| "exec sleep 30".into());
        let started = Instant::now();
        let err = capture.frame().err().unwrap();
        assert_eq!(err, "v4l2-ctl gave no picture from /dev/video9 within 0.6 s");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_missing_program_says_how_to_install_it() {
        let (dir, mut capture) = stick(sending);
        capture.program = dir.path().join("no-such-program");
        assert_eq!(
            capture.frame().err().unwrap(),
            "v4l2-ctl is not installed: sudo apt install v4l-utils"
        );
        assert!(capture.hold().unwrap_err().contains("not installed"));
    }

    fn wait_for_file(path: &Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if path.exists() {
                return true;
            }
            sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_size_is_two_numbers_with_an_even_width() {
        assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
        assert_eq!(parse_size("2x1"), Ok((2, 1)));
        assert_eq!(parse_size("7680x4320"), Ok((7680, 4320)));
        for bad in [
            "1920",
            "1920x",
            "x1080",
            "1920X1080",
            "1921x1080",
            "0x1080",
            "7682x1080",
            "1920x0",
            "1920x4321",
            "-2x4",
        ] {
            assert!(parse_size(bad).unwrap_err().contains(bad), "{bad}");
        }
    }

    #[test]
    fn pure_colours_keep_their_luma_through_yuyv() {
        for colour in
            [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255], [0, 0, 0], [240, 230, 200]]
        {
            let image = flat(2, 1, colour);
            let back = from_yuyv(2, 1, &to_yuyv(&image)).unwrap();
            for &pixel in back.pixels() {
                let drift = screen::luma(pixel).abs_diff(screen::luma(colour));
                assert!(drift <= 2, "{colour:?} came back as {pixel:?}");
            }
        }
    }

    #[test]
    fn a_black_pixel_beside_green_keeps_black_luma() {
        let image = Image::new(2, 1, vec![[0, 0, 0], [0, 255, 0]]).unwrap();
        let back = from_yuyv(2, 1, &to_yuyv(&image)).unwrap();
        assert!(screen::luma(back.pixels()[0]) < 3, "{:?}", back.pixels());
        assert!(screen::luma(back.pixels()[1]).abs_diff(screen::luma([0, 255, 0])) <= 2);
    }

    #[test]
    fn an_odd_byte_count_or_width_is_no_picture() {
        assert!(from_yuyv(2, 1, &[16, 128, 16]).err().unwrap().contains("3 bytes"));
        assert!(from_yuyv(2, 1, &[16; 6]).is_err());
        assert!(from_yuyv(3, 1, &[16; 6]).is_err());
    }

    #[test]
    fn the_lit_share_counts_pixels_above_black() {
        let pixels = vec![[0, 0, 0], [16, 16, 16], [31, 31, 31], [32, 32, 32], [255, 255, 255]];
        let image = Image::new(5, 1, pixels).unwrap();
        assert!((lit_share(&image) - 0.4).abs() < 1e-9);
        assert_eq!(lit_share(&Image::new(0, 0, Vec::new()).unwrap()), 0.0);
    }
}
