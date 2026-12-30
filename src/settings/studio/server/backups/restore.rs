//! 只恢复本服历史中仍与回执相符的归档。解压只写独立暂存树，不执行脚本、不替换当前服。
use super::*;
use std::collections::HashSet;
use zip::ZipArchive;

/// 本模块写出的 ZIP 没有注释和分卷。先用固定长度的尾部核实 ZIP64，避免库按伪造计数分配内存。
fn directory(file: &mut File, record: &Record) -> Result<u64> {
    let mut footer = [0u8; 22];
    file.seek(SeekFrom::End(-22))?;
    file.read_exact(&mut footer)?;
    ensure!(
        footer[..4] == *b"PK\x05\x06"
            && footer[4..8] == [0; 4]
            && footer[20..] == [0; 2]
            && footer[8..10] == footer[10..12],
        "不是单卷服务端备份。"
    );
    let count = u16::from_le_bytes(footer[10..12].try_into()?);
    let length = u32::from_le_bytes(footer[12..16].try_into()?);
    let offset = u32::from_le_bytes(footer[16..20].try_into()?);
    let mut end = record.bytes.checked_sub(22).context("ZIP 尾部不完整。")?;
    let (mut files, mut size, mut start) = (u64::from(count), u64::from(length), u64::from(offset));
    // 正常 ZIP 的末尾也可能是一个恰好达到旧格式上限的值，只有真实定位器才切换到 ZIP64。
    if end >= 76 {
        let mut extra = [0u8; 76];
        file.seek(SeekFrom::End(-98))?;
        file.read_exact(&mut extra)?;
        if extra[56..60] == *b"PK\x06\x07" {
            end -= 76;
            ensure!(
                extra[..4] == *b"PK\x06\x06"
                    && u64::from_le_bytes(extra[4..12].try_into()?) == 44
                    && extra[16..24] == [0; 8]
                    && extra[24..32] == extra[32..40]
                    && extra[60..64] == [0; 4]
                    && u64::from_le_bytes(extra[64..72].try_into()?) == end
                    && u32::from_le_bytes(extra[72..76].try_into()?) == 1,
                "ZIP64 定位记录无效。"
            );
            files = u64::from_le_bytes(extra[32..40].try_into()?);
            size = u64::from_le_bytes(extra[40..48].try_into()?);
            start = u64::from_le_bytes(extra[48..56].try_into()?);
            ensure!(
                files.min(u16::MAX as u64) == u64::from(count)
                    && size.min(u32::MAX as u64) == u64::from(length)
                    && start.min(u32::MAX as u64) == u64::from(offset),
                "ZIP64 与普通索引不一致。"
            );
        }
    }
    ensure!(
        files == record.files as u64
            && files <= tree::MAX_ENTRIES as u64
            && size >= 46 * files
            && size <= 48 << 20
            && start.checked_add(size) == Some(end),
        "备份索引异常或过大。"
    );
    Ok(start)
}

fn unpack(file: &mut File, record: &Record, stage: &Path, job: &Job) -> Result<()> {
    let start = directory(file, record)?;
    let mut zip = ZipArchive::new(std::io::BufReader::new(file))?;
    ensure!(
        zip.len() == record.files && zip.central_directory_start() == start,
        "备份索引已变化。"
    );
    let mut remaining = record.unpacked;
    let mut budget = tree::MAX_NAMES;
    let mut keys = HashSet::new();
    let mut end = 0;
    for index in 0..record.files {
        job.check()?;
        job.progress(
            t("回档到新目录", "Restoring to a new folder"),
            index,
            record.files,
        );
        let mut member = zip.by_index(index)?;
        let name = std::str::from_utf8(member.name_raw())?.to_owned();
        budget = budget.checked_sub(name.len()).context("备份路径过多。")?;
        let mode = member.unix_mode().unwrap_or_default() & 0o170000;
        // 只接受本程序写出的普通文件；锁、设备、链接、路径回退、同名别名一律拒绝。
        ensure!(
            tree::entries_safe(&name)
                && !member.is_dir()
                && !member.is_symlink()
                && !member.encrypted()
                && matches!(mode, 0 | 0o100000)
                && !name
                    .rsplit('/')
                    .next()
                    .is_some_and(|leaf| leaf.eq_ignore_ascii_case("session.lock"))
                && keys.insert(packs::local_file_key(&name)),
            "备份含有不安全或重复的路径。"
        );
        // 正常备份的物理顺序与清单一致。拒绝重叠区间或越过中央目录的压缩数据。
        ensure!(
            member.header_start() >= end && member.data_start() >= member.header_start(),
            "ZIP 条目重叠。"
        );
        end = member
            .data_start()
            .checked_add(member.compressed_size())
            .filter(|value| *value <= start)
            .context("备份条目范围异常。")?;
        let bytes = member.size();
        remaining = remaining
            .checked_sub(bytes)
            .context("备份超过登记的解压体积。")?;
        let mut output = tree::new_file(stage, &name)?;
        // 读取到真正的 EOF 才能核对 CRC，实际解压长度也必须和声明一致。
        tree::copy(&mut member, &mut output, bytes, job)?;
        output.sync_all()?;
    }
    ensure!(remaining == 0, "备份内容不完整。");
    Ok(())
}

