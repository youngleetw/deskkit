//! 把一個外部程式和它之後啟動的程式圈在一起，需要時一次全部結束（Win32 工作物件）。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::core::PCWSTR;

/// 一個外部程式的範圍。被丟棄時（包含 `DeskKit` 意外結束）範圍內的程式一起結束，
/// 除非先呼叫 [`Self::release`]。
pub(crate) struct JobObject(OwnedHandle);

impl JobObject {
    /// 建立範圍並放進剛啟動的程式。
    pub(crate) fn around(child: &Child) -> Result<Self, String> {
        let failed = |_| "無法限制外部程式".to_string();
        // SAFETY: 不指定安全性屬性與名稱；回傳的控制代碼由下一行接手。
        let raw = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(failed)?;
        // SAFETY: `raw` 是剛建立、沒有其他擁有者的有效控制代碼，由 `OwnedHandle` 負責關閉。
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw.0) });
        job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        // SAFETY: 兩個控制代碼在呼叫期間都有效：工作物件由 `job` 擁有，行程由 `child` 擁有。
        unsafe { AssignProcessToJobObject(job.handle(), HANDLE(child.as_raw_handle())) }
            .map_err(failed)?;
        Ok(job)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn limit(&self, flags: JOB_OBJECT_LIMIT) -> Result<(), String> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        let size = u32::try_from(size_of_val(&info)).unwrap_or(0);
        // SAFETY: `info` 的型別與資訊類別相符，指標與長度描述同一個在呼叫期間有效的結構。
        unsafe {
            SetInformationJobObject(
                self.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size,
            )
        }
        .map_err(|_| "無法限制外部程式".to_string())
    }

    /// 立刻結束範圍內的全部程式。
    pub(crate) fn terminate(&self) {
        // SAFETY: 控制代碼由 `self` 擁有；只影響放進這個範圍的程式。
        let _ = unsafe { TerminateJobObject(self.handle(), 1) };
    }

    /// 程式已經自己結束：它留下的背景工作（例如官方程式的自動更新）不強制中斷。
    pub(crate) fn release(self) {
        let _ = self.limit(JOB_OBJECT_LIMIT::default());
    }
}
