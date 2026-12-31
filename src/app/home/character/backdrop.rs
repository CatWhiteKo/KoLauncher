//! 手动选景与跟随实例共用一条换景时间线。只交叠原片，不复制人物、控件或标题栏。
use super::*;

/// 保持原片和柔焦副本同源。窗口缩放导致全景缓存换档时，退出的场景也不能半途失效。
struct Photo {
    scene: CharacterScene,
    picture: TextureHandle,
    soft: TextureHandle,
    // 与原色柔焦共用取景坐标，只在界面周围渐入压过高光的小图。
    tone: TextureHandle,
    // 上一次换景被打断时这张照片实际占的比重；最后一张始终为本次选中的场地。
    weight: f32,
}

impl Photo {
    /// 原生和普通路径使用同一份中断权重，连选第三个实例也从实际已显示的画面接续。
    fn share(&self, active: bool, amount: f32) -> f32 {
        self.weight * (1. - amount) + if active { amount } else { 0. }
    }

    fn matches(&self, scene: CharacterScene, picture: &TextureHandle) -> bool {
        // 内置图按场地识别，不把高清版换成小图当作切景。本机图片还要区分取色恰好相同的两张照片。
        self.scene == scene
            && (matches!(scene, CharacterScene::BuiltIn(_)) || self.picture.id() == picture.id())
    }

    /// 选区由屏幕坐标决定，取色由同一位置的照片决定。换景时每层只占对应的柔焦份额。
    fn surround(
        &self,
        frame: &surround::Surround,
        share: f32,
        above: f32,
        handoff: Option<(surround::Surround, f32)>,
    ) -> Shape {
        let area = frame.area;
        let lens = self.lens(area);
        let mesh = lens.mesh(area, self.tone.id(), true, |point, _| {
            // 首页和衣柜看的是同一片风景。交接时只插值控件下的收光量，不回放第二张全屏图。
            let target = frame.coverage(point);
            let blur = handoff.map_or(target, |(home, progress)| {
                // 窗口在转身期间跨屏或改变大小时，旧光区也按当前画面中的相对位置取样。
                let relative = (point - area.min) / area.size();
                let before = home.coverage(home.area.lerp_inside(relative));
                egui::lerp(before..=target, progress)
            });
            let weight = blur * share / (1. - blur * above);
            Color32::from_white_alpha((255. * weight).round() as u8)
        });
        Shape::mesh(mesh)
    }
}

/// 仅记录上次出画的配比和构图。动效结束立即松开旧原片，不为十个场地各留一个高清缓存。
#[derive(Default)]
pub(in crate::app) struct Backdrop {
    photos: Vec<Photo>,
    previous: f64,
    progress: f32,
    from: Option<Framing>,
    framing: Option<Framing>,
    // 交接时只带走首页控件形成的五处光区，不持有截图和第二套风景纹理。
    pub(super) home: Option<surround::Surround>,
    // 任务条和提示条进出时，控件光区短暂逐帧变化；记录上一帧的正文范围以识别这段动画。
    body: Option<Rect>,
    // 单一缓存槽随布局替换，在页面和场景间切换时不积累旧尺寸。
    veil: Option<(surround::Surround, TextureId, Shape)>,
    // 原生画笔仅为持续出画的机位保留清晰底片。换景的额外光区和柔焦端点用完立即释放。
    #[cfg(windows)]
    plates: Option<Plates>,
}

#[cfg(windows)]
#[derive(Default)]
struct Plates {
    scale: f32,
    images: Vec<Still>,
}

#[cfg(windows)]
struct Still {
    texture: TextureId,
    veil: surround::Surround,
    plate: std::sync::Arc<crate::native::Plate>,
}

