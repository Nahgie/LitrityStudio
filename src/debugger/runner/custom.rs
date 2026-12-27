//! Studio owns the optional compiler command. The pinned Litrity compiler
//! only generates the unit and verifies its own embedded SDK. Never execute
//! text from a manifest or a preparation/build log.
use super::*;
use crate::core_tools::Tools;
use crate::native_command::{self, Template, Values};
use std::env;

pub(super) struct Invocation {
    id: u32,
    name: String,
    template: Template,
}

pub(super) enum Link {
    Ready(PathBuf, File),
    End(Option<i32>),
}

pub(super) struct Request<'a> {
    pub app: &'a Path,
    pub project: &'a Path,
    pub tools: &'a Tools,
    pub profile: Profile,
    pub output: &'a Path,
    pub debug: bool,
}

struct Inputs {
    source: PathBuf,
    include: PathBuf,
    runtime: PathBuf,
}

impl Inputs {
    fn needs_short_paths(&self, next: &Path) -> io::Result<bool> {
        // Some Windows drivers count bytes, others count UTF-16 units. The
        // UTF-8 length covers both. Include the header opened by the driver.
        let header = self.include.join("litrity-runtime.h");
        for path in [self.source.as_path(), &self.runtime, &header, next] {
            if source_path(path)?.len() >= 255 {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn plain_file(path: &Path) -> io::Result<()> {
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.len() == 0 || !project::plain(&m) || path.canonicalize()? != path {
        return Err(invalid());
    }
    Ok(())
}

fn inputs(output: &Path, report: &[u8]) -> io::Result<Inputs> {
    let text = std::str::from_utf8(report).map_err(|_| invalid())?;
    let mut lines = text.lines();
    let mut digest = |prefix: &str| -> io::Result<&str> {
        let line = lines.next().ok_or_else(invalid)?;
        let hex = line.strip_prefix(prefix).ok_or_else(invalid)?;
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        Ok(line)
    };
    let unit = output.join(digest("cpp-")?);
    let cache = output.join(".litrity");
    let include = cache.join(digest("sdk-")?);
    if lines.next().is_some()
        || ![output, &unit, &cache, &include]
            .into_iter()
            .all(project::directory)
    {
        return Err(invalid());
    }
    let source = unit.join("program.cpp");
    plain_file(&source)?;
    plain_file(&include.join("litrity-runtime.h"))?;
    let mut archive = None;
    for file in include.read_dir()? {
        let path = file?.path();
        if matches!(path.extension().and_then(|s| s.to_str()), Some("a" | "lib")) {
            plain_file(&path)?;
            if archive.replace(path).is_some() {
                return Err(invalid());
            }
        }
    }
    Ok(Inputs {
        source,
        include,
        runtime: archive.ok_or_else(invalid)?,
    })
}

// Resolve an explicit absolute name or a bare tool name on the configured
// host PATH. The process's project and output directories never take priority.
fn executable_path(program: &str, host: &Command) -> io::Result<PathBuf> {
    let path = Path::new(program);
    #[cfg(windows)]
    let mut file = path.to_owned();
    #[cfg(not(windows))]
    let file = path.to_owned();
    #[cfg(windows)]
    {
        if path.extension().is_none() {
            file.set_extension("exe");
        }
        if !file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    if path.is_absolute() {
        return file
            .is_file()
            .then_some(file)
            .ok_or(io::ErrorKind::NotFound.into());
    }
    let configured = host
        .get_envs()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .and_then(|(_, v)| v.map(ToOwned::to_owned));
    let fallback = env::var_os("PATH").unwrap_or_default();
    let found = configured
        .iter()
        .chain(std::iter::once(&fallback))
        .flat_map(env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file());
    #[cfg(all(windows, target_env = "msvc"))]
    let found = found.or_else(|| visual_studio_tool(&file));
    found.ok_or(io::ErrorKind::NotFound.into())
}

// Explorer does not inherit a Developer Command Prompt. The optional
// clang-cl component lives beside the MSVC tools, outside cl.exe's PATH.
// Explicit absolute paths and the user's configured tools take precedence.
#[cfg(all(windows, target_env = "msvc"))]
fn visual_studio_tool(file: &Path) -> Option<PathBuf> {
    let cl = file.as_os_str().eq_ignore_ascii_case("cl.exe");
    if !cl && !file.as_os_str().eq_ignore_ascii_case("clang-cl.exe") {
        return None;
    }
    let compiler = find_msvc_tools::find_tool(env::consts::ARCH, "cl.exe")?;
    let path = compiler.path();
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    if cl {
        return Some(path.to_owned());
    }
    let vc = path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("VC")))?;
    let bin = match env::consts::ARCH {
        "x86_64" => "x64/bin",
        "aarch64" => "ARM64/bin",
        "x86" => "bin",
        _ => return None,
    };
    let tool = vc.join("Tools/Llvm").join(bin).join(file);
    tool.is_file().then_some(tool)
}

fn tool(app: &Path, template: &Template, work: &Path) -> io::Result<Command> {
    let mut host = Command::new(&template.program);
    configure_host(app, &mut host)?;
    let executable = executable_path(&template.program, &host)?;
    let mut cmd = command(&executable, work);
    cmd.envs(host.get_envs().filter_map(|(k, v)| Some((k, v?))));
    cmd.stdin(Stdio::null());
    Ok(cmd)
}

// Requiring a fresh name prevents a successful no-op from launching an old
// executable. Keep the last successful product intact if compilation fails.
fn fresh(work: &Path) -> io::Result<PathBuf> {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).map_err(|_| io::ErrorKind::Other)?;
    let path = executable(work, &format!("b{:016x}", u64::from_le_bytes(nonce)));
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path),
        _ => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

fn publish(work: &Path, next: &Path) -> io::Result<PathBuf> {
    let product = executable(work, "litrity_program");
    publish_as(work, next, &product)?;
    Ok(product)
}

fn publish_as(work: &Path, next: &Path, product: &Path) -> io::Result<()> {
    if !project::directory(work) || next.parent() != Some(work) || product.parent() != Some(work) {
        return Err(invalid());
    }
    plain_file(next)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if next.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if product
        .symlink_metadata()
        .is_ok_and(|m| !m.is_file() || !project::plain(&m))
    {
        return Err(invalid());
    }
    fs::rename(next, product)
}

// cl/link and clang-cl may reject absolute paths that the compiler and Rust
// can open. Keep their inputs private to this invocation, including the SDK.
// Never hand an external command a writable hard link into either cache.
struct ShortWork {
    dir: PathBuf,
}

impl ShortWork {
    fn create(base: &Path) -> io::Result<Self> {
        if !base.is_absolute() || !project::plain(&base.symlink_metadata()?) {
            return Err(invalid());
        }
        let base = base.canonicalize()?;
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| io::ErrorKind::Other)?;
        let dir = base.join(format!("lit-{:032x}", u128::from_le_bytes(nonce)));
        fs::create_dir(&dir)?;
        let stage = Self { dir };
        if !project::directory(&stage.dir) {
            return Err(invalid());
        }
        Ok(stage)
    }

    fn prepare(&self, input: &Inputs, next: &Path) -> io::Result<Inputs> {
        let include = self.dir.join("sdk");
        let files = Inputs {
            source: self.dir.join("program.cpp"),
            runtime: include.join(input.runtime.file_name().ok_or_else(invalid)?),
            include,
        };
        if files.needs_short_paths(next)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Temporary directory is too long for the native compiler",
            ));
        }
        fs::create_dir(&files.include)?;
        copy_new(&input.source, &files.source)?;
        copy_new(
            &input.include.join("litrity-runtime.h"),
            &files.include.join("litrity-runtime.h"),
        )?;
        copy_new(&input.runtime, &files.runtime)?;
        Ok(files)
    }

    fn publish(&self, work: &Path, next: &Path) -> io::Result<PathBuf> {
        if next.parent() != Some(&self.dir)
            || !project::directory(&self.dir)
            || !project::directory(work)
        {
            return Err(invalid());
        }
        plain_file(next)?;
        // The profile and TEMP can be on different volumes. Always finish
        // with a same-directory rename, and install the executable last.
        let transfer = |from: &Path, to: &Path| -> io::Result<()> {
            let pending = fresh(work)?;
            copy_new(from, &pending)?;
            let result = publish_as(work, &pending, to);
            if result.is_err() {
                let _ = fs::remove_file(pending);
            }
            result
        };
        for entry in self.dir.read_dir()? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("pdb"))
            {
                transfer(&path, &work.join(entry.file_name()))?;
            }
        }
        let product = executable(work, "litrity_program");
        transfer(next, &product)?;
        Ok(product)
    }
}

