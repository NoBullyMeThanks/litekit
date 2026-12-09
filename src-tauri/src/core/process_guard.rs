use std::process::Child;

/// 将推理子进程（`llama-server.exe` / `whisper-server.exe`）绑定到全局 Windows Job Object
/// （`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），确保无论 LiteKit 正常退出、崩溃还是被强杀，
/// Windows 内核都会立即同步结束所有子进程，彻底杜绝僵尸进程占用显存/内存。
#[cfg(windows)]
pub fn assign_child_to_job(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    static JOB_HANDLE: OnceLock<isize> = OnceLock::new();

    let job_raw = *JOB_HANDLE.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            let _ = windows_sys::Win32::Foundation::CloseHandle(job);
            return 0;
        }
        job as isize
    });

    if job_raw != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(
                job_raw as *mut core::ffi::c_void,
                child.as_raw_handle(),
            );
        }
    }
}

#[cfg(not(windows))]
pub fn assign_child_to_job(_child: &Child) {}
