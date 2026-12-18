//! 原版下载与加载器共享的来源偏好。每类只保存一个值，测速只替换有有效结果的类别。
use crate::locale::tr;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug)]
pub(crate) enum DownloadKind {
    Manifest,
    Client,
    Maven,
    Assets,
}

impl DownloadKind {
    // 同一顺序用于测速、界面与偏好转换。
    pub(crate) const ALL: [Self; 4] = [Self::Manifest, Self::Client, Self::Maven, Self::Assets];

    pub(crate) fn label(self) -> &'static str {
        tr(match self {
            Self::Manifest => "版本清单",
            Self::Client => "客户端文件",
            Self::Maven => "Maven 依赖",
            Self::Assets => "音效、贴图等资源",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum DownloadSources {
    Uniform(bool),
    ByKind {
        manifest: bool,
        client: bool,
        maven: bool,
        assets: bool,
    },
}

pub(crate) type SourceRates = [[Option<u64>; 2]; 4];

impl DownloadSources {
    pub(crate) fn summary(self) -> &'static str {
        match self {
            Self::Uniform(true) => "BMCLAPI",
            Self::Uniform(false) => tr("官方源"),
            Self::ByKind { .. } => tr("按类别选源"),
        }
    }

    pub(crate) fn mirror(self, kind: DownloadKind) -> bool {
        match self {
            Self::Uniform(mirror) => mirror,
            Self::ByKind {
                manifest,
                client,
                maven,
                assets,
            } => match kind {
                DownloadKind::Manifest => manifest,
                DownloadKind::Client => client,
                DownloadKind::Maven => maven,
                DownloadKind::Assets => assets,
            },
        }
    }

    pub(crate) fn selected(self, rates: SourceRates) -> Self {
        // 比较已校验的实收速度。两站均失败或打平时保留当前设置。
        let [manifest, client, maven, assets] = DownloadKind::ALL.map(|kind| {
            let [official, mirror] = rates[kind as usize];
            match mirror.cmp(&official) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => self.mirror(kind),
            }
        });
        if [client, maven, assets].into_iter().all(|v| v == manifest) {
            Self::Uniform(manifest)
        } else {
            Self::ByKind {
                manifest,
                client,
                maven,
                assets,
            }
        }
    }
}

#[test]
fn source_selection_preserves_failed_or_tied_categories() -> anyhow::Result<()> {
    let old: DownloadSources = serde_json::from_str("false")?;
    let next = old.selected([
        [None, Some(5)],
        [Some(8), Some(3)],
        [Some(3), Some(3)],
        [None, None],
    ]);
    assert_eq!(
        DownloadKind::ALL.map(|kind| next.mirror(kind)),
        [true, false, false, false]
    );
    assert_eq!(next.selected([[None, None]; 4]), next);
    assert_eq!(next.selected([[Some(2), Some(1)]; 4]), old);
    assert_eq!(
        serde_json::from_str::<DownloadSources>(&serde_json::to_string(&next)?)?,
        next
    );
    Ok(())
}
