//! Private Studio protocol for owned and explicitly attachable Litrity processes.
pub mod attach;
pub(crate) mod build_log;
mod input;
pub(crate) mod output;
mod runner;
pub(crate) use input::LINE_LIMIT;
pub(crate) use runner::project_cwd;
mod wire;

use crate::project::{Project, Selection};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
pub use wire::{Inspection, Pause};

pub type Points = BTreeMap<(PathBuf, usize), String>;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Target {
    #[default]
    Vm,
    Native,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Job {
    #[default]
    Debug,
    Build,
    Run,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Continue,
    Into,
    Over,
    Out,
}

impl Action {
    pub fn key(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Into => "into",
            Self::Over => "over",
            Self::Out => "out",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    pub name: String,
    pub kind: String,
    pub value: String,
    pub count: usize,
}

// Both backends send a char as its scalar value. Keep the code point visible
// for whitespace and missing glyphs, without reinterpreting ordinary integers.
fn local_value(kind: &str, raw: &str) -> String {
    if matches!(kind, "char" | "ref char" | "const ref char")
        && let Ok(code) = raw.parse::<u32>()
        && let Some(scalar) = char::from_u32(code)
    {
        return format!("{scalar:?}  U+{code:04X}");
    }
    raw.to_owned()
}

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub path: PathBuf,
    pub line: usize,
    pub function: String,
    pub locals: Vec<Local>,
}

#[derive(Debug)]
pub enum Build {
    Step(&'static str),
    Lines(String),
    Product(PathBuf),
    Truncated,
}

#[derive(Debug)]
pub enum Event {
    HostReady(u32),
    Packet(Vec<u8>),
    Building,
    Build(Build),
    BuildBusy,
    AttachFailed(io::ErrorKind),
    Running,
    ReadInput,
    Paused(Pause),
    Selected(usize, Vec<Frame>, bool),
    Evaluated(Inspection),
    Pending(output::Pending),
    Output(Vec<u8>),
    Truncated,
    Finished(i32),
    Stopped,
    Failure(String),
}

pub fn valid_expression(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 2048 && !text.contains(['\0', '\n', '\r'])
}

#[cfg(test)]
fn frames(json: &[u8]) -> Option<Vec<Frame>> {
    match wire::event(json)? {
        Event::Paused(p) => Some(p.frames),
        _ => None,
    }
}

// std::fs::canonicalize uses extended-length paths on Windows. The compiler
// reports ordinary absolute source names. Retain UNC shares when removing the prefix.
pub(crate) fn source_path(path: &Path) -> io::Result<String> {
    let raw = path
        .to_str()
        .filter(|s| !s.contains(['\0', '\r', '\n']) && !s.is_empty())
        .ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(windows)]
    {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return Ok(format!("//{}", rest.replace('\\', "/")));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return Ok(rest.replace('\\', "/"));
        }
    }
    Ok(raw.to_owned())
}

fn commands(points: &Points, action: Action) -> io::Result<String> {
    let mut output = String::from("clear\n");
    for ((path, line), condition) in points {
        if *line == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        output.push_str(&format!("b {line} {}\n", source_path(path)?));
        if !condition.is_empty() {
            if !valid_expression(condition) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            output.push_str(&format!("when {condition}\n"));
        }
    }
    output.push_str(action.key());
    output.push('\n');
    Ok(output)
}

pub fn project(root: &Path, active: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = active.filter(|p| p.extension().is_some_and(|s| s == "litsproj")) {
        return Some(path.to_owned());
    }
    if let Some(path) = crate::project::unique(root) {
        return Some(path);
    }
    if root
        .read_dir()
        .ok()?
        .flatten()
        .any(|entry| crate::project::is_manifest(&entry.path()))
    {
        return None;
    }
    ["main.lits", "src/main.lits"]
        .into_iter()
        .map(|p| root.join(p))
        .find(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()))
}

pub struct Client {
    control: Sender<Option<String>>,
    events: Receiver<Event>,
    process: runner::Process,
    stdin: input::InputPort,
    pub attached: bool,
}

impl Client {
    pub fn launch(
        app: PathBuf,
        project: PathBuf,
        selection: impl Into<Selection>,
        points: &Points,
        action: Action,
    ) -> io::Result<Self> {
        Self::spawn(
            app,
            project,
            selection.into(),
            format!("host\n{}", commands(points, action)?),
            false,
        )
    }

    fn spawn(
        app: PathBuf,
        project: PathBuf,
        selection: Selection,
        start: String,
        relay: bool,
    ) -> io::Result<Self> {
        Self::worker(selection.target, relay, move |session| {
            session.run(&app, &project, selection, start)
        })
    }

    pub fn build(
        app: PathBuf,
        project: Project,
        selection: Selection,
        execute: bool,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(8);
        let mut client = Self::worker(selection.target, false, move |session| {
            session.build(&app, &project, selection, execute.then_some(rx))
        })?;
        if execute {
            client.stdin = input::InputPort::program(tx);
        }
        Ok(client)
    }