#[cfg(windows)]
impl Plates {
    fn composite(
        &mut self,
        photos: &[Photo],
        frame: surround::Surround,
        amount: f32,
        handoff: Option<(surround::Surround, f32)>,
    ) -> Shape {
        // 旧底片只活到本帧取完。换图、搜索栏展开或实例绑定变化时，不能复用不匹配的旧光区。
        let mut next = Vec::with_capacity(photos.len() + 1);
        let mut stack = Vec::with_capacity(photos.len() + 1);
        let mut add = |photo: &Photo, sharp: bool, veil: surround::Surround, weight: f32| {
            // 低于半个色阶的份额不可见，不为它提前生成一整幅高分屏底片。
            if weight < 0.5 / 255. {
                return;
            }
            let texture = if sharp {
                photo.picture.id()
            } else {
                photo.soft.id()
            };
            let cached = self
                .images
                .iter()
                .position(|image| image.texture == texture && image.veil == veil);
            let image = if let Some(slot) = cached {
                self.images.swap_remove(slot)
            } else {
                // 复用正常绘制的网格，保证超宽屏延展与静止后的取景一致。人物、按钮和文字不进入底片。
                let mut layers = Vec::with_capacity(3);
                photograph(veil.area, photo, 1., if sharp { 1. } else { 0. }, |shape| {
                    layers.push(shape)
                });
                layers.push(photo.surround(&veil, 1., 0., None));
                Still {
                    texture,
                    veil,
                    plate: crate::native::Plate::new(veil.area, self.scale, layers),
                }
            };
            stack.push((image.plate.clone(), weight));
            next.push(image);
        };
        for (index, photo) in photos.iter().enumerate() {
            // 收光量对所有相片相同，故先合成带收光的清晰和柔焦端点，再按原来的景深曲线混色。
            let share = photo.share(index + 1 == photos.len(), amount);
            let sharp = SceneStep::ease((share * 2. - 1.).clamp(0., 1.)) * share;
            for (focused, weight) in [(true, sharp), (false, share - sharp)] {
                if let Some((home, progress)) = handoff {
                    // 换景中途进入衣柜也保留原来的景深和占比，只在同一机位交接两处控件光区。
                    add(photo, focused, home, weight * (1. - progress));
                    add(photo, focused, frame, weight * progress);
                } else {
                    add(photo, focused, frame, weight);
                }
            }
        }
        self.images = next;
        crate::native::Plate::compose(frame.area, stack)
    }
}

impl Backdrop {
    /// 只有已有起始画面的换景才需要延后选择落盘，空库和普通封面不等待。
    pub(in crate::app) fn changing(&self) -> bool {
        !self.photos.is_empty() && self.progress < 1.
    }

    /// 往返衣柜和离屏测量都只借用当前时刻。持续对齐时钟，恢复换景时不把暂停时间补进下一帧。
    fn hold(&mut self, ui: &Ui) -> Option<SceneStep> {
        let scene = self.photos.last()?.scene;
        self.previous = ui.input(|input| input.time);
        Some(SceneStep::new(scene, self.progress, false))
    }

    /// 以实际显示的画面为起点。连续点选只重算已有照片的权重，重选同一场地不会叠加相同大图。
    fn retarget(&mut self, mut next: Photo) {
        let amount = SceneStep::ease(self.progress);
        for photo in &mut self.photos {
            photo.weight *= 1. - amount;
        }
        if let Some(active) = self.photos.last_mut() {
            active.weight += amount;
        }
        if let Some(index) = self
            .photos
            .iter()
            .position(|old| old.matches(next.scene, &next.picture))
        {
            next.weight = self.photos.remove(index).weight;
        }
        // 透明度不足一个色阶的残余层不再参与整窗采样。剩下的比例重新归一，避免多次改选逐渐变暗。
        self.photos.retain(|photo| photo.weight >= 1. / 255.);
        self.photos.push(next);
        let total: f32 = self.photos.iter().map(|photo| photo.weight).sum();
        let last = self.photos.len() - 1;
        for (index, photo) in self.photos.iter_mut().enumerate() {
            photo.weight /= total;
            // 离场图的占比只会下降。已经失焦的内置场景只留同宽高比的小图，连按方向键也不积压大图。
            if index != last
                && photo.weight <= 0.5
                && matches!(photo.scene, CharacterScene::BuiltIn(_))
            {
                photo.picture = photo.soft.clone();
            }
        }
        self.from = self.framing;
        self.progress = 0.;
    }

