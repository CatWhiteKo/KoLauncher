//! 本机坐标收藏。用户坐标与名称只进入启动器的私有侧文件，不写入世界、备份清单或共享配置。
use super::super::timeline::location_file;
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;

const MAX_PINS: usize = 256;
const MAX_FILE: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    point: Position,
    name: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    scope: String,
    pins: Vec<Pin>,
    // 原始字节只用于冲突检查，不能由文件里的字段指定当前版本。
    #[serde(skip)]
    revision: Option<Vec<u8>>,
}

fn current(path: &Path) -> Result<Option<Vec<u8>>> {
    if !exists(path, false)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    crate::packs::open_local(path)?
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_FILE, "坐标收藏文件过大。");
    Ok(Some(bytes))
}

impl Book {
    fn check(&self, scope: &str) -> Result<()> {
        ensure!(
            self.scope == scope && self.pins.len() <= MAX_PINS,
            "坐标收藏批次或数量异常。"
        );
        let mut seen = HashSet::new();
        for pin in &self.pins {
            ensure!(
                pin.point.valid() && seen.insert(pin.point),
                "收藏坐标重复或超出边界。"
            );
            ensure!(
                pin.name.chars().count() <= 48 && !pin.name.chars().any(char::is_control),
                "坐标名称过长或含有控制字符。"
            );
        }
        Ok(())
    }

    fn read(scope: String, path: Option<&Path>) -> Result<Self> {
        let Some(bytes) = path.map(current).transpose()?.flatten() else {
            return Ok(Self {
                scope,
                pins: Vec::new(),
                revision: None,
            });
        };
        let mut book: Self = serde_json::from_slice(&bytes)?;
        book.check(&scope)?;
        book.revision = Some(bytes);
        Ok(book)
    }

    fn publish(mut self, scope: &str, path: &Path, job: &Job) -> Result<Self> {
        self.check(scope)?;
        let next = serde_json::to_vec(&self)?;
        ensure!(next.len() <= MAX_FILE, "坐标收藏超过大小上限。");
        // 库锁有效期间在同一目录暂存，完整同步后再次核对原文；其他窗口的增删不会被无声覆盖。
        let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少收藏目录。")?)?;
        file.write_all(&next)?;
        file.as_file().sync_all()?;
        ensure!(
            current(path)? == self.revision,
            caption(
                "坐标已被其他窗口修改，请重新读取。",
                "Saved locations have changed. Reload before editing."
            )
        );
        job.commit()?;
        if self.revision.is_some() {
            file.persist(path).context("未能更新本地坐标。")?;
        } else {
            file.persist_noclobber(path)
                .context("本地坐标文件已经存在。")?;
        }
        self.revision = Some(next);
        Ok(self)
    }
}