    fn worker(
        target: Target,
        relay: bool,
        run: impl FnOnce(&runner::Session<'_>) -> io::Result<Option<i32>> + Send + 'static,
    ) -> io::Result<Self> {
        let (control, input) = mpsc::channel();
        let (output, events) = mpsc::sync_channel(32);
        let process = runner::Process::default();
        let child = process.clone();
        thread::Builder::new()
            .name("studio-debug".into())
            .spawn(move || {
                let session = runner::Session::new(child, input, &output, relay);
                let result = run(&session);
                let _ = output.send(match result {
                    Ok(Some(code)) => Event::Finished(code),
                    Ok(None) => Event::Stopped,
                    Err(e) if target == Target::Native && e.kind() == io::ErrorKind::WouldBlock => {
                        Event::BuildBusy
                    }
                    Err(e) => Event::Failure(e.to_string()),
                });
            })?;
        Ok(Self {
            control,
            events,
            process,
            stdin: input::InputPort::default(),
            attached: false,
        })
    }

    fn send(&self, payload: String) -> io::Result<()> {
        self.control
            .send(Some(payload))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    pub fn resume(&self, points: &Points, action: Action, task: usize) -> io::Result<()> {
        let mut data = commands(points, action)?;
        if task != 0 && action != Action::Continue {
            data.insert_str(0, &format!("focus {task}\n"));
        }
        self.send(data)
    }

    pub fn select(&self, task: usize) -> io::Result<()> {
        self.send(format!("stack {task}\n"))
    }

    pub fn evaluate(
        &self,
        request: usize,
        task: usize,
        frame: usize,
        offset: usize,
        expr: &str,
    ) -> io::Result<()> {
        if !valid_expression(expr) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.send(format!("eval {request} {task} {frame} {offset} {expr}\n"))
    }

    pub fn needs_input_update(&self) -> bool {
        self.process.needs_input_update()
    }

    pub fn pause(&self) -> io::Result<()> {
        if self.attached {
            self.send("pause\n".into())
        } else {
            self.process.request_pause();
            Ok(())
        }
    }

    pub fn terminate(&self) {
        if self.attached {
            let _ = self.send("terminate\n".into());
        } else {
            self.stop();
        }
    }

    pub fn stop(&self) {
        let _ = self.control.send(None);
        self.process.cancel();
    }

    pub fn next(&self) -> Option<Event> {
        match self.events.try_recv().map(Event::resolve) {
            Ok(event) => {
                if matches!(event, Event::ReadInput) {
                    self.stdin.request();
                }
                Some(event)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Event::Failure(
                io::Error::from(io::ErrorKind::BrokenPipe).to_string(),
            )),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(client: &Client) -> Event {
        client
            .events
            .recv_timeout(std::time::Duration::from_secs(3600))
            .expect("debugger did not reply")
            .resolve()
    }

    fn live_session(target: Target) {
        let app = PathBuf::from(
            std::env::var_os("LITRITY_STUDIO_TEST_TOOLS")
                .expect("set LITRITY_STUDIO_TEST_TOOLS to the local Studio tool directory"),
        );
        let root = crate::test_bookshelf().canonicalize().unwrap();
        let path = project(&root, None).unwrap();
        let main = root.join("src/main.lits").canonicalize().unwrap();
        let catalog = root.join("src/catalog.lits").canonicalize().unwrap();
        let mut points = Points::from([((main.clone(), 12), String::new())]);
        let client =
            Client::launch(app.clone(), path.clone(), target, &points, Action::Continue).unwrap();
        let mut stops = Vec::new();
        let mut output = Vec::new();
        loop {
            match receive(&client) {
                Event::Output(data) => output.extend(data),
                Event::Paused(pause) => {
                    let stack = pause.frames;
                    let top = &stack[0];
                    let copies = top
                        .locals
                        .iter()
                        .find(|item| item.name == "copies")
                        .unwrap();
                    stops.push((
                        top.path.canonicalize().unwrap(),
                        top.line,
                        copies.value.clone(),
                        stack.len(),
                    ));
                    let action = match stops.len() {
                        1 => {
                            if target == Target::Native {
                                let blocked = Client::launch(
                                    app.clone(),
                                    path.clone(),
                                    target,
                                    &points,
                                    Action::Into,
                                )
                                .unwrap();
                                assert!(matches!(receive(&blocked), Event::Building));
                                assert!(matches!(receive(&blocked), Event::BuildBusy));
                            }
                            Action::Into
                        }
                        2 => {
                            points.clear();
                            points.insert((catalog.clone(), 8), String::new());
                            Action::Continue
                        }
                        3 => Action::Out,
                        4 => Action::Continue,
                        _ => panic!("unexpected stop {stops:?}"),
                    };
                    client.resume(&points, action, pause.task).unwrap();
                }
                Event::Finished(0) => break,
                Event::Build(_) | Event::Building | Event::Running => {}
                other => panic!("unexpected {other:?}\n{}", String::from_utf8_lossy(&output)),
            }
        }
        assert_eq!(
            stops,
            [
                (main.clone(), 12, "3".to_owned(), 1),
                (catalog.clone(), 3, "3".to_owned(), 2),
                (catalog, 8, "2".to_owned(), 2),
                (main, 13, "2".to_owned(), 1),
            ]
        );
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("남은 수량  2권")
        );
        let client = Client::launch(app, path, target, &Points::new(), Action::Into).unwrap();
        loop {
            match receive(&client) {
                Event::Paused(_) => client.stop(),
                Event::Stopped => break,
                Event::Build(_) | Event::Building | Event::Running => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "requires a built Studio debugger"]
    fn pause_running() {
        let app = PathBuf::from(std::env::var_os("LITRITY_STUDIO_TEST_TOOLS").unwrap());
        let target = if std::env::var_os("LITRITY_STUDIO_TEST_NATIVE").is_some() {
            Target::Native
        } else {
            Target::Vm
        };
        let file = crate::files::test_folder("pause").join("main.lits");
        std::fs::write(&file,"entry fn main() -> i32\n    local counter:i32 = 0;\n    while (counter < 2000000000)\n        counter += 1;\n    while end\n    return 0;\nmain end\n").unwrap();
        let client =
            Client::launch(app, file.clone(), target, &Points::new(), Action::Continue).unwrap();
        let mut first = None;
        loop {
            let event = client
                .events
                .recv_timeout(std::time::Duration::from_secs(600))
                .unwrap()
                .resolve();
            match event {
                Event::Build(_) | Event::Building => {}
                Event::Running => client.pause().unwrap(),
                Event::Paused(pause) => {
                    let now = pause.frames[0]
                        .locals
                        .iter()
                        .find(|l| l.name == "counter")
                        .unwrap()
                        .value
                        .parse::<u64>()
                        .unwrap();
                    if let Some(prev) = first {
                        assert!(now > prev);
                        assert_eq!(pause.frames[0].line, 4);
                        client.stop();
                    } else {
                        first = Some(now);
                        client
                            .resume(
                                &Points::from([((file.clone(), 4), format!("counter > {now}"))]),
                                Action::Continue,
                                0,
                            )
                            .unwrap();
                    }
                }
                Event::Stopped => break,
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    #[ignore = "requires a built Studio debugger"]
    fn vm_live_session() {
        live_session(Target::Vm)
    }

    #[test]
    #[ignore = "requires a built Studio debugger and an idle native build tree"]
    fn native_live_session() {
        live_session(Target::Native)
    }

    #[test]
    fn accepts_unicode_frames_and_checks_location_and_fields() {
        let data = r#"{"frames":[{"file":"내 책/main.lits","line":7,"name":"반납","locals":[["값","string","\"책📖\""]]}]}"#;
        let parsed = frames(data.as_bytes()).unwrap();
        assert_eq!(parsed[0].line, 7);
        assert_eq!(parsed[0].locals[0].value, "\"책📖\"");
        assert!(frames(data.replace(":7", ":0").as_bytes()).is_none());
        assert!(frames(data.replace("\"string\"", "null").as_bytes()).is_none());
        assert!(frames(br#"{"frames":[]}"#).is_none());
    }

    #[test]
    fn distinguishes_characters_from_integer_locals() {
        assert_eq!(local_value("char", "54620"), "'한'  U+D55C");
        assert_eq!(local_value("ref char", "128214"), "'📖'  U+1F4D6");
        assert_eq!(local_value("const ref char", "10"), "'\\n'  U+000A");
        assert_eq!(local_value("u32", "54620"), "54620");
        assert_eq!(local_value("ref char", "<ref>"), "<ref>");
        assert_eq!(local_value("char", "55296"), "55296");
    }

    #[test]
    fn sends_one_based_breakpoints_as_data() {
        let mut points = Points::from([(("한 글.lits".into(), 42), String::new())]);
        assert_eq!(
            commands(&points, Action::Over).unwrap(),
            "clear\nb 42 한 글.lits\nover\n"
        );
        points.insert(("한 글.lits".into(), 42), "값 == 1".into());
        assert_eq!(
            commands(&points, Action::Into).unwrap(),
            "clear\nb 42 한 글.lits\nwhen 값 == 1\ninto\n"
        );
        points.insert(("한 글.lits".into(), 42), "true\ncontinue".into());
        assert!(commands(&points, Action::Continue).is_err());
        points.clear();
        points.insert(("line\ncontinue".into(), 2), String::new());
        assert!(commands(&points, Action::Continue).is_err());
        points.clear();
        assert_eq!(commands(&points, Action::Out).unwrap(), "clear\nout\n");
    }

    #[cfg(windows)]
    #[test]
    fn preserves_windows_paths() {
        assert_eq!(
            source_path(Path::new(r"\\?\C:\한글\main.lits")).unwrap(),
            "C:/한글/main.lits"
        );
        assert_eq!(
            source_path(Path::new(r"\\?\UNC\nas\books")).unwrap(),
            "//nas/books"
        );
    }
}
