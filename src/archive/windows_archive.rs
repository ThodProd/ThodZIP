use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};

use anyhow::{Context, Result, ensure};
use libloading::os::windows::Library;

use super::Entry;

type Handle = *mut c_void;
type Status = unsafe extern "C" fn(Handle) -> c_int;
type WideString = unsafe extern "C" fn(Handle) -> *const u16;

struct Api {
    _library: Library,
    free: Status,
    next: unsafe extern "C" fn(Handle, *mut Handle) -> c_int,
    data: unsafe extern "C" fn(Handle, *mut u8, usize) -> isize,
    skip: Status,
    error: unsafe extern "C" fn(Handle) -> *const c_char,
    name: WideString,
    hardlink: WideString,
    symlink: WideString,
    mode: unsafe extern "C" fn(Handle) -> u16,
    size: unsafe extern "C" fn(Handle) -> i64,
    encrypted: Status,
}

pub(super) struct ReadArchive {
    handle: NonNull<c_void>,
    api: Api,
}

impl ReadArchive {
    pub(super) fn open(path: &Path, password: &str) -> Result<Self> {
        let lib = unsafe { Library::load_with_flags("archiveint.dll", 0x00000800) }
            .context("Этот формат требует библиотеки архивов в установленной версии Windows")?;
        unsafe {
            // The function signatures follow libarchive's Windows public headers.
            let new: unsafe extern "C" fn() -> Handle = *lib.get(b"archive_read_new")?;
            let filters: Status = *lib.get(b"archive_read_support_filter_all")?;
            let formats: Status = *lib.get(b"archive_read_support_format_all")?;
            let pass: unsafe extern "C" fn(Handle, *const c_char) -> c_int =
                *lib.get(b"archive_read_add_passphrase")?;
            let open: unsafe extern "C" fn(Handle, *const u16, usize) -> c_int =
                *lib.get(b"archive_read_open_filename_w")?;
            let api = Api {
                free: *lib.get(b"archive_read_free")?,
                next: *lib.get(b"archive_read_next_header")?,
                data: *lib.get(b"archive_read_data")?,
                skip: *lib.get(b"archive_read_data_skip")?,
                error: *lib.get(b"archive_error_string")?,
                name: *lib.get(b"archive_entry_pathname_w")?,
                hardlink: *lib.get(b"archive_entry_hardlink_w")?,
                symlink: *lib.get(b"archive_entry_symlink_w")?,
                mode: *lib.get(b"archive_entry_mode")?,
                size: *lib.get(b"archive_entry_size")?,
                encrypted: *lib.get(b"archive_entry_is_encrypted")?,
                _library: lib,
            };
            let raw = new();
            let archive = Self {
                handle: NonNull::new(raw).context("Не удалось создать обработчик архива")?,
                api,
            };
            archive.status(filters(raw))?;
            archive.status(formats(raw))?;
            if !password.is_empty() {
                let password =
                    zeroize::Zeroizing::new(CString::new(password)?.into_bytes_with_nul());
                archive.status(pass(raw, password.as_ptr().cast()))?;
            }
            let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            archive.status(open(raw, name.as_ptr(), 256 * 1024))?;
            Ok(archive)
        }
    }

    pub(super) fn next_entry(&mut self) -> Result<Option<Entry>> {
        let mut raw = ptr::null_mut();
        let status = unsafe { (self.api.next)(self.handle.as_ptr(), &mut raw) };
        if status == 1 {
            return Ok(None);
        }
        self.status(status)?;
        ensure!(!raw.is_null(), "Движок вернул пустой заголовок");
        unsafe {
            let name = wide((self.api.name)(raw)).context("Недопустимое имя элемента")?;
            let mode = (self.api.mode)(raw);
            let kind = mode & 0o170000;
            let folder = kind == 0o040000;
            if folder && matches!(name.as_str(), "." | "./") {
                return Ok(Some(Entry::blank("")));
            }
            let mut entry = Entry::blank(name.strip_prefix("./").unwrap_or(&name));
            entry.folder = folder;
            entry.special = !matches!(kind, 0o040000 | 0o100000)
                || !(self.api.hardlink)(raw).is_null()
                || !(self.api.symlink)(raw).is_null();
            entry.size =
                u64::try_from((self.api.size)(raw)).context("Недопустимый размер элемента")?;
            entry.encrypted = (self.api.encrypted)(raw) != 0;
            entry.attributes = format!("{:04o}", mode & 0o7777);
            Ok(Some(entry))
        }
    }

    pub(super) fn skip_data(&mut self) -> Result<()> {
        self.status(unsafe { (self.api.skip)(self.handle.as_ptr()) })
    }

    fn status(&self, status: c_int) -> Result<()> {
        ensure!(status >= 0, "{}", self.error());
        Ok(())
    }

    fn error(&self) -> String {
        let ptr = unsafe { (self.api.error)(self.handle.as_ptr()) };
        if ptr.is_null() {
            return "Ошибка встроенного движка архивов Windows".to_owned();
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Read for ReadArchive {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count =
            unsafe { (self.api.data)(self.handle.as_ptr(), buffer.as_mut_ptr(), buffer.len()) };
        usize::try_from(count).map_err(|_| io::Error::other(self.error()))
    }
}

impl Drop for ReadArchive {
    fn drop(&mut self) {
        unsafe {
            (self.api.free)(self.handle.as_ptr());
        }
    }
}

unsafe fn wide(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let count = (0..32768).find(|index| unsafe { *ptr.add(*index) == 0 })?;
    String::from_utf16(unsafe { std::slice::from_raw_parts(ptr, count) }).ok()
}
