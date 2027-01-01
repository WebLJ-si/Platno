use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    // Inside an AppImage, host programs must not load the bundled libraries.
    if let (Some(appdir), Some(libs)) = (env::var_os("APPDIR"), env::var_os("LD_LIBRARY_PATH")) {
        let host = env::split_paths(&libs).filter(|dir| !dir.starts_with(&appdir));
        command.env("LD_LIBRARY_PATH", env::join_paths(host).unwrap_or_default());
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
    command
}

fn tool(name: &str) -> Option<PathBuf> {
    let filename = format!("{name}{}", env::consts::EXE_SUFFIX);
    let override_path = env::var_os(format!("SMART_MEDIA_{}", name.to_uppercase()))
        .filter(|value| !value.is_empty());
    let wanted = override_path
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(filename));
    let mut dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .collect();
    #[cfg(unix)]
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    #[cfg(windows)]
    {
        dirs.push(PathBuf::from(r"C:\ffmpeg\bin"));
        for (var, subdir) in [
            ("ProgramFiles", r"ffmpeg\bin"),
            ("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
            ("USERPROFILE", r"scoop\shims"),
            ("ChocolateyInstall", "bin"),
        ] {
            if let Some(base) = env::var_os(var) {
                dirs.push(PathBuf::from(base).join(subdir));
            }
        }
    }
    dirs.into_iter().map(|dir| dir.join(&wanted)).find(|path| {
        let Ok(metadata) = path.metadata() else {
            return false;
        };
        #[cfg(unix)]
        if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 == 0 {
            return false;
        }
        metadata.is_file()
    })
}

pub fn start(data: &Path) -> io::Result<(Child, Vec<&'static str>)> {
    fs::create_dir_all(data)?;
    let mut guardian = command(env::current_exe()?);
    guardian
        .arg("--supervise")
        .current_dir(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(data.join("startup.log"))?)
        .env("SMART_MEDIA_DATA", data)
        .env("SMART_MEDIA_HOST", "127.0.0.1")
        .env(
            "SMART_MEDIA_PORT",
            fs::read_to_string(data.join("desktop.port"))
                .ok()
                .and_then(|value| value.trim().parse::<u16>().ok())
                .unwrap_or(0)
                .to_string(),
        )
        .env_remove("SMART_MEDIA_COOKIE_SECURE")
        .env("SMART_MEDIA_UPDATE_CHECK", "off")
        .env("SMART_MEDIA_DISTRIBUTION", "desktop");
    let mut missing = vec![];
    for name in ["ffmpeg", "ffprobe"] {
        if let Some(path) = tool(name) {
            guardian.env(format!("SMART_MEDIA_{}", name.to_uppercase()), path);
        } else {
            missing.push(name);
        }
    }
    Ok((guardian.spawn()?, missing))
}

#[cfg(unix)]
fn contain() -> io::Result<()> {
    if unsafe { libc::setpgid(0, 0) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn contain() -> io::Result<()> {
    use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn supervise() -> io::Result<()> {
    contain()?;
    let executable = env::current_exe()?
        .with_file_name(format!("platno-media-server{}", env::consts::EXE_SUFFIX));
    let mut server = command(executable).stdin(Stdio::null()).spawn()?;
    let (closed, parent) = mpsc::channel();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = closed.send(());
    });
    loop {
        if server.try_wait()?.is_some() {
            break;
        }
        if parent.recv_timeout(Duration::from_millis(150)) != Err(mpsc::RecvTimeoutError::Timeout) {
            #[cfg(unix)]
            unsafe {
                libc::kill(server.id() as i32, libc::SIGTERM);
            }
            #[cfg(windows)]
            let _ = server.kill();
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && server.try_wait()?.is_none() {
                thread::sleep(Duration::from_millis(25));
            }
            break;
        }
    }
    #[cfg(unix)]
    unsafe {
        libc::killpg(libc::getpgrp(), libc::SIGKILL);
    }
    Ok(())
}
