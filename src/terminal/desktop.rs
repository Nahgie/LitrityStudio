use std::ffi::OsString;
use std::io;
use std::process::{Child, Command, Stdio};

fn spawn(cmd: &mut Command) -> io::Result<Child> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

pub(super) fn secret(args: &mut impl Iterator<Item = OsString>) -> Option<String> {
    #[cfg(windows)]
    {
        let _ = args;
        std::env::var("LITRITY_TERMINAL_SESSION").ok()
    }
    #[cfg(not(windows))]
    {
        args.next()?.into_string().ok()
    }
}

pub(super) fn launch(port: u16, secret: &str) -> io::Result<Child> {
    let app = std::env::current_exe()?;
    #[cfg(test)]
    let app = std::env::var_os("LITRITY_STUDIO_TERMINAL_EXE")
        .map(std::path::PathBuf::from)
        .unwrap_or(app);
    let port = port.to_string();
    #[cfg(test)]
    if let Some(driver) = std::env::var_os("LITRITY_STUDIO_PTY_DRIVER") {
        let Some(python) = std::env::var_os("LITRITY_STUDIO_PTY_PYTHON") else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let out =
            std::env::var_os("LITRITY_STUDIO_PTY_OUTPUT").ok_or(io::ErrorKind::InvalidInput)?;
        #[cfg(windows)]
        let app = std::env::current_exe()?;
        return spawn(
            Command::new(python)
                .arg("-B")
                .arg(driver)
                .arg(&app)
                .arg(out)
                .arg(&port)
                .env("LITRITY_TERMINAL_SESSION", secret),
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // This is a GUI-subsystem executable. Request a separate new console
        // and never borrow the launching developer shell or its code page.
        spawn(
            Command::new(app)
                .arg("--studio-terminal")
                .arg(port)
                .env("LITRITY_TERMINAL_SESSION", secret)
                .creation_flags(0x10),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let candidates = [
            ("/usr/bin/x-terminal-emulator", "-e"),
            ("/usr/bin/gnome-terminal", "--"),
            ("/usr/bin/konsole", "-e"),
            ("/usr/bin/xfce4-terminal", "-x"),
            ("/usr/bin/kitty", ""),
            ("/usr/bin/alacritty", "-e"),
            ("/usr/bin/foot", ""),
            ("/usr/bin/xterm", "-e"),
            ("/usr/local/bin/xterm", "-e"),
        ];
        for (path, flag) in candidates {
            if std::path::Path::new(path).is_file() {
                let mut cmd = Command::new(path);
                if !flag.is_empty() {
                    cmd.arg(flag);
                }
                if let Ok(child) = spawn(cmd.arg(&app).args(["--studio-terminal", &port, secret])) {
                    return Ok(child);
                }
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }
    #[cfg(target_os = "macos")]
    {
        // Only the Studio binary and the connection parameters enter this
        // command. AppleScript quotes each argument for the login shell.
        const SCRIPT: &str = r#"on run argv
            set cmd to "exec " & quoted form of (item 1 of argv) & " --studio-terminal " & quoted form of (item 2 of argv) & " " & quoted form of (item 3 of argv)
            tell application "Terminal"
                activate
                do script cmd
            end tell
        end run"#;
        spawn(
            Command::new("/usr/bin/osascript")
                .arg("-e")
                .arg(SCRIPT)
                .arg(app)
                .arg(port)
                .arg(secret),
        )
    }
}

#[cfg(windows)]
pub(super) fn prepare() -> io::Result<(std::fs::File, std::fs::File)> {
    use std::fs::OpenOptions;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{
        AllocConsole, GetConsoleCP, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetConsoleTitleW, SetStdHandle,
    };
    // SAFETY: These calls operate on the dedicated helper process before
    // any console reader starts. Only the helper creates a console.
    if unsafe { GetConsoleCP() == 0 && AllocConsole() == 0 } {
        return Err(io::Error::last_os_error());
    }
    let input = OpenOptions::new().read(true).write(true).open("CONIN$")?;
    let output = OpenOptions::new().read(true).write(true).open("CONOUT$")?;
    let title: Vec<u16> = "Litrity Studio  ·  Terminal\0".encode_utf16().collect();
    // SAFETY: Both files are retained for the entire console session.
    // Rust's terminal streams use wide character console I/O on Windows.
    unsafe {
        if SetStdHandle(STD_INPUT_HANDLE, input.as_raw_handle()) == 0
            || SetStdHandle(STD_OUTPUT_HANDLE, output.as_raw_handle()) == 0
            || SetStdHandle(STD_ERROR_HANDLE, output.as_raw_handle()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        SetConsoleTitleW(title.as_ptr());
    }
    Ok((input, output))
}

#[cfg(not(windows))]
pub(super) fn prepare() -> io::Result<()> {
    use std::io::IsTerminal;
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        Ok(())
    } else {
        Err(io::ErrorKind::NotConnected.into())
    }
}
