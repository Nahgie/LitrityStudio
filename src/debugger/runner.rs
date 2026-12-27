use super::{Build, Event, Target, build_log, source_path, wire};
use crate::project::{self, Profile, Project, Selection};
use serde_json::Value;
use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_CONSOLE: usize = 64 * 1024;
const MAX_RECEIVE: u64 = 1024 * 1024;
type Events = SyncSender<Event>;

mod custom;

fn executable(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

// CreateProcessW can reject a long lpCurrentDirectory (ERROR_DIRECTORY)
// even when it accepts the same directory in absolute command arguments.
fn long_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().nth(259).is_some()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

#[cfg(windows)]
fn short_alias(dir: &Path) -> Option<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let actual = dir.canonicalize().ok()?;
    let verified = |candidate: &Path| {
        let plain = PathBuf::from(source_path(candidate).ok()?.replace('/', "\\"));
        (plain.is_absolute() && !long_path(&plain) && plain.canonicalize().ok()? == actual)
            .then_some(plain)
    };
    // The extended prefix alone may have pushed the path past the limit.
    if let Some(plain) = verified(&actual) {
        return Some(plain);
    }
    let input: Vec<u16> = actual.to_str()?.encode_utf16().chain([0]).collect();
    // Include room for the verbatim UNC prefix and trailing NUL.
    let mut alias = [0u16; 268];
    // SAFETY: input is NUL-terminated, and the non-overlapping output
    // buffer is writable for the exact number of UTF-16 units supplied.
    let written =
        unsafe { GetShortPathNameW(input.as_ptr(), alias.as_mut_ptr(), alias.len() as u32) }
            as usize;
    if written == 0 || written >= alias.len() {
        return None;
    }
    verified(Path::new(&String::from_utf16(&alias[..written]).ok()?))
}

// Tools writing relative build products must never move to another directory.
fn equivalent_cwd(dir: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if long_path(dir)
        && let Some(alias) = short_alias(dir)
    {
        return Cow::Owned(alias);
    }
    Cow::Borrowed(dir)
}

// For callers using absolute inputs, use the nearest short ancestor as a
// last resort on volumes without usable 8.3 aliases. The project, breakpoints
// and build outputs retain their original absolute paths.
pub(crate) fn project_cwd(dir: &Path) -> Cow<'_, Path> {
    let launch = equivalent_cwd(dir);
    #[cfg(windows)]
    if long_path(&launch)
        && dir.is_absolute()
        && dir.to_str().is_some()
        && dir.is_dir()
        && let Some(parent) = dir
            .ancestors()
            .skip(1)
            .find(|p| !long_path(p) && p.is_dir())
    {
        return Cow::Borrowed(parent);
    }
    launch
}

fn project_argument(file: &Path, cwd: &Path) -> io::Result<String> {
    let absolute = source_path(file)?;
    if file.parent() == Some(cwd) && !long_path(file) {
        if !project::is_manifest(file) && file.file_name() == Some("main.lits".as_ref()) {
            return Ok("main.lits".into());
        }
        // Older Windows compilers narrow argv to the system code page.
        // Only the original project directory can safely stand in for it.
        if cfg!(windows) && !absolute.is_ascii() {
            if project::unique(cwd).as_deref() != Some(file) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            return Ok(".".into());
        }
    }
    Ok(absolute)
}