    /// 用输入时间而非重绘次数计时，同一帧的额外布局不会让场景、人物或视线多走一步。
    fn advance(&mut self, ui: &Ui, next: Photo, equipment: bool) -> SceneStep {
        let (now, focused) = ui.input(|input| {
            (
                input.time,
                input.focused && input.viewport().minimized != Some(true),
            )
        });
        let scene = next.scene;
        let changed = equipment
            || self
                .photos
                .last()
                .is_some_and(|photo| !photo.matches(scene, &next.picture));
        let animate =
            focused && ui.is_enabled() && ui.is_visible() && ui.style().animation_time > 0.;
        if !animate || self.photos.is_empty() {
            // 首次显示、返程离屏取景和减少动态效果都直接落到终点，不播放一遍无来源的入场。
            self.photos.clear();
            self.photos.push(next);
            self.progress = 1.;
        } else if changed {
            self.retarget(next);
        } else {
            // 窗口跨越高清切换阈值时只换纹理，保留该场地已有的份额和动画进度。
            let active = self.photos.last_mut().expect("已选定角色场景");
            active.picture = next.picture;
            let delta = (now - self.previous).clamp(0., 0.05) as f32;
            self.progress = (self.progress + delta / 0.58).min(1.);
        }
        self.previous = now;
        if self.progress < 1. {
            ui.ctx().request_repaint();
        } else {
            // 快速切换的混合层只活到当前转场结束。静止时仍只用一份原图、一次柔焦。
            self.photos.drain(..self.photos.len() - 1);
            self.photos[0].weight = 1.;
            self.from = None;
        }
        SceneStep::new(scene, self.progress, changed)
    }

    /// 按同一平滑比例移动镜头、落脚点和头顶昵称。实例栏与启动键继续使用正常布局和点击区域。
    pub(super) fn framing(&mut self, target: Framing, amount: f32) -> Framing {
        let current = self.from.map_or(target, |from| Framing {
            center: egui::lerp(from.center..=target.center, amount),
            floor: egui::lerp(from.floor..=target.floor, amount),
            height: egui::lerp(from.height..=target.height, amount),
            reach: from.reach + (target.reach - from.reach) * amount,
        });
        self.framing = Some(current);
        current
    }

    /// 原片和局部柔焦读取同一份换景比例。中途再选其他场地也不会让上一帧的边角突然换色。
    fn share(&self, index: usize, amount: f32) -> f32 {
        self.photos[index].share(index + 1 == self.photos.len(), amount)
    }

    pub(super) fn surround(
        &mut self,
        frame: surround::Surround,
        amount: f32,
        handoff: Option<(surround::Surround, f32)>,
    ) -> Shape {
        // 先前占住的收光层位于角色和所有控件下方，合成只占这一层，不会把当前人物也烘进风景。
        #[cfg(windows)]
        if let Some(plates) = &mut self.plates {
            return plates.composite(&self.photos, frame, amount, handoff);
        }
        // 静止画面共用一份已细分的网格。交接中的光区与进度有关，不能覆盖两端的稳定缓存。
        if self.photos.len() == 1 && handoff.is_none() {
            let photo = &self.photos[0];
            if let Some((old, texture, shape)) = &self.veil
                && *old == frame
                && *texture == photo.tone.id()
            {
                return shape.clone();
            }
            let shape = photo.surround(&frame, 1., 0., None);
            self.veil = Some((frame, photo.tone.id(), shape.clone()));
            return shape;
        }
        // 从上向下计算每张照片剩余的透光率，再从下向上绘制。多张半透明图不会把遮罩叠厚。
        let mut above = 0.;
        let mut layers = Vec::with_capacity(self.photos.len());
        for (index, photo) in self.photos.iter().enumerate().rev() {
            let share = self.share(index, amount);
            if share >= 0.5 / 255. {
                layers.push(photo.surround(&frame, share, above, handoff));
                above += share;
            }
        }
        layers.reverse();
        Shape::Vec(layers)
    }

