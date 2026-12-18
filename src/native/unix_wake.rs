//! 本机重复启动只发送固定唤醒指令。锁文件仅登记随机标识，绝不把其中的内容当作路径或命令。
use crate::{io, library::Library};
use anyhow::Result;
use egui::{Context, ViewportCommand};
use std::{
    os::unix::{
        fs::{FileExt, MetadataExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
};
use uuid::Uuid;

fn endpoint(id: Uuid) -> PathBuf {
    // 固定短路径，避免 macOS 的 TMPDIR 和深层便携目录超出 sockaddr_un 的长度。
    Path::new("/tmp").join(format!("kolauncher-{}", id.simple()))
}

pub(crate) fn wake(root: &Path, instance: Option<Uuid>) -> bool {
    let Ok(bytes) = io::read_limited(&root.join("launcher.lock"), 16) else {
        return false;
    };
    let Ok(id) = Uuid::from_slice(&bytes) else {
        return false;
    };
    // 非阻塞通知，不等待正在退出的旧进程。
    UnixDatagram::unbound()
        .and_then(|socket| {
            socket.set_nonblocking(true)?;
            let data: &[u8] = match &instance {
                Some(uuid) => uuid.as_bytes(),
                None => b"show",
            };
            socket.send_to(data, endpoint(id).join("notify"))
        })
        .is_ok()
}

pub(crate) struct Listener {
    // 只在启动器运行期间保留私有的临时目录，退出时连同套接字释放。
    _folder: tempfile::TempDir,
    stop: UnixDatagram,
    handle: Option<JoinHandle<()>>,
}
impl Listener {
    pub(crate) fn start(library: &Library, ctx: Context) -> Result<Self> {
        let id = Uuid::new_v4();
        let folder = tempfile::Builder::new()
            .prefix(&format!("kolauncher-{}", id.simple()))
            .rand_bytes(0)
            .tempdir_in("/tmp")?;
        let socket = UnixDatagram::bind(folder.path().join("notify"))?;
        let stop = socket.try_clone()?;
        // 持有独占锁后才登记随机标识。同目录另一个进程只能发唤醒请求。
        let file = library.wake_lock();
        // 唤醒标识只能写入独占的普通锁文件，避免通过硬链接截断其他文件。
        anyhow::ensure!(
            file.metadata()?.nlink() == 1,
            "锁文件存在硬链接，已停用重复唤醒。"
        );
        file.set_len(0)?;
        file.write_all_at(id.as_bytes(), 0)?;
        let handle = thread::Builder::new()
            .name("launcher-wake".to_owned())
            .spawn(move || {
                // 多留一个字节识别超长报文，防止截断后被当成有效 UUID。
                let mut data = [0u8; 17];
                loop {
                    match socket.recv(&mut data) {
                        Ok(n)
                            if (n == 4 && &data[..4] == b"show")
                                || (n == 16
                                    && Uuid::from_slice(&data[..n])
                                        .is_ok_and(crate::shortcut::request)) =>
                        {
                            // 通过 egui 的唤醒回调安排主线程更新，无需后台线程直接操作窗口。
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(ViewportCommand::Focus);
                            ctx.request_repaint();
                        }
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            eprintln!("接收唤醒请求失败，{error}");
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            _folder: folder,
            stop,
            handle: Some(handle),
        })
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        // 退出时唤醒阻塞中的接收线程，避免定时轮询。
        if self
            .stop
            .send_to(b"", self._folder.path().join("notify"))
            .is_ok()
            && let Some(handle) = self.handle.take()
        {
            let _ = handle.join();
        }
    }
}