impl Drop for ShortWork {
    fn drop(&mut self) {
        if project::directory(&self.dir) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    plain_file(from)?;
    let mut source = File::open(from)?;
    let mut target = File::create_new(to)?;
    let result = io::copy(&mut source, &mut target).and_then(|written| {
        if written > 0 && written == source.metadata()?.len() {
            target.flush()
        } else {
            Err(invalid())
        }
    });
    drop(target);
    if result.is_err() {
        let _ = fs::remove_file(to);
    }
    result
}

impl Session<'_> {
    fn command_error(&self, msg: &'static str) -> io::Error {
        let _ = self.events.send(Event::Build(Build::Step(msg)));
        io::ErrorKind::InvalidInput.into()
    }

    pub(super) fn custom_command(
        &self,
        app: &Path,
        selection: Selection,
        tools: &Tools,
    ) -> io::Result<Option<Invocation>> {
        if selection.target != Target::Native {
            return Ok(None);
        }
        let data = crate::settings::read_object(app)?;
        let profiles =
            native_command::Profiles::read(&data).map_err(|key| self.command_error(key))?;
        let Some(active) = profiles.selected() else {
            return Ok(None);
        };
        let Some(template) = Template::parse(active.line(selection.profile))
            .map_err(|key| self.command_error(key))?
        else {
            return Ok(None);
        };
        if !tools.native_commands {
            return Err(self.command_error("command_compiler"));
        }
        Ok(Some(Invocation {
            id: active.id,
            name: active.name.clone(),
            template,
        }))
    }

