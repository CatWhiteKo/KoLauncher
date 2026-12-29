//! 所有写入均在单独的临时实例中完成。覆盖从负坐标框选、预览到时间线保护及重新取样的完整路径。
use super::*;

pub(super) fn world_at(root: &Path) -> Result<WorldRef> {
    let folder = root.join("instances/editor");
    let dir = folder.join(".minecraft/saves/Selection");
    fs::create_dir_all(dir.join("region"))?;
    let item = crate::library::stage_mmc(
        &folder,
        "方块测试",
        &crate::library::component_index("1.21.1", "", "")?,
    )?;
    let level=b"\x0a\0\0\x0a\0\x04Data\x08\0\x09LevelName\0\x06Island\x04\0\x0aRandomSeed\0\0\0\0\0\0\0\x07\0\0";
    fs::write(dir.join("level.dat"), level)?;
    let identity = identify_directory(&dir)?.1;
    Ok(WorldRef {
        item,
        dir,
        identity,
    })
}

/// 两个相邻区块分别位于原点两侧的不同区域文件。正侧留一格方块实体用于检查保护逻辑。
pub(super) fn terrain_at(x: i32) -> Result<Vec<u8>> {
    let mut nbt = b"\x0a\0\x02Ko\x03\0\x04xPos".to_vec();
    nbt.extend_from_slice(&x.to_be_bytes());
    nbt.extend_from_slice(b"\x03\0\x04zPos\0\0\0\0\x08\0\x06Status\0\x0eminecraft:full");
    nbt.extend_from_slice(b"\x03\0\x0bDataVersion\0\0\x0f\x73\x09\0\x08sections\x0a\0\0\0\x01");
    nbt.extend_from_slice(b"\x01\0\x01Y\xff\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
    nbt.extend_from_slice(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0\0");
    if x == 0 {
        nbt.extend_from_slice(b"\x09\0\x0eblock_entities\x0a\0\0\0\x01");
        nbt.extend_from_slice(
            b"\x03\0\x01x\0\0\0\0\x03\0\x01y\xff\xff\xff\xff\x03\0\x01z\0\0\0\0\0",
        );
    }
    nbt.extend_from_slice(b"\x01\0\x07mod_tag\x01\0");
    let compressed = region::pack(&nbt)?;
    let mut bytes = vec![0; 3 * region::SECTOR];
    let slot = x.rem_euclid(32) as usize * 4;
    bytes[slot..slot + 4].copy_from_slice(&[0, 0, 2, 1]);
    bytes[8192..8192 + compressed.len()].copy_from_slice(&compressed);
    Ok(bytes)
}

#[test]
fn world_editor_region_roundtrip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let world = world_at(temp.path())?;
    let (dir, _handles, id) = storage::overworld(&world.dir)?;
    let original = terrain_at(-1)?;
    let left = region::path(&dir, (-1, 0));
    fs::write(&left, &original)?;
    fs::write(region::path(&dir, (0, 0)), terrain_at(0)?)?;
    let ctx = Context::default();
    let job = || Job::new(&ctx, "临时地形测试");
    let bounds = Selection::between([1, -1, 0], [-2, -2, 0]);
    let fill = Brush {
        bounds,
        source: None,
        target: "minecraft:grass_block".into(),
    };
    let plan = region::plan(world.clone(), id, fill, &job())?;
    assert_eq!((plan.changed, plan.protected, plan.chunks), (7, 1, 2));
    let mask = |y| plan.mask.paint(y, &plan.brush.target);
    assert_eq!(mask(None).size, [4, 1]);
    assert_eq!(plan.mask.counts, [4, 3]);
    assert_ne!(mask(Some(-1))[(2, 0)], mask(Some(-2))[(2, 0)]);
    assert_eq!(mask(Some(0))[(2, 0)], Color32::TRANSPARENT);
    assert_eq!(fs::read(&left)?, original);
    // 其他会话持锁期间预览可以读取，但不能写入。释放后才进行真正的备份和应用。
    let lock = crate::settings::saves::datapacks::session(&world.dir)?;
    assert!(transaction::apply(&plan, &job()).is_err());
    drop(lock);
    #[cfg(windows)]
    {
        // 第二个文件允许读和备份但不允许改名，强制覆盖失败后必须把第一个文件原样放回。
        let held = crate::packs::open_local(&region::path(&dir, (0, 0)))?;
        let error = transaction::apply(&plan, &job())
            .err()
            .context("区域占用时不应提交成功。")?;
        assert!(format!("{error:#}").contains("已回退"), "{error:#}");
        assert_eq!(fs::read(&left)?, original);
        drop(held);
    }
    assert_eq!(transaction::apply(&plan, &job())?.reverse.changed, 7);
    let sample = |p| region::sample(world.clone(), id, p);
    for pos in [[-2, -2, 0], [-1, -1, 0], [0, -2, 0], [1, -1, 0]] {
        assert_eq!(sample(pos)?, "minecraft:grass_block");
    }
    for pos in [[-3, -1, 0], [0, -1, 0], [1, -3, 0], [0, -2, 1]] {
        assert_eq!(sample(pos)?, "minecraft:stone");
    }
    let raw = region::unpack(&fs::read(&left)?, 31 * 4)?;
    assert_eq!(&raw[..5], b"\x0a\0\x02Ko");
    assert_eq!(Tag::root(&raw)?.get("mod_tag")?.unwrap().number()?, 1);
    assert_eq!(
        slice(&raw, (-1, 0), -1)?[15].color,
        materials::color("minecraft:grass_block")
    );
    // 同一个预览不能重复发布。第二次仅移除草方块，原来的石头和保护格都保持不变。
    assert!(transaction::apply(&plan, &job()).is_err());
    let replace = Brush {
        bounds: Selection::between([-3, -2, 0], [2, -1, 1]),
        source: Some("minecraft:grass_block".into()),
        target: "minecraft:air".into(),
    };
    let plan = region::plan(world.clone(), id, replace, &job())?;
    let undo = transaction::apply(&plan, &job())?.reverse;
    assert_eq!(undo.changed, 7);
    assert_eq!(sample([-1, -1, 0])?, "minecraft:air");
    assert_eq!(sample([-3, -1, 0])?, "minecraft:stone");
    assert_eq!(sample([0, -1, 0])?, "minecraft:stone");
    // 撤销直接恢复编辑前的区块记录，重新解压后连根名和属性也应逐字节相同。
    assert_eq!(undo.action, Action::Undo);
    let redo = transaction::apply(&undo, &job())?.reverse;
    assert_eq!(redo.action, Action::Redo);
    assert_eq!(region::unpack(&fs::read(&left)?, 31 * 4)?, raw);
    assert_eq!(sample([-1, -1, 0])?, "minecraft:grass_block");
    transaction::apply(&redo, &job())?;
    assert_eq!(sample([-1, -1, 0])?, "minecraft:air");
    Ok(())
}
