//! Windows 适配器清单只展示硬件事实。节能或高性能是系统偏好，不能直接当成某块卡的型号。
use super::*;
use anyhow::ensure;
use std::{ffi::c_void, sync::OnceLock};
use windows::{
    Win32::Graphics::DXCore::{
        DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS, DXCoreAdapterProperty, DriverDescription,
        IDXCoreAdapter, IDXCoreAdapterFactory, IDXCoreAdapterList, IsHardware, IsIntegrated,
    },
    core::{GUID, HRESULT, Interface},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

struct Card {
    name: String,
    integrated: Option<bool>,
}

// 驱动枚举可能载入较大的图形模块，首次打开设置才在后台查询。缓存只保存文字和分类。
static CARDS: OnceLock<Vec<Card>> = OnceLock::new();
static STARTED: std::sync::Once = std::sync::Once::new();

pub(super) fn show(ui: &mut Ui, left: f32, width: f32, en: bool) {
    STARTED.call_once(|| {
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let cards = enumerate().unwrap_or_else(|error| {
                eprintln!("无法读取系统显卡清单，{error:#}");
                Vec::new()
            });
            let _ = CARDS.set(cards);
            ctx.request_repaint();
        });
    });
    let Some(cards) = CARDS.get() else { return };
    for card in cards {
        // 每块卡占一行，窄屏中保留分类和型号头部，悬停查看完整名称。
        let kind = match (card.integrated, en) {
            (Some(true), false) => "核显",
            (Some(false), false) => "独显",
            (None, false) => "显卡",
            (Some(true), true) => "Integrated",
            (Some(false), true) => "Discrete",
            (None, true) => "GPU",
        };
        let text = format!("{kind}   {}", card.name);
        let slot = widgets::slot(ui, 23.);
        let area = rect(left, slot.top(), width.max(1.), 23.);
        line(ui, area, &text, 13., false, TEXT, Align::Min);
        ui.interact(
            area,
            ui.id().with(("gpu-model", slot.top().to_bits())),
            Sense::hover(),
        )
        .on_hover_text(text);
    }
}

// 动态载入系统目录中的 DXCore。系统或驱动没有提供此接口时，仍允许正常设置启动参数。
struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        // 适配器接口在模块之前析构，释放库后不会再调用其虚表。
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

fn enumerate() -> Result<Vec<Card>> {
    let name: Vec<u16> = "dxcore.dll".encode_utf16().chain([0]).collect();
    // 仅加载系统文件；导出函数签名来自 Windows SDK 的 DXCoreCreateAdapterFactory。
    let module = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    ensure!(!module.is_null(), "系统未提供 DXCore。");
    let library = Module(module);
    let address =
        unsafe { GetProcAddress(library.0, c"DXCoreCreateAdapterFactory".as_ptr().cast()) }
            .context("系统未提供 DXCore 适配器工厂。")?;
    type Create = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    let create: Create = unsafe { std::mem::transmute(address) };
    let mut raw = std::ptr::null_mut();
    // 请求指定 IID 并接管成功返回的接口引用，后续迭代使用 windows 的类型化绑定。
    unsafe {
        create(&IDXCoreAdapterFactory::IID, &mut raw).ok()?;
    }
    ensure!(!raw.is_null(), "显卡工厂未返回接口。");
    let factory = unsafe { IDXCoreAdapterFactory::from_raw(raw) };
    let list: IDXCoreAdapterList =
        unsafe { factory.CreateAdapterList(&[DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS])? };
    let mut cards = Vec::new();
    for i in 0..unsafe { list.GetAdapterCount() } {
        let adapter: IDXCoreAdapter = unsafe { list.GetAdapter(i)? };
        if flag(&adapter, IsHardware) != Some(true) {
            continue;
        }
        // 驱动说明是以零结尾的 UTF-8，按系统报告的字节数分配并限制大小。
        let Ok(len) = (unsafe { adapter.GetPropertySize(DriverDescription) }) else {
            continue;
        };
        if !(2..=4096).contains(&len) {
            continue;
        }
        let mut buffer = vec![0u8; len];
        unsafe {
            adapter.GetProperty(DriverDescription, len, buffer.as_mut_ptr().cast())?;
        }
        let name = std::str::from_utf8(&buffer)?.trim_end_matches('\0').trim();
        if !name.is_empty() && !name.chars().any(char::is_control) {
            cards.push(Card {
                name: name.to_owned(),
                integrated: flag(&adapter, IsIntegrated),
            });
        }
    }
    Ok(cards)
}

fn flag(adapter: &IDXCoreAdapter, property: DXCoreAdapterProperty) -> Option<bool> {
    // 两项属性在 SDK 中都是单字节 bool。取不到时不根据显存或厂商猜测。
    let mut value = 0u8;
    unsafe {
        adapter
            .GetProperty(property, 1, std::ptr::addr_of_mut!(value).cast())
            .ok()?;
    }
    Some(value != 0)
}