    pub(super) fn custom_link(
        &self,
        request: Request<'_>,
        command: Invocation,
    ) -> io::Result<Link> {
        let Invocation { id, name, template } = command;
        let Request {
            app,
            project,
            tools,
            profile,
            output,
            debug,
        } = request;
        let verify = || -> io::Result<()> {
            if Tools::for_debug(app)?.pin(app).as_ref() != Ok(tools) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Compiler changed during build",
                ));
            }
            Ok(())
        };
        let root = project.parent().ok_or_else(invalid)?;
        let project_name = source_path(project)?;
        let mut report = Vec::new();
        let cwd = project_cwd(root);
        let mut prepare = build_command(
            &tools.engine,
            if debug {
                output.parent().ok_or_else(invalid)?
            } else {
                &cwd
            },
        );
        let entry = if debug {
            tools
                .mode(&mut prepare, "prepare-debug")
                .arg(profile.name());
            format!("{project_name}\n")
        } else {
            tools
                .mode(&mut prepare, "prepare")
                .args(["native", profile.name(), &project_name]);
            String::new()
        };
        let _ = self
            .events
            .send(Event::Build(Build::Step("command_prepare")));
        let status = self.drive(&mut prepare, Mode::Inputs(&entry, &mut report), None)?;
        if self.process.cancelled() || status != Some(0) {
            return Ok(Link::End(status));
        }
        verify()?;
        let mut input = inputs(output, &report)?;
        // Keep each profile's intermediates, logs and last successful
        // product separate, including tools which always emit program.obj.
        let base = output.join(".litrity/studio-build");
        if !base.exists() {
            match fs::create_dir(&base) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        if !project::directory(&base) {
            return Err(invalid());
        }
        let work = base.join(format!("{id:08x}"));
        let lock = lock_debug(&work)?;
        let mut next = fresh(&work)?;
        let stage = if cfg!(windows) && input.needs_short_paths(&next)? {
            let stage = ShortWork::create(&env::temp_dir())?;
            next = fresh(&stage.dir)?;
            input = stage.prepare(&input, &next)?;
            Some(stage)
        } else {
            None
        };
        let tool_work = stage.as_ref().map_or(&work, |s| &s.dir);
        let data = Values {
            source: &source_path(&input.source)?,
            include: &source_path(&input.include)?,
            runtime: &source_path(&input.runtime)?,
            output: &source_path(&next)?,
            project: &project_name,
            project_dir: &source_path(root)?,
            work: &source_path(tool_work)?,
            profile,
            debugger: debug,
        };
        let mut build = tool(app, &template, tool_work).inspect_err(|_| {
            let _ = self
                .events
                .send(Event::Build(Build::Step("command_missing")));
        })?;
        let args = template
            .expand(&data)
            .map_err(|key| self.command_error(key))?;
        build.args(args);
        let _ = self.events.send(Event::Build(Build::Step("command_run")));
        let _ = self.events.send(Event::Build(Build::Lines(format!(
            "{} · {} · {}",
            name,
            profile.name(),
            template.program
        ))));
        let status = self.drive(&mut build, Mode::Tool(""), None)?;
        if self.process.cancelled() || status != Some(0) {
            return Ok(Link::End(status));
        }
        verify()?;
        let file = match &stage {
            Some(stage) => stage.publish(&work, &next),
            None => publish(&work, &next),
        }
        .inspect_err(|_| {
            let _ = self
                .events
                .send(Event::Build(Build::Step("command_product")));
        })?;
        Ok(Link::Ready(file, lock))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_limits_apply_to_expanded_paths_including_utf8() {
        let mut files = Inputs {
            source: "program.cpp".into(),
            include: "sdk".into(),
            runtime: "runtime.lib".into(),
        };
        let output = Path::new("program.exe");
        for n in [240, 254, 255, 260] {
            files.source = "x".repeat(n).into();
            assert_eq!(files.needs_short_paths(output).unwrap(), n >= 255);
        }
        files.source = "가".repeat(85).into();
        assert!(files.needs_short_paths(output).unwrap());
        files.source = "program.cpp".into();
        assert!(
            files
                .needs_short_paths(Path::new(&"a".repeat(255)))
                .unwrap()
        );
        files.include = "a".repeat(240).into();
        assert!(files.needs_short_paths(output).unwrap());
        files.include = "sdk".into();
        files.runtime = "a".repeat(255).into();
        assert!(files.needs_short_paths(output).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn short_work_is_private_and_publishes_to_the_locked_profile() {
        let base = crate::files::test_folder("short");
        let deep = base
            .join("한국어 경로-".repeat(16))
            .join("nested".repeat(30));
        let sdk = deep.join("sdk");
        fs::create_dir_all(&sdk).unwrap();
        let input = Inputs {
            source: deep.join("program.cpp"),
            runtime: sdk.join("litrity-studio-runtime.lib"),
            include: sdk,
        };
        fs::write(&input.source, "unit").unwrap();
        fs::write(input.include.join("litrity-runtime.h"), "header").unwrap();
        fs::write(&input.runtime, "library").unwrap();
        let work = deep.join("00000011");
        let _lock = lock_debug(&work).unwrap();
        let last = executable(&work, "litrity_program");
        fs::write(&last, "previous").unwrap();
        assert!(input.needs_short_paths(&last).unwrap());
        let stage = ShortWork::create(&base).unwrap();
        let dir = stage.dir.clone();
        let other = ShortWork::create(&base).unwrap();
        assert_ne!(dir, other.dir);
        let next = fresh(&dir).unwrap();
        let short = stage.prepare(&input, &next).unwrap();
        assert!(!short.needs_short_paths(&next).unwrap());
        assert_eq!(fs::read(&short.source).unwrap(), b"unit");
        assert_eq!(
            fs::read(short.include.join("litrity-runtime.h")).unwrap(),
            b"header"
        );
        assert_eq!(fs::read(&short.runtime).unwrap(), b"library");
        fs::write(&short.runtime, "changed").unwrap();
        assert!(copy_new(&input.runtime, &short.runtime).is_err());
        assert_eq!(fs::read(&input.runtime).unwrap(), b"library");
        assert!(stage.publish(&work, &next).is_err());
        fs::write(&next, []).unwrap();
        assert!(stage.publish(&work, &next).is_err());
        assert_eq!(fs::read(&last).unwrap(), b"previous");
        fs::write(&next, "program").unwrap();
        fs::write(dir.join("program.pdb"), "symbols").unwrap();
        assert_eq!(stage.publish(&work, &next).unwrap(), last);
        drop(stage);
        assert!(!dir.exists());
        assert!(other.dir.is_dir());
        assert_eq!(fs::read(last).unwrap(), b"program");
        assert_eq!(fs::read(work.join("program.pdb")).unwrap(), b"symbols");
    }

    #[test]
    fn accepts_only_the_expected_sdk_and_unit() {
        let dir = crate::files::test_folder("command-sdk");
        let unit = format!("cpp-{}", "1".repeat(64));
        let sdk = format!("sdk-{}", "e".repeat(64));
        let include = dir.join(".litrity").join(&sdk);
        fs::create_dir_all(&include).unwrap();
        fs::create_dir(dir.join(&unit)).unwrap();
        fs::write(dir.join(&unit).join("program.cpp"), b"test").unwrap();
        fs::write(include.join("litrity-runtime.h"), b"test").unwrap();
        fs::write(include.join("archive.lib"), b"test").unwrap();
        let report = format!("{unit}\r\n{sdk}\r\n");
        assert_eq!(inputs(&dir, report.as_bytes()).unwrap().include, include);
        for bad in [
            format!("{report}x"),
            format!("../{report}"),
            format!("{unit}\n../{sdk}"),
            "x".into(),
        ] {
            assert!(inputs(&dir, bad.as_bytes()).is_err());
        }
        fs::write(include.join("other.a"), b"test").unwrap();
        assert!(inputs(&dir, report.as_bytes()).is_err());
    }

    #[test]
    fn no_op_or_empty_output_cannot_select_a_previous_build() {
        let dir = crate::files::test_folder("command-output");
        let last = executable(&dir, "litrity_program");
        fs::write(&last, b"old").unwrap();
        let next = fresh(&dir).unwrap();
        assert!(publish(&dir, &next).is_err());
        fs::write(&next, []).unwrap();
        assert!(publish(&dir, &next).is_err());
        assert_eq!(fs::read(&last).unwrap(), b"old");
        #[cfg(unix)]
        {
            fs::remove_file(&next).unwrap();
            std::os::unix::fs::symlink(&last, &next).unwrap();
            assert!(publish(&dir, &next).is_err());
        }
    }
}
