use std::{
    io, mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::{Child, Command, Output, Stdio},
    ptr,
    sync::Mutex,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

// Only helpers launched by Pulse belong to this job. Zapret is started by SCM.
static JOB: Mutex<Option<OwnedHandle>> = Mutex::new(None);

pub fn init() -> io::Result<()> {
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            mem::size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    *JOB.lock().unwrap() = Some(job);
    Ok(())
}

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    // Hold the lock through assignment so shutdown cannot miss a concurrent spawn.
    let job = JOB.lock().unwrap();
    let job = job
        .as_ref()
        .ok_or_else(|| io::Error::other("Pulse завершает работу"))?;
    let mut child = command.spawn()?;
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        // A short-lived command may already have exited before assignment.
        if child.try_wait().ok().flatten().is_some() {
            return Ok(child);
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(child)
}

pub fn output(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(command)?.wait_with_output()
}

pub fn shutdown() {
    drop(JOB.lock().unwrap().take());
}

#[test]
fn shutdown_terminates_running_helpers_and_prevents_new_ones() {
    use std::os::windows::process::CommandExt;

    init().unwrap();
    let ping =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/ping.exe");
    let mut command = Command::new(ping);
    command
        .args(["-n", "30", "127.0.0.1"])
        .creation_flags(0x08000000)
        .stdout(Stdio::null());
    let mut child = spawn(&mut command).unwrap();
    assert!(child.try_wait().unwrap().is_none());

    shutdown();

    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};
    assert_eq!(
        unsafe { WaitForSingleObject(child.as_raw_handle(), 2000) },
        WAIT_OBJECT_0
    );
    assert!(spawn(&mut command).is_err());
}
