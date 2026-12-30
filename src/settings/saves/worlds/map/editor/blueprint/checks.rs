//! 只在独立临时目录中构造现代区块和本地蓝图库，不读写运行中启动器的任何用户数据。
use super::super::checks::{terrain_at, world_at};
use super::*;

/// 沿用现有负坐标和实体夹具，仅替换指定范围，保留区域布局、保护表和未知根字段。
fn terrain(column: i32, bounds: Selection, target: &str) -> Result<Vec<u8>> {
    let mut file = terrain_at(column)?;
    let key = (column, 0);
    let raw = region::unpack(&file, region::location(key).1)?;
    let brush = Brush {
        bounds,
        source: None,
        target: target.to_owned(),
    };
    let changed = chunk::apply(&raw, key, &brush, |_, _| {})?
        .bytes
        .context("缺少夹具改动。")?;
    let compressed = region::pack(&changed)?;
    ensure!(compressed.len() <= region::SECTOR, "测试区块超过一个扇区。");
    let packet = &mut file[2 * region::SECTOR..];
    packet.fill(0);
    packet[..compressed.len()].copy_from_slice(&compressed);
    Ok(file)
}

#[test]
fn world_blueprint_cross_world_draft_and_undo() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    let job = || Job::new(&ctx, "测试建筑蓝图");
    let source = world_at(&temp.path().join("source"))?;
    let (dir, _handles, directory) = storage::overworld(&source.dir)?;
    // 非正方形选区跨过原点。西侧两格木板，东侧一格空气、一格方块实体，其他为石头。
    fs::write(
        region::path(&dir, (-1, 0)),
        terrain(
            -1,
            Selection::between([-1, -1, 0], [-1, -1, 1]),
            "minecraft:oak_planks",
        )?,
    )?;
    fs::write(
        region::path(&dir, (0, 0)),
        terrain(
            0,
            Selection::between([1, -1, 1], [1, -1, 1]),
            "minecraft:air",
        )?,
    )?;
    let bounds = Selection::between([-1, -1, 0], [1, -1, 1]);
    let capture = || blocks::capture(&source, directory, bounds, "庭院".into(), &job());
    let lock = crate::settings::saves::datapacks::session(&source.dir)?;
    assert!(capture().is_err());
    drop(lock);
    let blueprint = capture()?;
    assert_eq!(
        (blueprint.count(), blueprint.empty, blueprint.protected),
        (4, 1, 1)
    );

    // 重新打开蓝图库，检查名称、冲突检测和相对位置都来自磁盘，不依赖源窗口缓存。
    let mut library = Library::load(temp.path(), &job())?;
    let stale = library.clone();
    library.entries.push(Arc::new(blueprint));
    library.save(temp.path(), &job())?;
    assert!(stale.save(temp.path(), &job()).is_err());
    let mut library = Library::load(temp.path(), &job())?;
    library.rename(0, "小庭院".into())?;
    library.save(temp.path(), &job())?;
    let library = Library::load(temp.path(), &job())?;
    let entry = &library.entries[0];
    assert_eq!(entry.name, "小庭院");
    let pattern = entry.orient(Transform {
        turns: 1,
        mirror: true,
    });
    assert_eq!(pattern.size, [2, 1, 3]);
    assert_eq!(pattern.image(None)[(0, 0)], Color32::TRANSPARENT);
    assert_eq!(
        pattern.image(None)[(1, 2)],
        materials::color("minecraft:oak_planks")
    );

    // 目标为另一实例的独立世界。受保护格位于原图实心处，只有变换后的透明孔洞允许保留它。
    let target = world_at(&temp.path().join("target"))?;
    let (dir, _handles, directory) = storage::overworld(&target.dir)?;
    let anchor = [0, -1, 0];
    let file = terrain(0, Selection::between(anchor, [1, -1, 2]), "minecraft:air")?;
    let path = region::path(&dir, (0, 0));
    fs::write(&path, &file)?;
    assert!(
        blocks::place(
            target.clone(),
            directory,
            &entry.orient(Transform::default()),
            anchor,
            true,
            region::Changes::new(),
            &job()
        )
        .is_err()
    );
    // 在完整石面上，默认不允许替换；显式开启后也只计入两格真正发生变化的木板。
    let on_stone = |replace| {
        blocks::place(
            target.clone(),
            directory,
            &pattern,
            [4, -1, 4],
            replace,
            region::Changes::new(),
            &job(),
        )
    };
    assert!(on_stone(false).is_err());
    assert_eq!(on_stone(true)?.1, 2);
    let old = region::Change {
        original: "minecraft:stone".into(),
        target: "minecraft:glass".into(),
        fingerprint: region::digest(&region::unpack(&file, 0)?),
    };
    let previous = region::Changes::from([([3, -1, 0], old)]);
    let (plan, replaced) = blocks::place(
        target.clone(),
        directory,
        &pattern,
        anchor,
        false,
        previous.clone(),
        &job(),
    )?;
    assert_eq!((plan.changed, replaced, plan.mask.state(anchor)), (5, 0, 0));
    assert_eq!(fs::read(&path)?, file);

    // 整座建筑在内存里只占一次撤销。事务的反向计划仍能恢复原始区块，不反推方块属性。
    let mut editor = Editor::default();
    let draft = &mut editor.space.draft;
    draft.add_blueprint(&previous)?;
    draft.add_blueprint(plan.direct.as_deref().context("缺少逐格计划。")?)?;
    draft.undo();
    assert_eq!(draft.changes, previous);
    draft.redo();
    assert_eq!(draft.changes.len(), 5);
    let undo = transaction::apply(&plan, &job())?.reverse;
    assert_eq!(
        region::sample(target.clone(), directory, anchor)?,
        "minecraft:stone"
    );
    assert_eq!(
        region::sample(target.clone(), directory, [1, -1, 1])?,
        "minecraft:air"
    );
    assert_eq!(
        region::sample(target.clone(), directory, [1, -1, 2])?,
        "minecraft:oak_planks"
    );
    transaction::apply(&undo, &job())?;
    assert_eq!(
        region::unpack(&fs::read(&path)?, 0)?,
        region::unpack(&file, 0)?
    );
    Ok(())
}

