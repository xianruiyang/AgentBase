use std::{
	convert::TryInto,
	io::{Error, ErrorKind, Result},
	mem,
	os::windows::io::RawHandle,
	ptr,
};
use winapi::{
	shared::minwindef::{BOOL, DWORD, FALSE, LPVOID},
	um::{
		handleapi::{CloseHandle, INVALID_HANDLE_VALUE},
		ioapiset::CreateIoCompletionPort,
		jobapi2::{AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject},
		libloaderapi::{GetModuleHandleW, GetProcAddress},
		processthreadsapi::{GetProcessId, OpenThread, ResumeThread, TerminateProcess},
		tlhelp32::{
			CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
		},
		winnt::{
			JobObjectAssociateCompletionPortInformation, JobObjectExtendedLimitInformation, HANDLE,
			JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
			JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
		},
	},
};

#[derive(Clone)]
pub(crate) struct JobPort {
	pub job: HANDLE,
	pub completion_port: HANDLE,
}

impl Drop for JobPort {
	fn drop(&mut self) {
		unsafe { CloseHandle(self.job) };
		unsafe { CloseHandle(self.completion_port) };
	}
}

unsafe impl Send for JobPort {}
unsafe impl Sync for JobPort {}

#[cfg(feature = "with-tokio")]
#[derive(Copy, Clone)]
#[repr(transparent)]
pub(crate) struct ThreadSafeRawHandle(pub HANDLE);

#[cfg(feature = "with-tokio")]
unsafe impl Send for ThreadSafeRawHandle {}
#[cfg(feature = "with-tokio")]
unsafe impl Sync for ThreadSafeRawHandle {}

pub(crate) fn res_null(handle: HANDLE) -> Result<HANDLE> {
	if handle.is_null() {
		Err(Error::last_os_error())
	} else {
		Ok(handle)
	}
}

pub(crate) fn res_bool(ret: BOOL) -> Result<()> {
	if ret == FALSE {
		Err(Error::last_os_error())
	} else {
		Ok(())
	}
}

pub(crate) fn res_neg(ret: DWORD) -> Result<DWORD> {
	if ret == DWORD::MAX {
		Err(Error::last_os_error())
	} else {
		Ok(ret)
	}
}

pub(crate) fn job_object(kill_on_drop: bool) -> Result<(HANDLE, HANDLE)> {
	let job = res_null(unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) })?;
	let job_guard = OwnedHandle(job);

	let completion_port =
		res_null(unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, ptr::null_mut(), 0, 1) })?;
	let port_guard = OwnedHandle(completion_port);

	let mut associate_completion = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
		CompletionKey: job,
		CompletionPort: completion_port,
	};

	res_bool(unsafe {
		SetInformationJobObject(
			job,
			JobObjectAssociateCompletionPortInformation,
			&mut associate_completion as *mut _ as LPVOID,
			mem::size_of_val(&associate_completion)
				.try_into()
				.expect("cannot safely cast to DWORD"),
		)
	})?;

	let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();

	if kill_on_drop {
		info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
	}

	res_bool(unsafe {
		SetInformationJobObject(
			job,
			JobObjectExtendedLimitInformation,
			&mut info as *mut _ as LPVOID,
			mem::size_of_val(&info)
				.try_into()
				.expect("cannot safely cast to DWORD"),
		)
	})?;

	mem::forget(job_guard);
	mem::forget(port_guard);
	Ok((job, completion_port))
}

// Use only the already loaded system ntdll; never load a DLL through PATH.
// The caller owns a newly created, suspended process already assigned to its Job.
fn resume_threads(child_process: HANDLE) -> Result<()> {
	type NtResumeProcess = unsafe extern "system" fn(HANDLE) -> i32;
	let module_name = [110u16, 116, 100, 108, 108, 46, 100, 108, 108, 0]; // ntdll.dll
	let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
	if module.is_null() {
		return Err(Error::last_os_error());
	}
	let address = unsafe { GetProcAddress(module, b"NtResumeProcess\0".as_ptr().cast()) };
	if !address.is_null() {
		// SAFETY: this exact ntdll export has the NTAPI (system) ABI, one HANDLE
		// argument and a signed 32-bit NTSTATUS result. GetModuleHandleW borrows
		// ntdll's process-lifetime module handle; it must not be freed here.
		let resume: NtResumeProcess = unsafe { mem::transmute(address) };
		let status = unsafe { resume(child_process) };
		return if status >= 0 {
			Ok(())
		} else {
			Err(Error::new(ErrorKind::Other, format!(
				"NtResumeProcess failed: NTSTATUS {:#010x}",
				status as u32
			)))
		};
	}
	let error = Error::last_os_error();
	if error.raw_os_error() != Some(127) { // ERROR_PROC_NOT_FOUND
		return Err(error);
	}
	// Compatibility fallback only when ntdll does not export NtResumeProcess.
	resume_threads_toolhelp(child_process)
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
	fn drop(&mut self) {
		unsafe { CloseHandle(self.0) };
	}
}

fn resume_threads_toolhelp(child_process: HANDLE) -> Result<()> {
	let child_id = unsafe { GetProcessId(child_process) };
	if child_id == 0 {
		return Err(Error::last_os_error());
	}

	let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
	if snapshot == INVALID_HANDLE_VALUE {
		return Err(Error::last_os_error());
	}
	let h = OwnedHandle(snapshot);
	let mut entry = THREADENTRY32 {
		dwSize: 28,
		cntUsage: 0,
		th32ThreadID: 0,
		th32OwnerProcessID: 0,
		tpBasePri: 0,
		tpDeltaPri: 0,
		dwFlags: 0,
	};

	let mut resumed = false;
	let mut res = res_bool(unsafe { Thread32First(h.0, &mut entry) });
	while res.is_ok() {
		if entry.th32OwnerProcessID == child_id {
			let thread_handle = OwnedHandle(res_null(unsafe {
				OpenThread(0x0002, 0, entry.th32ThreadID)
			})?);
			res_neg(unsafe { ResumeThread(thread_handle.0) })?;
			resumed = true;
		}

		res = res_bool(unsafe { Thread32Next(h.0, &mut entry) });
	}

	if let Err(error) = res {
		if error.raw_os_error() != Some(18) { // ERROR_NO_MORE_FILES
			return Err(error);
		}
	}
	if !resumed {
		return Err(Error::new(ErrorKind::Other, "no suspended child thread found"));
	}
	Ok(())
}

pub(crate) fn assign_child(handle: RawHandle, job: HANDLE) -> Result<()> {
	let handle = handle as _;
	let result = res_bool(unsafe { AssignProcessToJobObject(job, handle) })
		.and_then(|()| resume_threads(handle));
	if let Err(error) = result {
		// std::process::Child does not terminate on drop. Do not leave a child
		// suspended on any assignment/resume failure, even with kill_on_drop(false).
		if let Err(cleanup) = res_bool(unsafe { TerminateProcess(handle, 1) }) {
			return Err(Error::new(ErrorKind::Other, format!(
				"{error}; failed to terminate suspended child: {cleanup}"
			)));
		}
		return Err(error);
	}
	Ok(())
}