    fn paint(&mut self, ui: &Ui, area: Rect, amount: f32, light_sets: usize) -> Rect {
        let last = self.photos.len() - 1;
        // 只有不透明原片可以把收光提前烘在两端。透明壁纸和超出预算的大画布仍走原有的分层绘制。
        #[cfg(windows)]
        {
            let scale = ui.pixels_per_point();
            let size = area.size() * scale;
            // 每个场地最多一张柔焦图，只有占比过半的场地才有额外的清晰图。限制连点时的总量。
            let endpoints = if last == 0 { 1 } else { self.photos.len() + 1 };
            let budget = size.x.ceil() * size.y.ceil() * (endpoints * light_sets) as f32;
            if light_sets > 0
                && area.min == Pos2::ZERO
                && budget <= 3. * 4096. * 2160.
                && self
                    .photos
                    .iter()
                    .all(|photo| matches!(photo.scene, CharacterScene::BuiltIn(_)))
            {
                let plates = self.plates.get_or_insert_with(Plates::default);
                if plates.scale != scale {
                    plates.scale = scale;
                    plates.images.clear();
                }
                // 布局仍立即获得新机位；等控件位置确定后，再将完整风景一次回填到收光层。
                return self.photos[last].lens(area).uv;
            }
            self.plates = None;
        }
        #[cfg(not(windows))]
        let _ = light_sets;
        // 每次最多一个场地占过半画面。它先退出焦点，另一处取得主导后再逐渐清晰，避免两栋建筑重叠。
        // 自选背景可能有透明像素，优先放到底层透出窗口底色；普通机位先画占比最大的底图。
        let base = self
            .photos
            .iter()
            .position(|photo| matches!(photo.scene, CharacterScene::Local(_)))
            .or_else(|| {
                self.photos
                    .iter()
                    .enumerate()
                    .position(|(index, _)| self.share(index, amount) > 0.5)
            })
            .unwrap_or(0);
        let mut total = 0.;
        let mut crop = Rect::NOTHING;
        for index in
            std::iter::once(base).chain((0..self.photos.len()).filter(|&index| index != base))
        {
            let photo = &self.photos[index];
            let weight = self.share(index, amount);
            total += weight;
            // 按累计权重覆盖，不经过黑场。只有占比过半的照片才需要读高清原片，人物始终合焦。
            let opacity = if total > 0. { weight / total } else { 0. };
            let focus = (weight * 2. - 1.).clamp(0., 1.);
            let detail = SceneStep::ease(focus);
            let uv = photograph(area, photo, opacity, detail, |shape| {
                ui.painter().add(shape);
            });
            if index == last {
                crop = uv;
            }
        }
        crop
    }
}

/// 取景坐标独立于控件位置。超宽屏仍只延展两侧，清晰图、柔焦图和收光层必须严格对齐。
struct Lens {
    uv: Rect,
    core: f32,
}

impl Photo {
    fn lens(&self, area: Rect) -> Lens {
        let photo = &self.picture;
        let built_in = matches!(self.scene, CharacterScene::BuiltIn(_));
        let ratio = area.aspect_ratio() / photo.aspect_ratio();
        let mut span = vec2(ratio.min(1.), ratio.recip().min(1.));
        let mut focus = Vec2::splat(0.5);
        if built_in {
            // 原片的天空里有明月、塔尖和飞艇。最多裁掉 10% 的高度，窄窗则向右侧建筑略作让位。
            span.y = span.y.max(0.9);
            focus = vec2(0.57, 0.65);
        }
        let origin = (Vec2::splat(1.) - span) * focus;
        let uv = Rect::from_min_size(origin.to_pos2(), span);
        let core = (ratio * span.y).recip().min(1.);
        Lens { uv, core }
    }
}

impl Lens {
    /// 保留原来超宽屏的八个取景锚点。在各段内部等分屏幕，不因细分柔焦网格而改变地标位置。
    fn columns(&self) -> [(f32, f32); 8] {
        [0., 0.05, 0.15, 0.27, 0.88, 0.94, 0.97, 1.].map(|horizontal| {
            let left = (1. - horizontal / 0.27_f32).max(0.);
            let right = ((horizontal - 0.88) / 0.12).max(0.);
            let edge = 0.5 * (1. + right * right - left * left);
            let across = horizontal * self.core + edge * (1. - self.core);
            (across, horizontal)
        })
    }

