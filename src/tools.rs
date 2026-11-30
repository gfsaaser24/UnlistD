//! One home for the helper programs RustTube starts: where each is found, and
//! how a started one is ended together with everything it started.

use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// Where a helper program is, as an absolute path: the copy shipped next to
/// the app (inside the macOS bundle and the Windows zip) first, then the first
/// one on PATH, which is what development builds use. `name` has no `.exe`.
/// `None` when neither place has it. PATH is read here; the program is never
/// run to find out.
pub fn locate(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from));
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_in(beside.into_iter().chain(std::env::split_paths(&path)), &file)
}

/// The first of `dirs` that holds a file called `file`. A relative entry
/// means "wherever the app was started from" and is skipped.
fn find_in(dirs: impl Iterator<Item = PathBuf>, file: &str) -> Option<PathBuf> {
    dirs.filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(file))
        .find(|candidate| candidate.is_file())
}

/// The yt-dlp to run. When it is in neither place its bare name is returned,
/// so starting it fails with "not found" and the caller says how to install it.
pub fn ytdlp() -> PathBuf {
    locate("yt-dlp").unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

/// Wait for a child until `deadline`. One still running by then is ended, and
/// so is one that cannot be asked; both answer `None`.
pub fn wait_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// A helper program together with every process it starts.
///
/// The bundled `yt-dlp.exe` is a one-file build: the process the app starts
/// unpacks itself and starts a second one that does the work, and that one
/// starts ffmpeg. Ending only the first leaves the other two running. On
/// Windows the child is therefore put in a job object, and ending the job
/// ends everything in it. The job is set to end its processes when its last
/// handle closes, so they also go when this value is dropped and when the app
/// exits or crashes.
///
/// Elsewhere this only wraps the child.
pub struct Job {
    child: Child,
    #[cfg(windows)]
    handle: JobHandle,
}

impl Job {
    /// Start `command` in a job of its own, without a console window.
    ///
    /// The child is created suspended and resumed only once it is in the job.
    /// Started running, it could start a process of its own first, and that
    /// process would be outside the job.
    #[cfg(windows)]
    pub fn spawn(command: &mut Command) -> std::io::Result<Job> {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

        // No name, default security: the handle is not inherited by children.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let handle = JobHandle(handle);

        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                handle.0,
                JobObjectExtendedLimitInformation,
                &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }

        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        let started = if unsafe { AssignProcessToJobObject(handle.0, child.as_raw_handle()) } == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            resume(child.id())
        };
        if let Err(err) = started {
            // Still suspended, or outside the job: it must not be left behind.
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(Job { child, handle })
    }

    #[cfg(not(windows))]
    pub fn spawn(command: &mut Command) -> std::io::Result<Job> {
        Ok(Job { child: command.spawn()? })
    }

    /// End every process in the job. Ending one that already ended is not an
    /// error.
    pub fn kill(&mut self) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if unsafe { TerminateJobObject(self.handle.0, 1) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            self.child.kill()
        }
    }

    /// The process that was started, for its pipes and its exit status.
    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

/// Closes the job when dropped, which ends whatever is still running in it.
#[cfg(windows)]
struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

