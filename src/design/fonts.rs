//! 只映射本机系统字体。中文字体集合通常含多套字形，整份读入再交给排版器会重复分配两次。
use std::{
    collections::HashMap,
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::null,
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ},
    System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY},
};

/// 字体定义和字形引用都可以跨窗口存活。每个文件只创建一份进程级只读视图，所有排版器共享。
pub(super) fn system_font(file: &str) -> Option<egui::FontData> {
    static FONTS: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();
    let mut cache = FONTS
        .get_or_init(Default::default)
        .lock()
        .expect("字体表锁异常");
    if let Some(bytes) = cache.get(file) {
        return Some(egui::FontData::from_static(bytes));
    }
    let root = std::env::var_os("SystemRoot")?;
    let path = Path::new(&root).join("Fonts").join(file);
    // 不与写入者共享文件。系统升级原子替换字体时，已有的视图仍指向原文件对象。
    let font = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path)
        .ok()?;
    let size = usize::try_from(font.metadata().ok()?.len()).ok()?;
    if size == 0 || size > isize::MAX as usize {
        return None;
    }
    // SAFETY: 句柄在创建映射期间有效；零长度参数表示映射整个普通文件。只申请读取权限。
    let mapping =
        unsafe { CreateFileMappingW(font.as_raw_handle(), null(), PAGE_READONLY, 0, 0, null()) };
    if mapping.is_null() {
        return None;
    }
    // SAFETY: 映射视图有独立引用，关闭映射对象句柄不会释放视图。只读页由系统按需调入。
    let view = unsafe {
        let address = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, size);
        CloseHandle(mapping);
        address.Value
    };
    if view.is_null() {
        return None;
    }
    // SAFETY: 视图完整覆盖 size 字节，且永不暴露可写指针。与 egui 的静态字体引用同寿命，
    // 由操作系统在本进程结束时统一释放，不在换页或重建字形缓存时解除映射。
    let bytes = unsafe { std::slice::from_raw_parts(view.cast::<u8>(), size) };
    cache.insert(file.to_owned(), bytes);
    Some(egui::FontData::from_static(bytes))
}
