//! One home for the helper programs Unlisted starts: where each is found, and
//! how a started one is ended together with everything it started.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// Rewrites this process's PATH so that no folder on it is reached through a
/// link. Call it once, first thing in `main`, before any thread exists: every
/// helper program started later inherits the result, and so does the yt-dlp
/// that libmpv starts by itself inside this process.
///
/// yt-dlp looks through every folder on PATH for programs it can use. Windows
/// can refuse to let it walk through a junction ("the path cannot be traversed
/// because it contains an untrusted mount point", error 448), and yt-dlp then
/// fails the video instead of skipping the folder. The folder that showed this
/// belonged to an unrelated program whose installer had put a junction on
/// PATH. Naming the folder the link leads to keeps whatever is in it usable.
pub fn mend_path() {
    let Some(path) = std::env::var_os("PATH") else { return };
    let mended = mended_path(std::env::split_paths(&path), through_a_link, resolved);
    match std::env::join_paths(mended) {
        Ok(joined) if joined != path => std::env::set_var("PATH", joined),
        Ok(_) => {}
        // A folder name that cannot be written back: leave PATH as it was.
        Err(err) => eprintln!("[tools] PATH was left as it is: {err}"),
    }
}

/// The folders of a PATH with each one that `linked` says is reached through
/// a link replaced by what `resolve` makes of it, or left out when it makes
/// nothing. The order, and every other folder, stays as it was.
fn mended_path(
    dirs: impl Iterator<Item = PathBuf>,
    linked: impl Fn(&Path) -> bool,
    resolve: impl Fn(&Path) -> Option<PathBuf>,
) -> Vec<PathBuf> {
    dirs.filter_map(|dir| if linked(&dir) { resolve(&dir) } else { Some(dir) }).collect()
}

/// Whether the folder, or a folder above it, is a symbolic link or a junction.
/// A folder Windows refuses to look at because a link on the way is not
/// trusted counts as one, so that it is resolved or left out; one that cannot
/// be looked at for another reason (a network drive that is offline, a folder
/// the user may not read) stays on PATH as it was.
fn through_a_link(dir: &Path) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    dir.ancestors()
        .filter(|part| part.parent().is_some())
        .any(|part| match std::fs::symlink_metadata(part) {
            Ok(meta) => meta.file_type().is_symlink(),
            Err(err) => refused_for_a_link(&err),
        })
}

/// "The path cannot be traversed because it contains an untrusted mount
/// point": what Windows answers, instead of looking, in a process that only
/// follows links it trusts.
const ERROR_UNTRUSTED_MOUNT_POINT: i32 = 448;

fn refused_for_a_link(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(ERROR_UNTRUSTED_MOUNT_POINT)
}

/// The folder a linked folder leads to, in the plain form PATH takes.
fn resolved(dir: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(dir).ok().map(plain)
}

