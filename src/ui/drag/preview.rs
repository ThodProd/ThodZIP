use std::mem::size_of;
use std::ptr;

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{COLORREF, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject},
        UI::{
            Shell::{
                CLSID_DragDropHelper, IDragSourceHelper, SHDRAGIMAGE, SHFILEINFOW, SHGFI_ICON,
                SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
            },
            WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx},
        },
    },
    core::PCWSTR,
};

pub(super) fn initialize(data: &IDataObject, name: &str, folder: bool, count: usize) -> Result<()> {
    let helper: IDragSourceHelper =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)? };
    let image = drag_image(name, folder, count)?;
    let result = unsafe { helper.InitializeFromBitmap(&image, data) };
    if result.is_err() {
        unsafe {
            let _ = DeleteObject(image.hbmpDragImage.into());
        }
    }
    result.context("Не удалось показать значок перетаскивания")
}

fn drag_image(name: &str, folder: bool, count: usize) -> Result<SHDRAGIMAGE> {
    const WIDTH: i32 = 228;
    const HEIGHT: i32 = 48;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: WIDTH,
            biHeight: -HEIGHT,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? };
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        anyhow::bail!("Не удалось нарисовать значок перетаскивания");
    }
    let result = unsafe {
        let previous = SelectObject(dc, bitmap.into());
        std::slice::from_raw_parts_mut(bits.cast::<u32>(), (WIDTH * HEIGHT) as usize)
            .fill(0xfff7f8fa);
        let result = draw_contents(dc, name, folder, count, WIDTH, HEIGHT);
        let _ = GdiFlush();
        for pixel in std::slice::from_raw_parts_mut(bits.cast::<u32>(), (WIDTH * HEIGHT) as usize) {
            *pixel |= 0xff000000;
        }
        SelectObject(dc, previous);
        let _ = DeleteDC(dc);
        result
    };
    if result.is_err() {
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
    }
    result?;
    Ok(SHDRAGIMAGE {
        sizeDragImage: SIZE {
            cx: WIDTH,
            cy: HEIGHT,
        },
        ptOffset: POINT { x: 6, y: 8 },
        hbmpDragImage: bitmap,
        crColorKey: COLORREF(u32::MAX),
    })
}

unsafe fn draw_contents(
    dc: HDC,
    name: &str,
    folder: bool,
    count: usize,
    width: i32,
    height: i32,
) -> Result<()> {
    let file_name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut icon = SHFILEINFOW::default();
    let attributes = if folder {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(file_name.as_ptr()),
            attributes,
            Some(&mut icon),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_USEFILEATTRIBUTES | SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    ensure!(
        result != 0 && !icon.hIcon.is_invalid(),
        "Системный значок файла недоступен"
    );
    let drawn = unsafe { DrawIconEx(dc, 9, 8, icon.hIcon, 32, 32, 0, None, DI_NORMAL) };
    let _ = unsafe { DestroyIcon(icon.hIcon) };
    drawn?;
    let label = if count == 1 {
        name.to_owned()
    } else {
        format!("Выбрано: {count}")
    };
    let mut title: Vec<u16> = label.encode_utf16().collect();
    let mut rect = RECT {
        left: 50,
        top: 0,
        right: width - 10,
        bottom: height,
    };
    unsafe {
        let old_font = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x002b2624));
        DrawTextW(
            dc,
            &mut title,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, old_font);
    }
    Ok(())
}