impl Store {
    pub(in crate::settings::studio::server) fn restore(
        &self,
        record: &Record,
        destination: &library::servers::ServerDestination,
        job: &Job,
    ) -> Result<PathBuf> {
        job.check()?;
        // 旧登记只提供这一份回执的只读来源。使用原编号定位，不改当前服务器或备份策略。
        let home = self.record_home(&record.server)?;
        let _receipt = library::history::guard_backup_destination(&home)?;
        // 历史列表可能已开了很久，复核入口、原登记、编号和回执全文后才接触外部 ZIP。
        ensure!(
            self.matches_entry(record)?
                && &self.read_record(&record.server, &record.token)? == record,
            "{}",
            t(
                "备份记录已变化，请刷新后重试。",
                "Backup record changed. Refresh and try again."
            )
        );
        let source = record.path(&home);
        let folder = source.parent().context("备份位置无效。")?;
        packs::check_local(folder)?;
        let _source = library::history::guard_backup_destination(folder)?;
        let guards = self.destination(&destination.parent)?;
        let mut file = packs::open_local(&source)?;
        let original = io::physical::file_id(&file)?;
        let modified = file.metadata()?.modified()?;
        // 只从同一个已经校验的本地句柄读取，替换 ZIP 或伪造内部 CRC 都不能通过摘要复核。
        ensure!(
            digest(&mut file, record.bytes, job)? == record.sha256,
            "{}",
            t(
                "服务端备份校验失败，未回档。",
                "Backup verification failed. Nothing was restored."
            )
        );
        io::space::require(&destination.parent, record.unpacked)?;
        let stage = tree::stage(&destination.parent, ".kolauncher-restore-")?;
        let stage_id = identify_directory(stage.path())?.1;
        unpack(&mut file, record, stage.path(), job)?;
        ensure!(
            validate(&stage.path().join(&record.entry))? == stage.path(),
            "回档缺少有效的服务端入口。"
        );
        // Unix 只读句柄不会阻止外部原地写入，因此在提交前再次核对全部字节。
        #[cfg(unix)]
        ensure!(
            digest(&mut file, record.bytes, job)? == record.sha256,
            "解压期间备份已变化。"
        );
        job.check()?;
        ensure!(
            file.metadata()?.modified()? == modified
                && io::physical::file_id(&packs::open_local(&source)?)? == original
                && self.read_record(&record.server, &record.token)? == *record
                && identify_directory(stage.path())?.1 == stage_id
                && identify_directory(&destination.parent)?.1
                    == guards.last().context("缺少回档目录。")?.1,
            "回档来源或目标已变化，未发布。"
        );
        // 回执只能证明归档字节未变，不能证明旧配置安全。按实际解出的属性和目录复核后才允许发布。
        checked_world(stage.path())?;
        // 发布器复核同名目录、离线登记和取消状态，只允许同盘无覆盖改名，绝不回写原服务端。
        let title = format!(
            "{} {} {}",
            self.server.name,
            t("回档", "Restored"),
            record.day
        );
        let output = destination.publish(stage.path(), &title, job)?;
        let _ = stage.keep();
        Ok(output)
    }
}