    /// 只在边缘光区需要细分；普通分辨率下的清晰底图和转场失焦图仍直接画一个矩形。
    fn mesh(
        &self,
        area: Rect,
        texture: TextureId,
        fine: bool,
        color: impl Fn(Pos2, f32) -> Color32,
    ) -> Mesh {
        // 横向沿投影后的屏幕距离采样。大窗口限制网格大小，拖动边框不产生按尺寸增长的纹理缓存。
        let mut columns = Vec::new();
        for pair in self.columns().windows(2) {
            let [(start, left), (end, right)] = [pair[0], pair[1]];
            let steps = if fine {
                ((end - start) * (area.width() / 26.).clamp(24., 64.)).ceil() as usize
            } else {
                1
            };
            for index in 0..steps {
                let amount = index as f32 / steps as f32;
                columns.push((
                    egui::lerp(start..=end, amount),
                    egui::lerp(left..=right, amount),
                ));
            }
        }
        columns.push((1., 1.));
        let rows = if fine {
            (area.height() / 22.).ceil().clamp(16., 48.) as usize
        } else {
            1
        };
        let mut mesh = Mesh::with_texture(texture);
        mesh.vertices.reserve(columns.len() * (rows + 1));
        mesh.indices.reserve((columns.len() - 1) * rows * 6);
        for row in 0..=rows {
            let vertical = row as f32 / rows as f32;
            for (col, &(across, horizontal)) in columns.iter().enumerate() {
                let pos = area.lerp_inside(vec2(across, vertical));
                mesh.vertices.push(epaint::Vertex {
                    pos,
                    uv: self.uv.lerp_inside(vec2(horizontal, vertical)),
                    color: color(pos, horizontal),
                });
                if row > 0 && col > 0 {
                    let end = mesh.vertices.len() - 1;
                    let prev = end - columns.len();
                    // 中央成片完全透明的网格不送往原生画笔，待机人物的脏区只重绘清晰底图。
                    if [prev - 1, prev, end, end - 1]
                        .iter()
                        .all(|&index| mesh.vertices[index].color.a() == 0)
                    {
                        continue;
                    }
                    let end = end as u32;
                    let prev = prev as u32;
                    mesh.add_triangle(prev - 1, prev, end);
                    mesh.add_triangle(prev - 1, end, end - 1);
                }
            }
        }
        mesh
    }
}

/// 这里只处理换景时的全图离焦。稳定后由控件自己的柔焦层接管，不再沿四条直边统一糊一圈。
fn photograph(
    area: Rect,
    plate: &Photo,
    opacity: f32,
    detail: f32,
    mut draw: impl FnMut(Shape),
) -> Rect {
    let lens = plate.lens(area);
    if opacity < 0.5 / 255. {
        return lens.uv;
    }
    let tint = |weight: f32| Color32::from_white_alpha((255. * weight).round() as u8);
    // 清晰图和柔焦图共同占用这一张照片的份额。两层相叠前，先扣掉上层柔焦透过的比例。
    let sharp = |focus: f32| {
        if opacity >= 1. {
            Color32::WHITE
        } else {
            tint(opacity * focus / (1. - opacity + opacity * focus))
        }
    };
    if lens.core < 1. {
        // 超宽屏延展区按拉伸量失焦。两个网格在同一顶点使用相同焦距，不让伸展部分在换景中提早显现。
        let stretch = ((1. - lens.core) * 4.).min(1.);
        let focus = |horizontal: f32| {
            let edge = (1. - horizontal / 0.27)
                .max((horizontal - 0.88) / 0.12)
                .max(0.);
            (1. - stretch * edge) * detail
        };
        if detail > 0. {
            let mesh = lens.mesh(area, plate.picture.id(), false, |_, across| {
                sharp(focus(across))
            });
            draw(Shape::mesh(mesh));
        }
        let mesh = lens.mesh(area, plate.soft.id(), false, |_, across| {
            tint(opacity * (1. - focus(across)))
        });
        draw(Shape::mesh(mesh));
    } else if plate.picture.id() == plate.soft.id() {
        // 透明壁纸与已经完全失焦的旧照片都只采样一次，不重复叠加照片本身的透明度。
        draw(Shape::image(
            plate.picture.id(),
            area,
            lens.uv,
            tint(opacity),
        ));
    } else {
        if detail > 0. {
            draw(Shape::image(
                plate.picture.id(),
                area,
                lens.uv,
                sharp(detail),
            ));
        }
        if detail < 1. {
            draw(Shape::image(
                plate.soft.id(),
                area,
                lens.uv,
                tint(opacity * (1. - detail)),
            ));
        }
    }
    lens.uv
}