#[test]
fn world_blueprint_rejects_unversioned_or_mixed_chunks() -> Result<()> {
    // 保留有效的现代区段，只破坏版本或保护表布局，确认不会把未识别的保护记录当成空表。
    let raw = region::unpack(&terrain_at(0)?, 0)?;
    let root = Tag::root(&raw)?;
    let entities = root
        .get("block_entities")?
        .context("缺少实体夹具。")?
        .payload();
    let bounds = Selection::between([0, -1, 0], [1, -1, 0]);
    let job = Job::new(&Context::default(), "核对蓝图区块版本和保护表");
    for (name, replacement) in [
        ("DataVersion", None),
        ("TileEntities", Some((9, entities))),
        ("TileTicks", Some((9, entities))),
        ("LiquidTicks", Some((9, entities))),
    ] {
        // 删去现代实体表，模拟实体仍在旧字段、方块本身却是普通石头的歧义区块。
        let payload = root.rewrite(&[("block_entities", None), (name, replacement)])?;
        let bytes = nbt::with_root(&raw, &payload)?;
        let mut visited = false;
        let result = chunk::visit_blueprint(&bytes, (0, 0), bounds, &job, |_, _| {
            visited = true;
            Ok(())
        });
        assert!(result.is_err() && !visited, "{name}");
    }
    Ok(())
}

#[test]
fn world_blueprint_rejects_complex_states_and_invalid_library() -> Result<()> {
    // 即使是材料库里的石头，只要带有不能无损恢复的属性，也不能收录或作为可覆盖的目标。
    let mut raw = region::unpack(&terrain_at(0)?, 0)?;
    let name = b"minecraft:stone";
    let start = raw
        .windows(name.len())
        .position(|value| value == name)
        .context("缺少石头。")?
        + name.len();
    raw.splice(
        start..start,
        b"\x0a\0\x0aProperties\x08\0\x04axis\0\x01x\0"
            .iter()
            .copied(),
    );
    let bounds = Selection::between([1, -1, 0], [1, -1, 0]);
    let job = Job::new(&Context::default(), "测试蓝图保护");
    let mut excluded = 0;
    chunk::visit_blueprint(&raw, (0, 0), bounds, &job, |_, cell| {
        assert!(matches!(cell, chunk::BlueprintCell::Unsupported));
        excluded += 1;
        Ok(())
    })?;
    assert_eq!(excluded, 1);
    assert!(blocks::check_bounds(Selection::between([0; 3], [255, 1, 255])).is_err());

    // 本机文件也不是可信输入：禁用材料、空气清除指令和越界索引都必须在投影之前被拒绝。
    for (name, slot) in [
        ("minecraft:chest", 1),
        ("minecraft:air", 1),
        ("other:stone", 1),
        ("minecraft:stone", 2),
    ] {
        let entry: Blueprint = serde_json::from_value(serde_json::json!({
            "version": 1, "name": "墙", "size": [1, 1, 1], "palette": [name], "cells": [slot],
            "protected": 0, "unsupported": 0, "empty": 0
        }))?;
        assert!(entry.validate().is_err());
    }
    Ok(())
}
