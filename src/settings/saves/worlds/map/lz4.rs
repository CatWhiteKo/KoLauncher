//! 区域压缩类型 4 使用 Java 的 LZ4Block 分块流，与通用的 LZ4 Frame 头不同。
use anyhow::{Context as _, Result, ensure};

/// 长度字段的每个 255 都要求再读一字节，读取不能超过当前压缩块。
fn length(data: &mut &[u8], nibble: u8) -> Result<usize> {
    let mut n = usize::from(nibble);
    if n == 15 {
        loop {
            let (&extra, rest) = data.split_first().context("LZ4 长度不完整。")?;
            *data = rest;
            n += usize::from(extra);
            if extra < 255 {
                break;
            }
        }
    }
    Ok(n)
}

/// 只在同一独立块内引用已解出的字节。重叠复制逐字节向前扩展，避免构造中间大数组。
fn expand(mut data: &[u8], out: &mut Vec<u8>, size: usize) -> Result<()> {
    let base = out.len();
    let end = base + size;
    while let Some((&token, rest)) = data.split_first() {
        data = rest;
        let n = length(&mut data, token >> 4)?;
        ensure!(n <= end - out.len() && n <= data.len(), "LZ4 字面量越界。");
        out.extend_from_slice(&data[..n]);
        data = &data[n..];
        if data.is_empty() {
            break;
        }
        let (offset, rest) = data.split_at_checked(2).context("LZ4 偏移量不完整。")?;
        data = rest;
        let distance = usize::from(u16::from_le_bytes(offset.try_into()?));
        let count = length(&mut data, token & 15)? + 4;
        ensure!(
            distance > 0 && distance <= out.len() - base && count <= end - out.len(),
            "LZ4 匹配范围无效。"
        );
        for _ in 0..count {
            out.push(out[out.len() - distance]);
        }
    }
    ensure!(out.len() == end, "LZ4 解压长度不符。");
    Ok(())
}

/// Java 分块流使用固定种子的 XXH32 校验解压内容。所有乘加按无符号 32 位回绕。
fn checksum(mut data: &[u8]) -> u32 {
    const SEED: u32 = 0x9747b28c;
    const P1: u32 = 2654435761;
    const P2: u32 = 2246822519;
    const P3: u32 = 3266489917;
    const P4: u32 = 668265263;
    const P5: u32 = 374761393;
    let size = data.len() as u32;
    let mut hash = SEED.wrapping_add(P5);
    if data.len() >= 16 {
        // 完整的十六字节组分四路累积，最后按各自的位数旋转合并。
        let mut lanes = [
            SEED.wrapping_add(P1).wrapping_add(P2),
            SEED.wrapping_add(P2),
            SEED,
            SEED.wrapping_sub(P1),
        ];
        while data.len() >= 16 {
            for lane in &mut lanes {
                let word = u32::from_le_bytes(data[..4].try_into().expect("完整字组"));
                *lane = lane
                    .wrapping_add(word.wrapping_mul(P2))
                    .rotate_left(13)
                    .wrapping_mul(P1);
                data = &data[4..];
            }
        }
        hash = lanes[0]
            .rotate_left(1)
            .wrapping_add(lanes[1].rotate_left(7))
            .wrapping_add(lanes[2].rotate_left(12))
            .wrapping_add(lanes[3].rotate_left(18));
    }
    // 余下字组和单字节分别收尾。
    hash = hash.wrapping_add(size);
    while data.len() >= 4 {
        let word = u32::from_le_bytes(data[..4].try_into().expect("完整字组"));
        hash = hash
            .wrapping_add(word.wrapping_mul(P3))
            .rotate_left(17)
            .wrapping_mul(P4);
        data = &data[4..];
    }
    for &b in data {
        hash = hash
            .wrapping_add(u32::from(b).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
    }
    hash = (hash ^ (hash >> 15)).wrapping_mul(P2);
    hash = (hash ^ (hash >> 13)).wrapping_mul(P3);
    hash ^ (hash >> 16)
}

pub(super) fn decode(mut input: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        // 每块都带魔数、方法和级别、两个小端长度及校验值。结束块的两个长度同时为零。
        let (head, tail) = input.split_at_checked(21).context("LZ4 块头不完整。")?;
        ensure!(&head[..8] == b"LZ4Block", "LZ4 块头无效。");
        let method = head[8] & 240;
        let stored = u32::from_le_bytes(head[9..13].try_into()?) as usize;
        let size = u32::from_le_bytes(head[13..17].try_into()?) as usize;
        let expected = u32::from_le_bytes(head[17..21].try_into()?);
        if size == 0 && stored == 0 {
            ensure!(expected == 0 && tail.is_empty(), "LZ4 结束块异常。");
            return Ok(out);
        }
        ensure!(
            size > 0 && size <= max - out.len() && size <= 1_usize << (10 + (head[8] & 15)),
            "LZ4 数据超过解压上限。"
        );
        let (payload, rest) = tail
            .split_at_checked(stored)
            .context("LZ4 块数据不完整。")?;
        input = rest;
        let start = out.len();
        match method {
            16 if size == stored => out.extend_from_slice(payload),
            32 => expand(payload, &mut out, size)?,
            _ => anyhow::bail!("LZ4 压缩方法无效。"),
        }
        // lz4-java 的 Checksum 适配器只保留低 28 位，也接受写入完整校验值的实现。
        let actual = checksum(&out[start..]);
        ensure!(
            expected == actual || expected == actual & 0x0fff_ffff,
            "LZ4 数据校验失败。"
        );
    }
}