/// 首页换景和各工作区取景都从这里选择来源。自动模式使用全局图片或当前实例分配的场地。
enum Source {
    World(Location),
    Local(theme::Wallpaper),
}

impl Source {
    /// 同一个机位的两张小图只上传一次。窗口切换高清档位时复用柔焦，本机背景则按原图句柄区分。
    fn photo(self, ui: &Ui, backdrop: &Backdrop) -> Photo {
        let picture = self.picture(ui);
        let scene = match &self {
            Self::World(place) => CharacterScene::BuiltIn(*place),
            Self::Local(image) => CharacterScene::Local(image.light),
        };
        let known = backdrop
            .photos
            .iter()
            .find(|photo| photo.matches(scene, &picture));
        let (soft, tone) = if let Some(old) = known {
            (old.soft.clone(), old.tone.clone())
        } else {
            // 只保留当前转场需要的原色与收光纹理。两者都使用线性采样，不重新压缩或模糊大图。
            let pixels = match self {
                Self::World(place) => place.plate().edges(),
                Self::Local(image) => image.soft,
            };
            let color = surround::tone(&pixels);
            // 半透明本机图片只通过换景权重淡入淡出。对同一片透明区域再叠一层柔焦会让它瞬间变实。
            let soft = if matches!(scene, CharacterScene::Local(_))
                && pixels.pixels.iter().any(|color| color.a() < 255)
            {
                picture.clone()
            } else {
                ui.ctx()
                    .load_texture("scene-soft", pixels, TextureOptions::LINEAR)
            };
            let tone = ui
                .ctx()
                .load_texture("scene-surround", color, TextureOptions::LINEAR);
            (soft, tone)
        };
        Photo {
            scene,
            picture,
            soft,
            tone,
            weight: 0.,
        }
    }

    fn picture(&self, ui: &Ui) -> TextureHandle {
        match self {
            Self::World(place) => place.plate().picture(ui),
            Self::Local(image) => image.picture.clone(),
        }
    }
}

impl Launcher {
    fn scene_source(&mut self, ui: &Ui) -> Source {
        let look = &self.lib.activity().look;
        if let Some(place) = look.scene {
            return Source::World(place);
        }
        // 全局山谷和晴空也使用同一世界的地面机位，不把人画在封面半空中。
        match look.backdrop {
            1 => return Source::World(Location::Castle),
            2 => return Source::World(Location::Airship),
            3 => {
                if let Some(image) = theme::wallpaper(ui) {
                    return Source::Local(image);
                }
            }
            _ => {}
        }
        // 设置页或空库可能早于实例栏绘制。相同的目录修订号只做一次分配。
        self.sidebar.scenes.sync(&self.lib);
        let slot = self
            .lib
            .instance(&self.current)
            .map_or(0, |item| self.sidebar.scenes.slot(item));
        Source::World(gallery::location(ui, slot))
    }

    /// 面板只需当前场地名称和勾选状态，不能为每个候选项预加载大图。
    pub(super) fn current_place(&mut self, ui: &Ui) -> Option<Location> {
        match self.scene_source(ui) {
            Source::World(place) => Some(place),
            Source::Local(_) => None,
        }
    }

