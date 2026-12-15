//! MultiMC 核心的唯一 Rust 边界。安全封装不向业务层暴露 C 指针或 Qt 类型。
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{ffi::c_void, path::Path, ptr::NonNull};

#[repr(C)]
#[derive(Copy, Clone)]
struct Bytes<'a> {
    data: *const u8,
    len: usize,
    // 标记借用期限，不给 C 结构增加额外字段。
    lifetime: std::marker::PhantomData<&'a [u8]>,
}

impl<'a> From<&'a [u8]> for Bytes<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
            lifetime: std::marker::PhantomData,
        }
    }
}

type Receive = unsafe extern "C" fn(*mut c_void, Bytes<'_>);

// 所有调用同步完成。构建时只需桥接库的导出名，Windows 不链接 MinGW 的 C++ 静态库。
#[cfg_attr(windows, link(name = "ko_mmc", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "ko_mmc"))]
unsafe extern "C" {
    fn ko_name(data: Bytes, default: Bytes, out: *mut c_void, cb: Receive) -> bool;
    fn ko_save(path: Bytes, data: Bytes, name: Bytes, fresh: bool) -> bool;
    fn ko_rules(json: Bytes) -> bool;
    fn ko_gradle(spec: Bytes, path: *mut c_void, classifier: *mut c_void, cb: Receive) -> bool;
    fn ko_digest_new(bits: u16) -> *mut c_void;
    fn ko_digest_push(state: *mut c_void, data: Bytes);
    fn ko_digest_hex(state: *mut c_void, out: *mut c_void, cb: Receive);
    fn ko_digest_free(state: *mut c_void);
}

// 跨语言边界只传不透明上下文。Vec 的布局和释放始终由同一份 Rust 代码负责。
fn output(buffer: &mut Vec<u8>) -> *mut c_void {
    std::ptr::from_mut(buffer).cast()
}

unsafe extern "C" fn receive(out: *mut c_void, bytes: Bytes<'_>) {
    // 安全前提：out 是本模块在栈上独占的 Vec，Qt 在回调期间保持字节串有效，空串不取地址。
    if bytes.len > 0 {
        unsafe {
            (*out.cast::<Vec<u8>>())
                .extend_from_slice(std::slice::from_raw_parts(bytes.data, bytes.len))
        };
    }
}

pub fn instance_name(data: &[u8], fallback: &str) -> Result<String> {
    let mut name = Vec::new();
    // 上游只借用输入字节，回调将解码后的名称复制到当前缓冲区。
    ensure!(
        unsafe {
            ko_name(
                data.into(),
                fallback.as_bytes().into(),
                output(&mut name),
                receive,
            )
        },
        "无法读取实例名称。"
    );
    Ok(String::from_utf8(name)?)
}

pub fn save_instance(path: &Path, data: Option<&[u8]>, name: &str) -> Result<()> {
    // 原始字节存在表示保留其他设置。最终替换由 MMC 的 QSaveFile 负责。
    let path = path.to_str().context("无法编码实例目录。")?;
    ensure!(
        !path.contains('\0') && !name.trim().is_empty(),
        "实例路径或名称无效。"
    );
    ensure!(
        unsafe {
            ko_save(
                path.as_bytes().into(),
                data.unwrap_or_default().into(),
                name.trim().as_bytes().into(),
                data.is_none(),
            )
        },
        "无法写入实例名称。"
    );
    Ok(())
}

pub fn rules_allow(entry: &Value) -> bool {
    // 序列化失败或不是对象时拒绝该项，不能跳过清单限制。
    serde_json::to_vec(entry).is_ok_and(|json| unsafe { ko_rules(json.as_slice().into()) })
}

pub fn gradle(coordinate: &str) -> Result<(String, String)> {
    // Maven 路径和分类器必须来自同一次坐标解析。
    let (mut path, mut classifier) = (Vec::new(), Vec::new());
    ensure!(
        unsafe {
            ko_gradle(
                coordinate.as_bytes().into(),
                output(&mut path),
                output(&mut classifier),
                receive,
            )
        },
        "无效的 Maven 坐标。"
    );
    Ok((String::from_utf8(path)?, String::from_utf8(classifier)?))
}

pub struct Digest(NonNull<c_void>);

// 句柄独占整个摘要对象。它没有 QObject 线程亲和性，可移交工作线程，不允许并发共享。
unsafe impl Send for Digest {}

impl Digest {
    pub fn new(bits: u16) -> Result<Self> {
        // 只接纳桥接层明确支持的算法，取消和错误返回也会释放句柄。
        Ok(Self(
            NonNull::new(unsafe { ko_digest_new(bits) }).context("无法建立文件校验器。")?,
        ))
    }
    pub fn update(&mut self, data: &[u8]) {
        // 每次读取的块只在本次调用中有效，MMC 同步更新累计值。
        unsafe { ko_digest_push(self.0.as_ptr(), data.into()) }
    }
    pub fn finish(self) -> String {
        let mut out = Vec::new();
        // Qt 的 toHex 始终只返回 ASCII，取得结果后消耗此对象。
        unsafe { ko_digest_hex(self.0.as_ptr(), output(&mut out), receive) };
        String::from_utf8(out).expect("MMC 摘要必须是十六进制")
    }
}

impl Drop for Digest {
    fn drop(&mut self) {
        // 与 ko_digest_new 配对，绝不在 Rust 侧释放 C++ 分配的内存。
        unsafe { ko_digest_free(self.0.as_ptr()) }
    }
}
