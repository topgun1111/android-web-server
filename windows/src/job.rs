//! Windows Job Object: çalıştırıcı ölürse (Görev Yöneticisi, çökme, kill) PHP işçileri de ölür.
//!
//! Çalıştırıcı kendini "kapanınca hepsini öldür" (KILL_ON_JOB_CLOSE) ayarlı bir işe ekler.
//! Sonradan başlatılan php-cgi.exe/php.exe alt süreçleri bu işe otomatik girer. İş tanıtıcısı
//! (handle) yalnızca bu süreçte açık kalır ve miras verilmez; süreç hangi yolla biterse bitsin
//! Windows tanıtıcıyı kapatır ve işteki tüm alt süreçleri sonlandırır.

/// İşçileri başlatmadan ÖNCE çağrılmalı. Hata olursa sunucu yine çalışır (yalnızca uyarı).
#[cfg(windows)]
pub fn kill_children_with_runner() -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::io;
    use std::ptr;

    type Handle = *mut c_void;
    type Bool = i32;

    // winnt.h, x64 ve x86 için #[repr(C)] ile aynı yerleşim.
    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64, // LARGE_INTEGER
        per_job_user_time_limit: i64,     // LARGE_INTEGER
        limit_flags: u32,                 // DWORD
        minimum_working_set_size: usize,  // SIZE_T
        maximum_working_set_size: usize,  // SIZE_T
        active_process_limit: u32,        // DWORD
        affinity: usize,                  // ULONG_PTR
        priority_class: u32,              // DWORD
        scheduling_class: u32,            // DWORD
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic_limit_information: BasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    // sizeof(JOBOBJECT_EXTENDED_LIMIT_INFORMATION) == 144 on x64 (basic 64 + io 48 + 4*8).
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(std::mem::size_of::<ExtendedLimitInformation>() == 144);
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(std::mem::size_of::<BasicLimitInformation>() == 64);

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9; // JobObjectExtendedLimitInformation
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const c_void,
            length: u32,
        ) -> Bool;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(handle: Handle) -> Bool;
    }

    // SAFETY: belgelenmiş kernel32 çağrıları; işaretçiler yığındaki geçerli yapılara işaret eder,
    // uzunluk yapının gerçek boyutudur. GetCurrentProcess sahte tanıtıcı döner (kapatılmaz).
    unsafe {
        // NULL güvenlik öznitelikleri: tanıtıcı alt süreçlere miras GEÇMEZ (yoksa iş hiç kapanmaz).
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let info = ExtendedLimitInformation {
            basic_limit_information: BasicLimitInformation {
                limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                ..Default::default()
            },
            ..Default::default()
        };
        let configured = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            (&info as *const ExtendedLimitInformation).cast(),
            std::mem::size_of::<ExtendedLimitInformation>() as u32,
        );
        if configured == 0 || AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
            let error = io::Error::last_os_error();
            CloseHandle(job);
            return Err(error);
        }
        // Tanıtıcı bilerek açık bırakılır: süreç bitince Windows kapatır ve işi temizler.
    }
    Ok(())
}

/// Unix'te gerek yok: motor işçileri kendi süreç grubunda başlatır ve grubu öldürür.
#[cfg(not(windows))]
pub fn kill_children_with_runner() -> std::io::Result<()> {
    Ok(())
}