/// 输入支持常见的空格、半角和全角逗号；高度可省略，不能补上并未记录的零高度。
fn parse(text: &str, dimension: Dimension) -> Option<Position> {
    let values = text
        .split(|value: char| value.is_whitespace() || matches!(value, ',' | '，'))
        .filter(|value| !value.is_empty())
        .take(4)
        .map(|value| value.parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()?;
    let point = match values.as_slice() {
        &[x, z] => Position {
            dimension,
            x,
            y: None,
            z,
        },
        &[x, y, z] => Position {
            dimension,
            x,
            y: Some(y),
            z,
        },
        _ => return None,
    };
    point.valid().then_some(point)
}

#[derive(Default)]
pub(super) struct Places {
    book: Option<Book>,
    task: Option<Task<Book>>,
    error: Option<String>,
    coordinates: String,
    name: String,
}

impl Places {
    fn start(&mut self, ctx: &Context, world: &WorldRef, update: Option<Book>) {
        let world = world.clone();
        self.error = None;
        self.task = Some(Task::start(
            ctx,
            caption("本地坐标", "Local locations"),
            move |job| {
                job.check()?;
                storage::checked(&world, |root| {
                    location_file(
                        &world.item,
                        root,
                        world.identity,
                        update.is_some(),
                        job,
                        |scope, path| match update {
                            Some(book) => {
                                book.publish(&scope, path.context("无法定位收藏文件。")?, job)
                            }
                            None => Book::read(scope, path),
                        },
                    )
                })
            },
        ));
    }

    pub(super) fn poll(&mut self, ctx: &Context, world: &WorldRef) {
        if let Some(result) = Task::take(&mut self.task) {
            match result {
                Ok(book) => self.book = Some(book),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        // 只有进入地图才查询一次，绘制收藏标记时不再访问文件系统。
        if self.book.is_none() && self.task.is_none() && self.error.is_none() {
            self.start(ctx, world, None);
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// 显式刷新地图也应重读收藏批次，但不撤销已经交给后台的用户修改。
    pub(super) fn refresh(&mut self) {
        if self.task.is_none() {
            self.book = None;
            self.error = None;
        }
    }

    pub(super) fn target(&mut self, point: Position) {
        self.coordinates = match point.y {
            Some(y) => format!("{} {y} {}", point.x, point.z),
            None => format!("{} {}", point.x, point.z),
        };
        self.name.clear();
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        world: &WorldRef,
        dimension: Dimension,
    ) -> Option<Position> {
        let mut locate = None;
        let mut selected = None;
        let mut update = None;
        let mut retry = false;
        // 极矮窗口使输入行与列表一起滚动，避免键盘输入、按钮和滚动条争用同一块区域。
        ScrollArea::vertical()
            .id_salt("map-pins")
            .auto_shrink([false, false])
            .min_scrolled_height(1.)
            .show(ui, |ui| {
                let input = widgets::slot(ui, 31.);
                let field = input.with_max_x(input.right() - 36.);
                let edit = ui
                    .place(
                        field,
                        TextEdit::singleline(&mut self.coordinates)
                            .char_limit(48)
                            .hint_text("X [Y] Z")
                            .desired_width(field.width()),
                    )
                    .on_hover_text(caption(
                        "输入 X Z 或 X Y Z；也可右键选择地图位置",
                        "Enter X Z or X Y Z, or right-click the map",
                    ));
                let point = parse(&self.coordinates, dimension);
                let enter =
                    edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let locate_tip = if point.is_some() {
                    caption("定位", "Locate")
                } else {
                    caption("坐标格式或范围无效", "Invalid coordinates or out of bounds")
                };
                if widgets::tool(
                    ui,
                    centered(input.right_center() - vec2(15., 0.), 30.),
                    "focus",
                    locate_tip,
                    Tone::Tab,
                    point.is_some(),
                ) || enter
                {
                    locate = point;
                }

                let title = widgets::slot(ui, 31.);
                let field = title.with_max_x(title.right() - 36.);
                ui.place(
                    field,
                    TextEdit::singleline(&mut self.name)
                        .char_limit(48)
                        .hint_text(caption("名称（可选）", "Label (optional)"))
                        .desired_width(field.width()),
                );
                let button = centered(title.right_center() - vec2(15., 0.), 30.);
                if self.task.is_some() {
                    Spinner::new().paint_at(ui, button.shrink(6.));
                } else if let Some(error) = &self.error {
                    retry = widgets::tool(ui, button, "refresh", tr("刷新"), Tone::Tab, true);
                    let warning = widgets::slot(ui, 24.);
                    line(
                        ui,
                        warning,
                        caption(
                            "收藏读写失败，点击刷新重试",
                            "Locations unavailable. Reload to retry.",
                        ),
                        12.,
                        false,
                        ERROR,
                        Align::Min,
                    );
                    ui.interact(warning, ui.id().with("pin-error"), Sense::hover())
                        .on_hover_text(error);
                } else if let Some(book) = &self.book {
                    let duplicate = book.pins.iter().any(|pin| Some(pin.point) == point);
                    let full = book.pins.len() >= MAX_PINS;
                    let tip = if duplicate {
                        caption("已收藏此位置", "Already saved")
                    } else if full {
                        caption(
                            "已达 256 个收藏上限",
                            "Limit of 256 saved locations reached",
                        )
                    } else {
                        caption("收藏到本机", "Save location locally")
                    };
                    if widgets::tool(
                        ui,
                        button,
                        "favorite",
                        tip,
                        Tone::Tab,
                        point.is_some() && !duplicate && !full,
                    ) && let Some(point) = point
                    {
                        let mut next = book.clone();
                        next.pins.insert(
                            0,
                            Pin {
                                point,
                                name: self.name.trim().to_owned(),
                            },
                        );
                        update = Some(next);
                        locate = Some(point);
                    }
                }
                let Some(book) = &self.book else { return };
                if book.pins.is_empty() {
                    let hint = widgets::slot(ui, 36.);
                    line(
                        ui,
                        hint,
                        caption("右键地图选取坐标", "Right-click the map to pick a point"),
                        12.,
                        false,
                        MUTED,
                        Align::Center,
                    );
                }
                for (index, pin) in book.pins.iter().enumerate() {
                    let row = widgets::slot(ui, 46.);
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let mut pane = widgets::pane(ui, row, ("pin", pin.point));
                    let coords = pin.point.coordinates();
                    let tip = if pin.name.is_empty() {
                        format!("{}\n{coords}", pin.point.dimension.title())
                    } else {
                        format!("{} · {}\n{coords}", pin.point.dimension.title(), pin.name)
                    };
                    let select = row.with_max_x(row.right() - 34.);
                    let response = hit(&pane, select, "locate", &tip);
                    row_highlight(&pane, response.id, row, response.hovered(), HOVER);
                    glyph(
                        &pane,
                        pin.point.dimension.icon(),
                        centered(select.left_center() + vec2(13., 0.), 19.),
                        MINT,
                    );
                    let text = select.with_min_x(select.left() + 29.);
                    if pin.name.is_empty() {
                        line(&pane, text, &coords, 13., false, TEXT, Align::Min);
                    } else {
                        line(
                            &pane,
                            text.with_max_y(text.center().y),
                            &pin.name,
                            14.,
                            true,
                            TEXT,
                            Align::Min,
                        );
                        line(
                            &pane,
                            text.with_min_y(text.center().y),
                            &coords,
                            12.,
                            false,
                            MUTED,
                            Align::Min,
                        );
                    }
                    if response.clicked() {
                        selected = Some(pin.point);
                    }
                    if widgets::tool(
                        &mut pane,
                        centered(row.right_center() - vec2(15., 0.), 30.),
                        "favorited",
                        tr("取消收藏"),
                        Tone::Tab,
                        self.task.is_none() && self.error.is_none(),
                    ) {
                        let mut next = book.clone();
                        next.pins.remove(index);
                        update = Some(next);
                    }
                }
            });
        if retry || update.is_some() {
            self.start(ui.ctx(), world, update);
        }
        if let Some(point) = selected {
            self.target(point);
            return Some(point);
        }
        locate
    }

    pub(super) fn draw(
        &self,
        ui: &mut Ui,
        area: Rect,
        camera: &Camera,
        dimension: Dimension,
        hover: Option<Pos2>,
    ) {
        let Some(book) = &self.book else { return };
        let layer = widgets::pane(ui, area, "saved-points");
        let mut tip = None;
        for pin in &book.pins {
            if pin.point.dimension != dimension {
                continue;
            }
            let pixel = camera.screen(area, pin.point.center());
            if !area.contains(pixel) {
                continue;
            }
            // 标记不拦截平移手势，重叠时只为距离指针最近的一处显示说明。
            layer
                .painter()
                .circle_filled(pixel, 9., Color32::from_black_alpha(185));
            glyph(&layer, "favorited", centered(pixel, 14.), AMBER);
            if let Some(pointer) = hover {
                let distance = pixel.distance(pointer);
                if distance <= 10. && tip.is_none_or(|(best, _, _)| distance < best) {
                    tip = Some((distance, pixel, pin));
                }
            }
        }
        if let Some((_, pixel, pin)) = tip {
            let tip = format!("{}\n{}", pin.name, pin.point.coordinates());
            layer
                .interact(
                    centered(pixel, 20.),
                    layer.id().with("pin-hover"),
                    Sense::hover(),
                )
                .on_hover_text(tip.trim());
        }
    }
}

#[test]
fn map_pins_keep_dimensions_and_reject_stale_updates() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("pins.json");
    let job = || Job::new(&Context::default(), "坐标收藏");
    let mut book = Book::read("world".into(), Some(&file))?;
    // 相同 X/Z 的跨维度坐标互不覆盖；二维坐标也不应被当成 Y=0。
    for dimension in [Dimension::Overworld, Dimension::End] {
        let point = parse("-1，42", dimension).unwrap();
        assert_eq!(point.y, None);
        book.pins.push(Pin {
            point,
            name: "入口".into(),
        });
    }
    assert!(parse("30000000 64 0", Dimension::Nether).is_none());
    let first = book.publish("world", &file, &job())?;
    let mut other = Book::read("world".into(), Some(&file))?;
    assert_eq!(other.pins.len(), 2);
    assert!(Book::read("another".into(), Some(&file)).is_err());
    other.pins.remove(0);
    other.publish("world", &file, &job())?;
    assert!(first.publish("world", &file, &job()).is_err());
    assert_eq!(
        Book::read("world".into(), Some(&file))?.pins[0]
            .point
            .dimension,
        Dimension::End
    );
    Ok(())
}