/// A path without the `\\?\` that Windows puts in front of a resolved one:
/// programs that search PATH do not all understand it. `\\?\C:\x` becomes
/// `C:\x` and `\\?\UNC\server\share\x` becomes `\\server\share\x`; any other
/// long form (a volume with no drive letter) is kept as it is.
fn plain(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else { return path };
    let Some(rest) = text.strip_prefix(r"\\?\") else { return path };
    if rest.as_bytes().get(1) == Some(&b':') {
        return PathBuf::from(rest);
    }
    match rest.get(..4) {
        Some(unc) if unc.eq_ignore_ascii_case(r"UNC\") => PathBuf::from(format!(r"\\{}", &rest[4..])),
        _ => path,
    }
}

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
        let dir = std::env::temp_dir().join(format!("unlisted-tools-{name}-{}", uuid::Uuid::new_v4()));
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

    #[test]
    fn a_linked_folder_on_path_is_replaced_by_where_it_leads() {
        let dirs = ["/bin", "/apps/current/bin", "/usr/bin"].map(PathBuf::from);
        let mended = mended_path(
            dirs.into_iter(),
            |dir| dir.starts_with("/apps/current"),
            |_| Some(PathBuf::from("/apps/1.2.3/bin")),
        );
        assert_eq!(mended, ["/bin", "/apps/1.2.3/bin", "/usr/bin"].map(PathBuf::from));
    }

    #[test]
    fn a_linked_folder_that_leads_nowhere_is_left_out() {
        let dirs = ["/bin", "/broken"].map(PathBuf::from);
        let mended = mended_path(dirs.into_iter(), |dir| dir == Path::new("/broken"), |_| None);
        assert_eq!(mended, [PathBuf::from("/bin")]);
    }

    #[test]
    fn a_path_without_links_is_not_resolved_at_all() {
        let dirs = ["/bin", "/usr/bin"].map(PathBuf::from);
        let mended = mended_path(dirs.clone().into_iter(), |_| false, |_| panic!("nothing to resolve"));
        assert_eq!(mended, dirs);
    }

    #[test]
    fn a_resolved_path_loses_its_long_prefix_on_a_drive_and_on_a_network_share() {
        assert_eq!(plain(PathBuf::from(r"\\?\C:\Tools\bin")), PathBuf::from(r"C:\Tools\bin"));
        assert_eq!(plain(PathBuf::from(r"\\?\C:\Wérkzeug\bin")), PathBuf::from(r"C:\Wérkzeug\bin"));
        // A linked folder on a mapped network drive resolves to its share.
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\server\share\bin")), PathBuf::from(r"\\server\share\bin"));
        // A volume with no drive letter has no plain form.
        let volume = PathBuf::from(r"\\?\Volume{1b3c5d7e-0000-0000-0000-100000000000}\bin");
        assert_eq!(plain(volume.clone()), volume);
        assert_eq!(plain(PathBuf::from(r"C:\Tools\bin")), PathBuf::from(r"C:\Tools\bin"));
    }

    /// Only Windows' refusal to follow an untrusted link marks a folder as
    /// reached through one. Any other failure to look at it (an offline network
    /// drive, no permission) leaves it on PATH, as it was before PATH was mended.
    #[test]
    fn only_an_untrusted_mount_point_counts_as_a_link_when_a_folder_cannot_be_looked_at() {
        assert!(refused_for_a_link(&std::io::Error::from_raw_os_error(448)));
        assert!(!refused_for_a_link(&std::io::Error::from_raw_os_error(5))); // access denied
        assert!(!refused_for_a_link(&std::io::Error::from_raw_os_error(53))); // network path not found
        assert!(!refused_for_a_link(&std::io::ErrorKind::NotFound.into()));
    }

    /// Mending reads PATH apart and writes it back: what nothing changed must
    /// come back meaning the same, including a quoted entry with a `;` in it,
    /// a trailing backslash, an empty entry and a name that is not ASCII.
    #[cfg(windows)]
    #[test]
    fn a_path_with_nothing_linked_is_written_back_the_same() {
        let entries: Vec<PathBuf> = ["C:\\Tools\\", "C:\\Odd;Name\\bin", "", "C:\\W\u{e9}rkzeug\\bin", "relative"]
            .iter()
            .map(PathBuf::from)
            .collect();
        // The entry with a `;` in it is written in quotes.
        let path = std::env::join_paths(&entries).expect("a PATH");
        assert!(path.to_string_lossy().contains("\"C:\\Odd;Name\\bin\""));
        let mended = mended_path(std::env::split_paths(&path), |_| false, |_| None);
        assert_eq!(mended, entries);
        let again = std::env::join_paths(&mended).expect("a PATH");
        assert_eq!(again, path);
    }

    #[test]
    fn a_plain_folder_and_a_missing_one_are_not_links_and_a_relative_one_is_left_alone() {
        let dir = scratch("plain");
        assert!(!through_a_link(&dir));
        assert!(!through_a_link(&dir.join("not-there")));
        assert!(!through_a_link(Path::new("relative/bin")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The case from the field: a folder on PATH that is a junction.
    #[cfg(windows)]
    #[test]
    fn a_folder_under_a_junction_is_found_and_resolved_to_the_real_folder() {
        let dir = scratch("junction");
        let real = dir.join("app-1.2.3");
        std::fs::create_dir_all(real.join("bin")).unwrap();
        let link = dir.join("current");
        let made = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
        assert!(made.status.success(), "mklink failed: {}", String::from_utf8_lossy(&made.stderr));

        let on_path = link.join("bin");
        assert!(through_a_link(&on_path));
        let leads_to = resolved(&on_path).expect("the junction resolves");
        assert!(!through_a_link(&leads_to));
        assert_eq!(leads_to, plain(std::fs::canonicalize(real.join("bin")).unwrap()));
        assert!(!leads_to.to_string_lossy().starts_with(r"\\?\"));

        // Removing the junction itself, not what it leads to.
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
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
