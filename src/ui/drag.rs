mod preview;

use std::mem::{ManuallyDrop, size_of};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
            E_FAIL, E_NOTIMPL, OLE_E_ADVISENOTSUPPORTED, S_OK,
        },
        System::{
            Com::*,
            DataExchange::RegisterClipboardFormatW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, IDropSource, IDropSource_Impl,
                OleInitialize, OleUninitialize,
            },
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            CFSTR_INDRAGLOOP, CFSTR_PREFERREDDROPEFFECT, DROPFILES, IDataObjectAsyncCapability,
            IDataObjectAsyncCapability_Impl, SHCreateDataObject, SHCreateStdEnumFmtEtc,
            SHDoDragDrop,
        },
    },
    core::{AgileReference, BOOL, Error, HRESULT, Ref, implement},
};
use zeroize::Zeroize;

use crate::operations::{self, Conflict, Reporter, Request};
use crate::security::{Limits, archive_path};

const E_PENDING: HRESULT = HRESULT(0x8000_000a_u32 as i32);

pub(super) struct Drag {
    staging: Arc<Staging>,
    root: PathBuf,
    count: usize,
}

type ReportError = Box<dyn Fn(String) + Send + Sync>;

impl Drag {
    pub(super) fn prepare(
        path: PathBuf,
        password: String,
        selected: Vec<String>,
        limits: Limits,
        report_error: Option<ReportError>,
    ) -> Result<Self> {
        let directory = tempfile::Builder::new().prefix("thodzip-drag-").tempdir()?;
        let root = directory.path().to_owned();
        let paths = exposed_paths(&selected, &root, limits)?;
        ensure!(!paths.is_empty(), "Выберите файлы для распаковки");
        let count = paths.len();
        let stop = Arc::new(AtomicBool::new(false));
        let mut reporter = Progress(stop.clone());
        let worker = thread::Builder::new()
            .name("thodzip-drag".to_owned())
            .spawn(move || {
                let mut request = Request::Extract {
                    path,
                    password,
                    selected,
                    destination: directory.path().to_owned(),
                    conflict: Conflict::Keep,
                    flatten: false,
                };
                let result = operations::run(&request, limits, &mut reporter);
                if let Request::Extract { password, .. } = &mut request {
                    password.zeroize();
                }
                result?;
                ensure!(
                    paths.iter().all(|path| path.exists()),
                    "Не удалось извлечь выбранные элементы"
                );
                Ok(Staged {
                    _directory: directory,
                    paths,
                })
            })?;
        Ok(Self {
            staging: Arc::new(Staging {
                worker: Mutex::new(Some(worker)),
                staged: OnceLock::new(),
                stop,
                report_error,
            }),
            root,
            count,
        })
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    // IDataObject is hosted in the MTA so Shell's background copy does not wait on the UI apartment.
    fn bind(&self, in_drag: Arc<AtomicBool>) -> Result<IDataObject> {
        let staging = self.staging.clone();
        let reference = thread::Builder::new()
            .name("thodzip-shell".to_owned())
            .spawn(move || -> Result<AgileReference<IDataObject>> {
                unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
                let _com = MtaSession;
                let cookie = unsafe { CoIncrementMTAUsage()? };
                let shell = unsafe { SHCreateDataObject(None, None, None::<&IDataObject>).ok() };
                let data: IDataObject = FileDrop {
                    staging,
                    in_drag,
                    in_operation: AtomicBool::new(false),
                    async_mode: AtomicBool::new(true),
                    hover_format: unsafe { RegisterClipboardFormatW(CFSTR_INDRAGLOOP) as u16 },
                    copy_format: unsafe {
                        RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16
                    },
                    shell,
                    cookie,
                }
                .into();
                Ok(AgileReference::new(&data)?)
            })?
            .join()
            .map_err(|_| anyhow::anyhow!("Не удалось запустить передачу файлов Windows"))??;
        Ok(reference.resolve()?)
    }

    pub(super) fn start(self, name: &str, folder: bool) -> Result<()> {
        unsafe { OleInitialize(None) }.context("Не удалось подготовить перетаскивание Windows")?;
        let _ole = OleSession;
        let in_drag = Arc::new(AtomicBool::new(true));
        let data = self.bind(in_drag.clone())?;
        let _ = preview::initialize(&data, name, folder, self.count);
        let source: IDropSource = DropSource(in_drag).into();
        let result = unsafe { SHDoDragDrop(None, &data, &source, DROPEFFECT_COPY) };
        result.context("Не удалось передать файлы в Проводник")?;
        Ok(())
    }
}

fn exposed_paths(names: &[String], root: &Path, limits: Limits) -> Result<Vec<PathBuf>> {
    let names = names
        .iter()
        .map(|name| archive_path(name, limits.depth))
        .collect::<std::result::Result<std::collections::BTreeSet<_>, _>>()?;
    Ok(names
        .iter()
        .filter(|name| {
            let mut tail = name.as_str();
            while let Some((parent, _)) = tail.rsplit_once('/') {
                if names.contains(parent) {
                    return false;
                }
                tail = parent;
            }
            true
        })
        .map(|name| root.join(name))
        .collect())
}

struct OleSession;
impl Drop for OleSession {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct MtaSession;
impl Drop for MtaSession {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[implement(IDropSource)]
struct DropSource(Arc<AtomicBool>);

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            self.0.store(false, Ordering::Release);
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            self.0.store(false, Ordering::Release);
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

struct Progress(Arc<AtomicBool>);
impl Reporter for Progress {
    fn check(&mut self) -> Result<()> {
        ensure!(!self.0.load(Ordering::Relaxed), "Операция отменена");
        Ok(())
    }
    fn progress(&mut self, _: &str, _: u64, _: usize, _: Option<u64>) -> Result<()> {
        self.check()
    }
}

struct Staged {
    _directory: tempfile::TempDir,
    paths: Vec<PathBuf>,
}
struct Staging {
    worker: Mutex<Option<JoinHandle<Result<Staged>>>>,
    staged: OnceLock<Result<Staged>>,
    stop: Arc<AtomicBool>,
    report_error: Option<ReportError>,
}

impl Staging {
    fn finish(&self) -> Result<Staged> {
        let worker = self
            .worker
            .lock()
            .map_err(|_| anyhow::anyhow!("Не удалось получить задачу распаковки"))?
            .take()
            .context("Нет задачи распаковки")?;
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("Распаковка завершилась с ошибкой"))?
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct FileDrop {
    staging: Arc<Staging>,
    in_drag: Arc<AtomicBool>,
    in_operation: AtomicBool,
    async_mode: AtomicBool,
    hover_format: u16,
    copy_format: u16,
    shell: Option<IDataObject>,
    cookie: CO_MTA_USAGE_COOKIE,
}

impl Drop for FileDrop {
    fn drop(&mut self) {
        self.shell.take();
        let _ = unsafe { CoDecrementMTAUsage(self.cookie) };
    }
}

fn global_format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

impl IDataObject_Impl for FileDrop_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let request = unsafe { format.as_ref() }.ok_or(DV_E_FORMATETC)?;
        self.QueryGetData(format).ok()?;
        if request.cfFormat == self.hover_format {
            return global_medium(&u32::from(self.in_drag.load(Ordering::Acquire)).to_ne_bytes());
        }
        if request.cfFormat == self.copy_format {
            return global_medium(&DROPEFFECT_COPY.0.to_ne_bytes());
        }
        if request.cfFormat != CF_HDROP.0 {
            return unsafe { self.shell.as_ref().ok_or(DV_E_FORMATETC)?.GetData(format) };
        }
        if self.in_drag.load(Ordering::Acquire) && self.staging.staged.get().is_none() {
            let ready = self
                .staging
                .worker
                .lock()
                .map_err(|_| E_FAIL)?
                .as_ref()
                .is_some_and(|worker| worker.is_finished());
            if !ready {
                return Err(E_PENDING.into());
            }
        }
        let staged = self
            .staging
            .staged
            .get_or_init(|| {
                let result = self.staging.finish();
                if let Err(error) = &result
                    && let Some(report) = &self.staging.report_error
                {
                    report(format!("Не удалось извлечь файлы: {error:#}"));
                }
                result
            })
            .as_ref()
            .map_err(|_| Error::from_hresult(E_FAIL))?;
        file_medium(&staged.paths)
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        let Some(format) = (unsafe { format.as_ref() }) else {
            return DV_E_FORMATETC;
        };
        let expected = global_format(format.cfFormat);
        if [CF_HDROP.0, self.hover_format, self.copy_format].contains(&format.cfFormat)
            && format.cfFormat != 0
            && format.dwAspect == expected.dwAspect
            && format.lindex == -1
            && format.tymed & expected.tymed != 0
        {
            S_OK
        } else {
            self.shell.as_ref().map_or(DV_E_FORMATETC, |shell| unsafe {
                shell.QueryGetData(format)
            })
        }
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction == DATADIR_GET.0 as u32 {
            let mut formats = vec![global_format(CF_HDROP.0)];
            formats.extend(
                [self.hover_format, self.copy_format]
                    .into_iter()
                    .filter(|&id| id != 0)
                    .map(global_format),
            );
            unsafe { SHCreateStdEnumFmtEtc(&formats) }
        } else {
            Err(E_NOTIMPL.into())
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, output: *mut FORMATETC) -> HRESULT {
        if let Some(output) = unsafe { output.as_mut() } {
            output.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }
    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> windows::core::Result<()> {
        unsafe {
            self.shell
                .as_ref()
                .ok_or(E_NOTIMPL)?
                .SetData(format, medium, release.as_bool())
        }
    }
    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

impl IDataObjectAsyncCapability_Impl for FileDrop_Impl {
    fn SetAsyncMode(&self, enabled: BOOL) -> windows::core::Result<()> {
        self.async_mode.store(enabled.as_bool(), Ordering::Release);
        Ok(())
    }
    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(self.async_mode.load(Ordering::Acquire).into())
    }
    fn StartOperation(&self, _: Ref<IBindCtx>) -> windows::core::Result<()> {
        self.in_operation.store(true, Ordering::Release);
        Ok(())
    }
    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(self.in_operation.load(Ordering::Acquire).into())
    }
    fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> windows::core::Result<()> {
        self.in_operation.store(false, Ordering::Release);
        Ok(())
    }
}

fn file_medium(paths: &[PathBuf]) -> windows::core::Result<STGMEDIUM> {
    let mut names: Vec<u16> = paths
        .iter()
        .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
        .collect();
    names.push(0);
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    let mut bytes = vec![0u8; size_of::<DROPFILES>() + size_of_val(names.as_slice())];
    unsafe {
        bytes
            .as_mut_ptr()
            .cast::<DROPFILES>()
            .write_unaligned(header);
        bytes
            .as_mut_ptr()
            .add(size_of::<DROPFILES>())
            .copy_from_nonoverlapping(names.as_ptr().cast::<u8>(), size_of_val(names.as_slice()));
    }
    global_medium(&bytes)
}

fn global_medium(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? };
    let memory = unsafe { GlobalLock(handle) };
    if memory.is_null() {
        let error = Error::from_thread();
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(handle)) };
        return Err(error);
    }
    unsafe {
        memory
            .cast::<u8>()
            .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        let _ = GlobalUnlock(handle);
    }
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: handle },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use windows::{
        Win32::{
            Foundation::POINTL,
            System::{
                Ole::IDropTarget,
                SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
            },
            UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName},
        },
        core::PCWSTR,
    };

    use super::*;

    #[test]
    fn windows_shell_copies_only_the_dragged_items() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let zip = workspace.path().join("data.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip)?);
        for (name, text) in [
            ("parent/тест.txt", "file"),
            ("parent/папка/inside.txt", "folder"),
            ("parent/ignored.txt", "ignored"),
        ] {
            writer.start_file(name, zip::write::SimpleFileOptions::default())?;
            writer.write_all(text.as_bytes())?;
        }
        writer.finish()?;
        let target = workspace.path().join("target");
        std::fs::create_dir(&target)?;
        let transfer = Drag::prepare(
            zip,
            String::new(),
            ["parent/тест.txt", "parent/папка", "parent/папка/inside.txt"]
                .map(str::to_owned)
                .to_vec(),
            Limits::default(),
            None,
        )?;
        let (release, wait) = std::sync::mpsc::channel();
        {
            let mut worker = transfer.staging.worker.lock().unwrap();
            let extraction = worker.take().unwrap();
            *worker = Some(thread::spawn(move || {
                wait.recv_timeout(Duration::from_secs(5))?;
                extraction.join().unwrap()
            }));
        }
        unsafe { OleInitialize(None)? };
        let _ole = OleSession;
        let in_drag = Arc::new(AtomicBool::new(true));
        let interface = transfer.bind(in_drag.clone())?;
        preview::initialize(&interface, "тест.txt", false, 2)?;
        let format = global_format(CF_HDROP.0);
        assert_eq!(unsafe { interface.QueryGetData(&format) }, S_OK);
        match unsafe { interface.GetData(&format) } {
            Err(error) => assert_eq!(error.code(), E_PENDING),
            Ok(_) => anyhow::bail!("Архив распаковывается до сброса файлов"),
        }
        let target_path: Vec<_> = target.as_os_str().encode_wide().chain([0]).collect();
        let resource: IShellItem = unsafe {
            SHCreateItemFromParsingName(PCWSTR(target_path.as_ptr()), None::<&IBindCtx>)?
        };
        let drop_target: IDropTarget =
            unsafe { resource.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)? };
        let mut effect = DROPEFFECT_COPY;
        unsafe {
            drop_target.DragEnter(&interface, MK_LBUTTON, POINTL::default(), &mut effect)?;
        }
        ensure!(effect == DROPEFFECT_COPY, "Проводник не принял файлы");
        in_drag.store(false, Ordering::Release);
        release.send(())?;
        unsafe {
            drop_target.Drop(
                &interface,
                MODIFIERKEYS_FLAGS(0),
                POINTL::default(),
                &mut effect,
            )?
        };
        let copied = target.join("папка/inside.txt");
        let file = target.join("тест.txt");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if std::fs::read_to_string(&copied).is_ok_and(|text| text == "folder")
                && std::fs::read_to_string(&file).is_ok_and(|text| text == "file")
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "Windows не завершила копирование: effect={effect:?}, staged={}",
                transfer.staging.staged.get().is_some()
            );
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{
                    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
                };
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(!target.join("ignored.txt").exists());
        Ok(())
    }
}