    /// 二级页面只推进照片，不读装备、皮肤和动作。返回首页时可以直接复用同一套镜头与柔焦纹理。
    pub(in crate::app) fn workspace_scene(&mut self, ui: &Ui, settings: bool, shared: bool) {
        // 和首页用同一窗口坐标系，不随当前页面的可用正文、底部通知栏或下载进度改变取景。
        let area = ui.ctx().content_rect();
        let main = !settings && self.login.is_none() && !self.wardrobe.open;
        let sources = main && matches!(self.page, Page::Vanilla | Page::Packs(_));
        let server = main && self.page == Page::Servers && self.lib.servers().is_empty();
        let frame = surround::Surround::workspace(area, main, settings, sources, server);
        // 点击人物可能发生在换景中途。交接期间沿用点击帧的原始配比，不重复采样或提早切到目标照片。
        let amount = if shared && let Some(frozen) = self.sidebar.backdrop.hold(ui) {
            frozen.amount
        } else {
            let next = self.scene_source(ui).photo(ui, &self.sidebar.backdrop);
            self.sidebar.backdrop.advance(ui, next, false).amount
        };
        let backdrop = &mut self.sidebar.backdrop;
        let handoff = if shared {
            backdrop
                .home
                .map(|home| (home, self.sidebar.expedition.stage_opacity()))
        } else {
            // 普通工作区只延续照片。下次从这里回到首页时，按当时的角色和场地重新定脚位。
            backdrop.home = None;
            backdrop.from = None;
            backdrop.framing = None;
            None
        };
        // 普通静态页面不需要额外底片。若往返中途改变了窗口尺寸，则沿用相对坐标重新计算收光。
        let light_sets = match handoff {
            Some((home, _)) if home.area == area => 2,
            Some(_) => 0,
            None => usize::from(backdrop.photos.len() > 1),
        };
        backdrop.paint(ui, area, amount, light_sets);
        ui.painter().add(backdrop.surround(frame, amount, handoff));
        theme::shade(ui, area, CornerRadius::ZERO);

        // 换景中间帧本身已失焦，不再叠一张不同场地的磨砂层。随主导照片重新合焦逐渐补回面板柔焦。
        // 即便快速切景使每张图权重都不超过一半，显示器缩略预览也始终使用当前场地。
        for (index, photo) in backdrop.photos.iter().enumerate() {
            let share = backdrop.share(index, amount);
            if share > 0.5 || index + 1 == backdrop.photos.len() {
                let lens = photo.lens(area);
                let soft = if photo.soft.id() == photo.picture.id() {
                    // 透明壁纸的柔焦图已与深色衬底合成，避免直接把半透明原图重复覆盖两次。
                    &photo.tone
                } else {
                    &photo.soft
                };
                scene::mount(scene::Frost {
                    bounds: area,
                    uv: lens.uv,
                    columns: lens.columns(),
                    picture: photo.picture.id(),
                    size: photo.picture.size_vec2(),
                    soft: soft.id(),
                    opacity: SceneStep::ease((share * 2. - 1.).max(0.)),
                });
                break;
            }
        }
    }

    pub(super) fn paint_scene(&mut self, ui: &Ui, body: Rect) -> (SceneStep, Rect) {
        let step = if self.sidebar.expedition.returning()
            && self.sidebar.backdrop.changing()
            && let Some(frozen) = self.sidebar.backdrop.hold(ui)
        {
            // 返回取景使用禁用的临时界面，不能让它把正在播放的场景重置到终点。
            frozen
        } else {
            let next = self.scene_source(ui).photo(ui, &self.sidebar.backdrop);
            let equipment = self
                .sidebar
                .expedition
                .equip(ui, next.scene, &self.lib, &self.current);
            self.sidebar.backdrop.advance(ui, next, equipment)
        };
        let backdrop = &mut self.sidebar.backdrop;
        // 底栏进出期间只按原分层画变化的光区，不逐帧创建新的全屏底片。窗口机位始终不受底栏影响。
        let fixed = backdrop
            .body
            .replace(body)
            .is_none_or(|previous| previous == body);
        let visible = ui.is_enabled() && ui.input(|input| input.focused);
        let cache =
            fixed && visible && (backdrop.photos.len() > 1 || liquid::compositing(ui.ctx()));
        let crop = backdrop.paint(ui, ui.ctx().content_rect(), step.amount, usize::from(cache));
        (step, crop)
    }
}