// A job handle is a number the kernel hands out. It is only ever passed back
// to kernel calls, which take it from any thread.
#[cfg(windows)]
unsafe impl Send for JobHandle {}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Let a process that was created suspended run. The standard library keeps
/// the process handle and closes the handle of its one thread, so the thread
/// is looked up in a snapshot of the system's threads.
#[cfg(windows)]
fn resume(process: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut resumed = false;
    let mut more = unsafe { Thread32First(snapshot, &mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == process {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                // ResumeThread answers the previous suspend count, or all
                // ones when it failed.
                resumed |= unsafe { ResumeThread(thread) } != u32::MAX;
                unsafe { CloseHandle(thread) };
            }
        }
        more = unsafe { Thread32Next(snapshot, &mut entry) };
    }
    unsafe { CloseHandle(snapshot) };
    if resumed {
        Ok(())
    } else {
        Err(std::io::Error::other("the program was created but could not be started"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusttube-tools-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_program_is_found_in_the_first_folder_that_has_it() {
        let base = scratch("find");
        let (empty, first, second) = (base.join("empty"), base.join("first"), base.join("second"));
        for dir in [&empty, &first, &second] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(first.join("ffmpeg.exe"), b"").unwrap();
        std::fs::write(second.join("ffmpeg.exe"), b"").unwrap();
        // A folder with the program's name is not the program.
        std::fs::create_dir_all(empty.join("ffmpeg.exe")).unwrap();

        let dirs = vec![empty.clone(), first.clone(), second.clone()];
        assert_eq!(find_in(dirs.into_iter(), "ffmpeg.exe"), Some(first.join("ffmpeg.exe")));
        assert_eq!(find_in(vec![empty.clone()].into_iter(), "ffmpeg.exe"), None);
        assert_eq!(find_in(vec![first, second].into_iter(), "ffprobe.exe"), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// PATH can hold relative entries and empty ones, which mean "wherever the
    /// app was started from". A program found that way has no absolute path,
    /// and that folder is not one the user chose to run programs from. Tests
    /// run in the package folder, so its `Cargo.toml` is the file a relative
    /// search would find.
    #[test]
    fn a_relative_folder_is_never_searched() {
        let here = std::env::current_dir().unwrap();
        assert!(here.join("Cargo.toml").is_file());
        assert_eq!(find_in(vec![PathBuf::new(), PathBuf::from(".")].into_iter(), "Cargo.toml"), None);
        assert_eq!(find_in(vec![here.clone()].into_iter(), "Cargo.toml"), Some(here.join("Cargo.toml")));
    }

    #[test]
    fn a_child_that_outlives_its_deadline_is_ended() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        let mut child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the slow program starts");
        let started = Instant::now();
        assert!(wait_until(&mut child, started + Duration::from_millis(300)).is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
        // Ended and reaped: asking again answers at once.
        assert!(matches!(child.try_wait(), Ok(Some(_))));
    }

    /// The process `cmd` starts is the stand-in for the worker yt-dlp's
    /// one-file build starts: ending only `cmd` would leave it running.
    #[cfg(windows)]
    #[test]
    fn ending_a_job_ends_the_process_its_child_started() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

        let mut command = Command::new("cmd");
        command
            .args(["/c", "ping -n 30 127.0.0.1 >NUL"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut job = Job::spawn(&mut command).expect("cmd starts inside a job");
        let cmd = job.child_mut().id();

        // cmd needs a moment to start ping.
        let deadline = Instant::now() + Duration::from_secs(10);
        let ping = loop {
            if let Some(pid) = child_named(cmd, "ping.exe") {
                break pid;
            }
            assert!(Instant::now() < deadline, "cmd never started ping");
            std::thread::sleep(Duration::from_millis(50));
        };
        // A handle keeps the process object, so the wait below is about this
        // ping and not about whatever is given its number next.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, ping) };
        assert!(!handle.is_null(), "ping could not be opened");

        job.kill().expect("the job ends");

        let ended = unsafe { WaitForSingleObject(handle, 3000) };
        unsafe { CloseHandle(handle) };
        assert_eq!(ended, WAIT_OBJECT_0, "ping outlived its job");
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(job.child_mut().try_wait(), Ok(None)) {
            assert!(Instant::now() < deadline, "cmd outlived its job");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// The process with this name whose parent is `parent`.
    #[cfg(windows)]
    fn child_named(parent: u32, name: &str) -> Option<u32> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };

        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        assert!(snapshot != INVALID_HANDLE_VALUE, "the process list could not be read");
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
        while more != 0 {
            let length = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..length]);
            if entry.th32ParentProcessID == parent && exe.eq_ignore_ascii_case(name) {
                found = Some(entry.th32ProcessID);
            }
            more = unsafe { Process32NextW(snapshot, &mut entry) };
        }
        unsafe { CloseHandle(snapshot) };
        found
    }
}