fn command(path: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.current_dir(equivalent_cwd(dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

// Windows canonical paths have a verbatim prefix. The single-file compiler
// records argv[0] in the build receipt using forward slashes, so //?/C:/...
// cannot be matched against the original verbatim name on the next build.
// Only use the ordinary spelling if it resolves to the same pinned image.
fn build_command(image: &Path, dir: &Path) -> Command {
    #[cfg(windows)]
    if let Ok(name) = source_path(image)
        && Path::new(&name).is_absolute()
        && fs::canonicalize(&name).is_ok_and(|path| path == image)
    {
        return command(Path::new(&name), dir);
    }
    command(image, dir)
}

// Build reports are data, never a command line. Do not accept a second
// line, a link outside this profile, or a different kind of product.
fn ordinary_product(dir: &Path, target: Target, report: &[u8]) -> io::Result<PathBuf> {
    let invalid = io::ErrorKind::InvalidData;
    let reported = std::str::from_utf8(report).map_err(|_| invalid)?;
    let line = reported.strip_suffix('\n').unwrap_or(reported);
    let value = line.strip_suffix('\r').unwrap_or(line);
    let path = Path::new(value);
    if report.len() > MAX_CONSOLE
        || value.contains(['\0', '\r', '\n'])
        || !path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        || !project::directory(dir)
    {
        return Err(invalid.into());
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || !project::plain(&meta) {
        return Err(invalid.into());
    }
    let resolved = path.canonicalize()?;
    let expected = match target {
        Target::Vm => {
            resolved.parent() == Some(dir) && resolved.extension().is_some_and(|ext| ext == "litb")
        }
        Target::Native => {
            resolved.starts_with(dir.join(".litrity/bundle-build"))
                && resolved.file_name() == executable(dir, "litrity_program").file_name()
        }
    };
    if !expected {
        return Err(invalid.into());
    }
    Ok(resolved)
}

enum Mode<'a> {
    Build(&'a mut Vec<u8>),
    Inputs(&'a str, &'a mut Vec<u8>),
    Tool(&'a str),
    Debug(&'a str),
    Program(Receiver<Option<String>>),
}

#[derive(Clone, Default)]
pub(super) struct Process {
    child: Arc<Mutex<Option<Child>>>,
    signals: Arc<Signals>,
}

#[derive(Default)]
struct Signals {
    cancelled: AtomicBool,
    interrupt: AtomicBool,
    input_update: AtomicBool,
}

impl Process {
    pub(super) fn needs_input_update(&self) -> bool {
        self.signals.input_update.load(Ordering::Acquire)
    }

    pub(super) fn request_pause(&self) {
        self.signals.interrupt.store(true, Ordering::Release);
    }

    pub(super) fn cancel(&self) {
        self.signals.cancelled.store(true, Ordering::Release);
        self.kill();
    }

    fn kill(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    fn cancelled(&self) -> bool {
        self.signals.cancelled.load(Ordering::Acquire)
    }

    fn start(&self, child: Child) {
        *self.child.lock().unwrap() = Some(child);
        if self.cancelled() {
            self.kill();
        }
    }

    fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        let mut slot = self.child.lock().unwrap();
        let result = slot.as_mut().unwrap().try_wait()?;
        if result.is_some() {
            slot.take();
        }
        Ok(result)
    }

    fn cleanup(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(super) struct Session<'a> {
    process: Process,
    input: Receiver<Option<String>>,
    events: &'a Events,
    relay: bool,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.process.cleanup();
    }
}

impl<'a> Session<'a> {
    pub(super) fn new(
        process: Process,
        input: Receiver<Option<String>>,
        events: &'a Events,
        relay: bool,
    ) -> Self {
        Self {
            process,
            input,
            events,
            relay,
        }
    }

    // Use the compiler's normal, non-instrumented build. Only the path
    // returned by this successful invocation can be started by Ctrl+F5.
    pub(super) fn build(
        &self,
        app: &Path,
        manifest: &Project,
        selection: Selection,
        input: Option<Receiver<Option<String>>>,
    ) -> io::Result<Option<i32>> {
        use crate::core_tools::Tools;
        let project = &manifest.file;
        let launch = project_cwd(project.parent().ok_or(io::ErrorKind::InvalidInput)?);
        let cwd = launch.as_ref();
        let tools = Tools::for_debug(app)?
            .pin(app)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        if !tools.single {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if !project::is_manifest(project) {
            if let Some(input) = input
                && selection.target == Target::Vm
                && project.file_name() == Some("main.lits".as_ref())
            {
                let mut cmd = build_command(&tools.engine, cwd);
                cmd.arg("run").arg(project_argument(project, cwd)?);
                return self.execute_program(cmd, input);
            }
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let output = manifest
            .details
            .as_ref()
            .map(|info| info.output_for(selection));
        if let Some(template) = self.custom_command(app, selection, &tools)? {
            let request = custom::Request {
                app,
                project,
                tools: &tools,
                profile: selection.profile,
                output: output.as_deref().ok_or(io::ErrorKind::InvalidData)?,
                debug: false,
            };
            return match self.custom_link(request, template)? {
                custom::Link::End(status) => Ok(status),
                custom::Link::Ready(product, _lock) => {
                    let _ = self
                        .events
                        .send(Event::Build(Build::Product(product.clone())));
                    if let Some(input) = input {
                        self.execute_program(command(&product, cwd), input)
                    } else {
                        Ok(Some(0))
                    }
                }
            };
        }
        let mut build = build_command(&tools.engine, cwd);
        if tools.profiles {
            tools
                .mode(&mut build, "build")
                .args([selection.target.name(), selection.profile.name()]);
        } else if manifest.defaults().is_some_and(|saved| saved != selection) {
            return self.unsupported_profile();
        } else {
            build.arg("build");
        }
        build.arg(project_argument(project, cwd)?);
        let mut feed = None;
        if selection.target == Target::Native {
            configure_host(app, &mut build)?;
            feed = output.as_deref().map(build_log::Feed::new);
        }
        let mut report = Vec::new();
        let result = self.drive(&mut build, Mode::Build(&mut report), feed.as_mut())?;
        let Some(input) = input else {
            return Ok(result);
        };
        if result != Some(0) || self.process.cancelled() {
            return Ok(result);
        }
        let dir = output.ok_or(io::ErrorKind::InvalidData)?;
        let product = ordinary_product(&dir, selection.target, &report)?;
        // Run the finished binary directly. No broker or debugger owns the
        // program, so Stop terminates exactly the running child.
        let cmd = match selection.target {
            Target::Vm => {
                let mut vm = build_command(&tools.engine, cwd);
                vm.arg("run").arg(source_path(&product)?);
                vm
            }
            Target::Native => command(&product, cwd),
        };
        self.execute_program(cmd, input)
    }

    fn execute_program(
        &self,
        mut cmd: Command,
        input: Receiver<Option<String>>,
    ) -> io::Result<Option<i32>> {
        if self.process.cancelled() || self.events.send(Event::Running).is_err() {
            return Ok(None);
        }
        self.drive(&mut cmd, Mode::Program(input), None)
    }

    fn unsupported_profile(&self) -> io::Result<Option<i32>> {
        let _ = self
            .events
            .send(Event::Build(Build::Step("profile_compiler")));
        Ok(Some(2))
    }

    pub(super) fn run(
        &self,
        app: &Path,
        project: &Path,
        selection: Selection,
        initial: String,
    ) -> io::Result<Option<i32>> {
        if self.process.cancelled() {
            return Ok(None);
        }
        let launch = project_cwd(project.parent().ok_or(io::ErrorKind::InvalidInput)?);
        let cwd = launch.as_ref();
        let resolve = || {
            crate::core_tools::Tools::for_debug(app)?
                .pin(app)
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid Studio compiler image")
                })
        };
        let core = resolve()?;
        self.process
            .signals
            .input_update
            .store(core.single && !core.terminal_input, Ordering::Release);
        let target = selection.target;
        let release = selection.profile == Profile::Release;
        if release && target == Target::Native && core.single && !core.profiles {
            return self.unsupported_profile();
        }
        let entry = format!("{}\n", source_path(project)?);
        let mut build_lock = None;
        let mut product_lock = None;
        let custom = self.custom_command(app, selection, &core)?;
        let (mut cmd, start) = match (target, custom) {
            (Target::Vm, _) => {
                let mut vm = command(&core.engine, cwd);
                core.mode(&mut vm, "vm");
                if release && core.profiles {
                    vm.arg("release");
                }
                (vm, entry + &initial)
            }
            (Target::Native, Some(template)) => {
                if self.events.send(Event::Building).is_err() {
                    return Ok(None);
                }
                let dir = app.canonicalize()?.join(".native");
                build_lock = Some(lock_debug(&dir)?);
                let request = custom::Request {
                    app,
                    project,
                    tools: &core,
                    profile: selection.profile,
                    output: &dir.join(selection.profile.name()),
                    debug: true,
                };
                match self.custom_link(request, template)? {
                    custom::Link::End(status) => return Ok(status),
                    custom::Link::Ready(product, lock) => {
                        product_lock = Some(lock);
                        (command(&product, cwd), initial)
                    }
                }
            }
            (Target::Native, None) if core.single => {
                if self.events.send(Event::Building).is_err() {
                    return Ok(None);
                }
                let dir = app.canonicalize()?.join(".native");
                build_lock = Some(lock_debug(&dir)?);
                let output = dir.join("application.txt");
                let mut build = build_command(&core.engine, &dir);
                core.mode(&mut build, "native")
                    .stdout(regular_file(&output)?);
                if release {
                    build.arg("release");
                }
                configure_host(app, &mut build)?;
                let mut log = build_log::Feed::new(&dir.join(selection.profile.name()));
                let result = self.drive(&mut build, Mode::Tool(&entry), Some(&mut log))?;
                drop(build);
                if self.process.cancelled() || result != Some(0) {
                    return Ok(result);
                }
                if resolve()? != core {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Compiler changed during native build",
                    ));
                }
                (command(&debug_application(&dir, &output)?, cwd), initial)
            }
            (Target::Native, None) => {
                if self.events.send(Event::Building).is_err() {
                    return Ok(None);
                }
                let tools = NativeTools::load(app, core.build.as_deref())?;
                let lock = lock_debug(&tools.dir.join("studio"))?;
                build_lock = Some(lock);
                let mut emit = command(&core.engine, cwd);
                let generated = tools.dir.join("studio/Program.next.cpp");
                core.mode(&mut emit, "emit")
                    .stdout(regular_file(&generated)?);
                if release {
                    emit.arg("release");
                }
                let result = self.drive(&mut emit, Mode::Tool(&entry), None)?;
                // Command retains its redirected stdout even after the child
                // exits. Release the file before renaming and invoking MSVC.
                drop(emit);
                if self.process.cancelled() || result != Some(0) {
                    let _ = fs::remove_file(generated);
                    return Ok(result);
                }
                if resolve()? != core {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Compiler changed during generation",
                    ));
                }
                let exe = tools.compile(&generated, self.events)?;
                (command(&exe, cwd), initial)
            }
        };
        if target == Target::Native && !self.process.cancelled() {
            let _ = self
                .events
                .send(Event::Build(Build::Product(cmd.get_program().into())));
        }
        if self.process.cancelled() || self.events.send(Event::Running).is_err() {
            return Ok(None);
        }
        let result = self.drive(&mut cmd, Mode::Debug(&start), None);
        drop(product_lock);
        drop(build_lock);
        result
    }

    fn drive(
        &self,
        cmd: &mut Command,
        mode: Mode<'_>,
        mut feed: Option<&mut build_log::Feed>,
    ) -> io::Result<Option<i32>> {
        if self.process.cancelled() {
            return Ok(None);
        }
        let private = matches!(mode, Mode::Inputs(..));
        let (initial, interactive, mut lines, report) = match mode {
            Mode::Inputs(data, report) => (data, false, None, Some(report)),
            Mode::Tool(data) => (data, false, None, None),
            Mode::Build(report) => ("", false, None, Some(report)),
            Mode::Debug(data) => (data, true, None, None),
            Mode::Program(rx) => ("", false, Some(rx), None),
        };
        let program = lines.is_some();
        let mut child = cmd.spawn()?;
        let stdin = Mutex::new(child.stdin.take());
        let stdout = child.stdout.take();
        let stderr = child.stderr.take().unwrap();
        let pid = child.id();
        self.process.start(child);
        if interactive && self.relay {
            let _ = self.events.send(Event::HostReady(pid));
        }
        let events = self.events;
        let process = &self.process;
        let relay = self.relay;
        let result = thread::scope(|scope| {
            let out = stdout.map(|pipe| {
                scope.spawn(move || {
                    if interactive || program {
                        super::output::program(pipe, events)
                    } else if private {
                        // Only two generated directory names are expected.
                        let mut pipe = pipe;
                        let mut limited = pipe.by_ref().take(256);
                        limited.read_to_end(report.ok_or(io::ErrorKind::InvalidData)?)?;
                        io::copy(&mut pipe, &mut io::sink())?;
                        Ok(())
                    } else {
                        console(pipe, events, report)
                    }
                })
            });
            let control = &stdin;
            let err = scope.spawn(move || {
                if program {
                    // A user's stderr is not the private debugger protocol.
                    return super::output::program(stderr, events);
                }
                let result = diagnostics(stderr, events, interactive, relay, |poll| {
                    let interrupt = process.signals.interrupt.swap(false, Ordering::AcqRel);
                    if poll {
                        let response = if interrupt {
                            b"pause\n".as_slice()
                        } else {
                            b"tick\n"
                        };
                        control
                            .lock()
                            .unwrap()
                            .as_mut()
                            .ok_or(io::ErrorKind::BrokenPipe)?
                            .write_all(response)?;
                    }
                    Ok(())
                });
                if result.is_err() {
                    process.kill();
                }
                result
            });
            let status = (|| {
                let mut pending = (!initial.is_empty()).then(|| initial.to_owned());
                loop {
                    let code = self.process.try_wait()?;
                    if let Some(feed) = &mut feed
                        && !self.process.cancelled()
                    {
                        feed.poll(events, code.as_ref().map(ExitStatus::success));
                    }
                    if let Some(code) = code {
                        return Ok::<_, io::Error>(code.code().unwrap_or(-1));
                    }
                    // Only plain programs have a line queue. Close their pipe
                    // on EOF without closing debugger or build channels.
                    if let Some(rx) = &lines {
                        match rx.try_recv() {
                            Ok(Some(data)) => pending = Some(data),
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            _ => {
                                stdin.lock().unwrap().take();
                                lines = None;
                            }
                        }
                    }
                    if let Some(data) = pending.take()
                        && let Err(error) = stdin
                            .lock()
                            .unwrap()
                            .as_mut()
                            .ok_or(io::ErrorKind::BrokenPipe)?
                            .write_all(data.as_bytes())
                        && error.kind() != io::ErrorKind::BrokenPipe
                    {
                        return Err(error);
                    }
                    match self.input.recv_timeout(Duration::from_millis(16)) {
                        Ok(Some(data)) if interactive => pending = Some(data),
                        Err(RecvTimeoutError::Timeout) => {}
                        _ => self.process.cancel(),
                    }
                }
            })();
            self.process.cleanup();
            if let Some(out) = out {
                out.join().unwrap()?;
            }
            err.join().unwrap()?;
            status
        });
        if self.process.cancelled() {
            Ok(None)
        } else {
            result.map(Some)
        }
    }
}

// Keep the beginning of build reports, including their product path.
// Program streams use the bounded rolling buffer in output.rs instead.
fn console(
    mut reader: impl Read,
    events: &Events,
    mut report: Option<&mut Vec<u8>>,
) -> io::Result<()> {
    let mut bytes = [0; 4096];
    let mut left = MAX_CONSOLE;
    let mut truncated = false;
    loop {
        let count = reader.read(&mut bytes)?;
        if count == 0 {
            return Ok(());
        }
        if let Some(path) = &mut report {
            let size = count.min((MAX_CONSOLE + 1).saturating_sub(path.len()));
            path.extend_from_slice(&bytes[..size]);
        }
        let used = count.min(left);
        if used > 0 && events.send(Event::Output(bytes[..used].to_vec())).is_err() {
            return Ok(());
        }
        left -= used;
        if used != count && !truncated {
            truncated = true;
            let _ = events.send(Event::Truncated);
        }
    }
}

fn diagnostics(
    reader: impl Read,
    events: &Events,
    interactive: bool,
    relay: bool,
    mut interrupt: impl FnMut(bool) -> io::Result<()>,
) -> io::Result<()> {
    let mut input = BufReader::new(reader);
    let mut line = Vec::new();
    let mut left = MAX_CONSOLE;
    loop {
        line.clear();
        let size = input
            .by_ref()
            .take(MAX_RECEIVE + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > MAX_RECEIVE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if interactive && let Some(payload) = line.strip_prefix(b"@lit:") {
            if !relay && payload.starts_with(b"{\"poll\":true}") {
                interrupt(true)?;
                continue;
            }
            let event = if relay {
                Event::Packet(payload.to_vec())
            } else {
                let event = wire::event(payload).ok_or(io::ErrorKind::InvalidData)?;
                if matches!(event, Event::Paused(_)) {
                    interrupt(false)?;
                }
                event
            };
            if events.send(event).is_err() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        } else if left > 0 {
            line.truncate(left);
            left -= line.len();
            let _ = events.send(Event::Output(line.clone()));
        }
    }
}

fn regular_file(path: &Path) -> io::Result<File> {
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        fs::remove_file(path)?;
    }
    File::create_new(path)
}

fn identical(left: &Path, right: &Path) -> io::Result<bool> {
    let mut a = File::open(left)?;
    let mut b = File::open(right)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut first, mut second) = ([0; 16384], [0; 16384]);
    loop {
        let count = a.read(&mut first)?;
        if count == 0 {
            return Ok(true);
        }
        b.read_exact(&mut second[..count])?;
        if first[..count] != second[..count] {
            return Ok(false);
        }
    }
}

// Only the developer installation may supply the host toolchain. A
// standalone installation inherits its host tools from the launch environment.
fn host_environment(config: &Value) -> Vec<(String, String)> {
    let mut environment = Vec::new();
    for key in [
        "PATH", "INCLUDE", "LIB", "LIBPATH", "TEMP", "TMP", "TMPDIR", "VSLANG",
    ] {
        if let Some(value) = config.get(key).and_then(Value::as_str) {
            environment.push((key.to_owned(), value.to_owned()));
        }
    }
    environment
}

// Explorer launches do not inherit a developer shell. Query an installed
// Visual Studio only when native debugging starts, on the debug thread.
// These overrides apply only to the compiler process.
#[cfg(all(windows, target_env = "msvc"))]
fn discover_visual_studio(build: &mut Command) -> io::Result<()> {
    use std::env;
    let configured = |key: &str| env::var_os(key).is_some_and(|value| !value.is_empty());
    if configured("INCLUDE") && configured("LIB") {
        return Ok(());
    }
    let Some(tool) = find_msvc_tools::find_tool(env::consts::ARCH, "cl.exe") else {
        return Ok(());
    };
    if !tool.path().is_absolute() || !tool.path().is_file() {
        return Ok(());
    }
    let install = tool
        .path()
        .ancestors()
        .find(|p| p.file_name().is_some_and(|s| s.eq_ignore_ascii_case("VC")))
        .and_then(Path::parent);
    let mut path = Vec::new();
    if let Some(root) = install {
        let tools = root.join("Common7/IDE/CommonExtensions/Microsoft/CMake");
        let cmake = tools.join("CMake/bin/cmake.exe");
        if cmake.is_file() && !configured("LITRITY_CMAKE") {
            build.env("LITRITY_CMAKE", cmake);
        }
        if tools.join("Ninja/ninja.exe").is_file() {
            path.push(tools.join("Ninja"));
        }
    }
    for (key, value) in tool.env() {
        if key.eq_ignore_ascii_case("PATH") {
            path.extend(env::split_paths(value).filter(|dir| dir.is_absolute()));
        } else {
            build.env(key, value);
        }
    }
    if !path.is_empty() {
        build.env("PATH", env::join_paths(path).map_err(io::Error::other)?);
    }
    Ok(())
}

fn configure_host(app: &Path, build: &mut Command) -> io::Result<()> {
    match crate::core_tools::config(&app.join("native-tools.json")) {
        Ok(config) => {
            if let Some(cmake) = config["cmake"].as_str().map(Path::new)
                && cmake.is_absolute()
                && cmake.is_file()
            {
                build
                    .env("LITRITY_CMAKE", cmake)
                    .envs(host_environment(&config));
                return Ok(());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    #[cfg(all(windows, target_env = "msvc"))]
    discover_visual_studio(build)?;
    Ok(())
}

// A successful single-file build reports one absolute path on stdout.
// Accept only the known program inside the session's locked build area.
fn debug_application(dir: &Path, output: &Path) -> io::Result<PathBuf> {
    let mut report = String::new();
    File::open(output)?
        .take(65537)
        .read_to_string(&mut report)?;
    let path = Path::new(report.trim_end_matches(['\r', '\n']));
    if report.len() > 65536 || !path.is_absolute() || !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let application = path.canonicalize()?;
    if !application.starts_with(dir)
        || application.file_name() != executable(dir, "litrity_program").file_name()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(application)
}

fn lock_debug(dir: &Path) -> io::Result<File> {
    if !dir.exists() {
        fs::create_dir(dir)?;
    }
    if !dir.symlink_metadata()?.is_dir() || dir.canonicalize()? != dir {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = dir.join("debug.lock");
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    lock.try_lock()?;
    Ok(lock)
}

struct NativeTools {
    dir: PathBuf,
    cmake: PathBuf,
    windows_build: Option<PathBuf>,
    environment: Vec<(String, String)>,
}

impl NativeTools {
    // This file is produced beside the executable by the developer build.
    // Never use a compiler path or a build command from an opened project.
    fn load(app: &Path, selected: Option<&Path>) -> io::Result<Self> {
        let config = crate::core_tools::config(&app.join("native-tools.json"))?;
        let absolute = |key: &str| {
            config
                .get(key)
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(io::ErrorKind::InvalidData)
        };
        let dir = match selected {
            Some(path) => path.to_owned(),
            None => absolute("build")?.canonicalize()?,
        };
        let cmake = absolute("cmake")?.canonicalize()?;
        if !dir.join("CMakeCache.txt").is_file() || !cmake.is_file() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let environment = host_environment(&config);
        // Only the developer toolchain can supply the UTF-8 console helper.
        // A project cannot select a script by placing it in its build tree.
        let windows_build = if cfg!(windows) && config.get("windowsBuild").is_some() {
            let path = absolute("windowsBuild")?;
            if !path.symlink_metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Some(path)
        } else {
            None
        };
        Ok(Self {
            dir,
            cmake,
            windows_build,
            environment,
        })
    }

    fn compile(&self, generated: &Path, events: &Events) -> io::Result<PathBuf> {
        let source = self.dir.join("studio/Program.cpp");
        let same =
            source.symlink_metadata().is_ok_and(|m| m.is_file()) && identical(&source, generated)?;
        if same {
            fs::remove_file(generated)?;
        } else {
            fs::rename(generated, &source)?;
        }
        let log = self.dir.join("studio/build.log");
        let output = regular_file(&log)?;
        let mut build = command(&self.cmake, &self.dir);
        if let Some(script) = &self.windows_build {
            build.arg("-P").arg(script);
        } else {
            build.args([
                "--build",
                ".",
                "--target",
                "litrity_debug_program",
                "--parallel",
                "2",
            ]);
        }
        let _ = events.send(Event::Build(Build::Step("build_compile")));
        let mut child = build
            .envs(self.environment.iter().cloned())
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?;
        let mut remaining = build_log::LIMIT;
        let mut offset = 0;
        let status = loop {
            let state = child.try_wait()?;
            build_log::tail(&log, &mut offset, &mut remaining, state.is_some(), events);
            if let Some(status) = state {
                break status;
            }
            thread::sleep(Duration::from_millis(100));
        };
        if !status.success() {
            return Err(io::Error::other(status.to_string()));
        }
        Ok(executable(&self.dir, "litrity_debug_program"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_cwd_uses_utf16_units_and_preserves_short_project_arguments() {
        assert!(!long_path(Path::new(&format!("{}💫", "가".repeat(257)))));
        assert!(long_path(Path::new(&format!("{}💫", "가".repeat(258)))));
        let dir = crate::files::test_folder("cwd").join("한글");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("읽기.litsproj");
        fs::write(&file, b"").unwrap();
        if !long_path(&file) {
            assert_eq!(&*project_cwd(&dir), dir.as_path());
            assert_eq!(project_argument(&file, &dir).unwrap(), ".");
            assert_eq!(
                project_argument(&dir.join("main.lits"), &dir).unwrap(),
                "main.lits"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn deep_project_uses_absolute_utf8_inputs_and_a_launchable_cwd() {
        let mut root = crate::files::test_folder("launch").join("프로젝트 작업 공간");
        while source_path(&root).unwrap().encode_utf16().count() < 285 {
            root.push("프로젝트 작업 공간");
        }
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let cwd = project_cwd(&root);
        assert!(!long_path(&cwd));
        let actual = cwd.canonicalize().unwrap();
        assert!(root.starts_with(&actual));
        assert_eq!(equivalent_cwd(&root).canonicalize().unwrap(), root);
        let executable = std::env::current_exe().unwrap();
        let mut probe = command(&executable, &cwd);
        assert!(probe.arg("--list").output().unwrap().status.success());
        for file in ["읽기.litsproj", "main.lits"] {
            let file = root.join(file);
            let arg = project_argument(&file, &cwd).unwrap();
            assert_eq!(arg, source_path(&file).unwrap());
            assert!(Path::new(&arg).is_absolute());
            assert!(arg.contains("프로젝트"));
        }
        let source = root.join("src/main.lits");
        let points = super::super::Points::from([((source.clone(), 3), String::new())]);
        let initial = super::super::commands(&points, super::super::Action::Continue).unwrap();
        assert!(initial.contains(&format!("b 3 {}\n", source_path(&source).unwrap())));
    }

    #[cfg(windows)]
    #[test]
    fn pinned_build_image_has_a_cacheable_absolute_name() {
        let root = crate::files::test_folder("compiler-args").join("도구 모음");
        fs::create_dir(&root).unwrap();
        let image = root.join("litrityc.exe");
        fs::write(&image, b"test").unwrap();
        let pinned = image.canonicalize().unwrap();
        let cmd = build_command(&pinned, &root);
        let program = Path::new(cmd.get_program());
        assert!(program.is_absolute());
        assert!(!program.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(program.canonicalize().unwrap(), pinned);
        assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
        fs::remove_file(&image).unwrap();
        assert_eq!(build_command(&pinned, &root).get_program(), pinned);
    }

    #[test]
    fn run_accepts_one_local_build_product_only() {
        let root = crate::files::test_folder("product");
        let dir = root.join("제품/debug");
        let generated = dir.join(".litrity/bundle-build/generated");
        fs::create_dir_all(&generated).unwrap();
        let vm = dir.join("입력.litb");
        let native = executable(&generated, "litrity_program");
        let other = executable(&generated, "other");
        let outside = root.join("sibling.litb");
        for file in [&vm, &native, &other, &outside] {
            fs::write(file, b"fixture").unwrap();
        }
        let report = |p: &Path| format!("{}\r\n", source_path(p).unwrap());
        let read = |target, value: &str| ordinary_product(&dir, target, value.as_bytes());
        assert_eq!(read(Target::Vm, &report(&vm)).unwrap(), vm);
        assert_eq!(read(Target::Native, &report(&native)).unwrap(), native);
        assert!(read(Target::Native, &report(&other)).is_err());
        assert!(read(Target::Vm, &report(&outside)).is_err());
        assert!(read(Target::Vm, &report(&native)).is_err());
        assert!(read(Target::Native, &report(&vm)).is_err());
        assert!(read(Target::Vm, "relative.litb\n").is_err());
        assert!(read(Target::Vm, &format!("{}{}", report(&vm), report(&vm))).is_err());
        assert!(read(Target::Vm, &format!("{}/../debug/입력.litb", dir.display())).is_err());
        assert!(ordinary_product(&dir, Target::Vm, b"\xff").is_err());
        #[cfg(unix)]
        {
            let link = dir.join("linked.litb");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(read(Target::Vm, &report(&link)).is_err());
        }
    }

    #[test]
    fn separates_debug_events_from_console() {
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        let bytes = b"diagnostic\n@lit:{\"frames\":[{\"file\":\"a\",\"line\":1,\"name\":\"f\",\"locals\":[]}]}\n";
        diagnostics(&bytes[..], &tx, true, false, |_| Ok(())).unwrap();
        assert!(matches!(rx.recv().unwrap(), Event::Output(data) if data == b"diagnostic\n"));
        assert!(
            matches!(rx.recv().unwrap(), Event::Paused(stack) if stack.frames[0].function == "f")
        );
        assert!(diagnostics(&b"@lit:bad\n"[..], &tx, true, false, |_| Ok(())).is_err());
    }

    #[test]
    fn limits_output_and_drains_the_rest() {
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let bytes = vec![b'x'; MAX_CONSOLE * 2];
        console(&bytes[..], &tx, None).unwrap();
        let mut output = 0;
        let mut truncated = 0;
        for event in rx.try_iter() {
            match event {
                Event::Output(data) => output += data.len(),
                Event::Truncated => truncated += 1,
                _ => panic!(),
            }
        }
        assert_eq!(output, MAX_CONSOLE);
        assert_eq!(truncated, 1);
    }
}
