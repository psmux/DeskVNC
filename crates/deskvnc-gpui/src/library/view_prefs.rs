use remote_core::{AppleEncodingPreference, ConnectOptions, ProtocolKind, QualityPreset};
use remote_input::FrameFit;
use serde::{Deserialize, Serialize};

use super::Library;
use crate::viewer::Viewer;

const DEFAULTS: &str = "session_view_defaults";

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ViewPreferences {
    scale: Option<Scaling>,
    quality: Option<QualityPreset>,
    display: Option<u32>,
    zoom: Option<f32>,
    apple_encoding: Option<AppleEncodingPreference>,
    pan_edges: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Scaling {
    AspectFit,
    Fit,
    Actual,
}

impl From<FrameFit> for Scaling {
    fn from(value: FrameFit) -> Self {
        match value {
            FrameFit::AspectFit => Self::AspectFit,
            FrameFit::Fill => Self::Fit,
            FrameFit::ActualSize => Self::Actual,
        }
    }
}

impl From<Scaling> for FrameFit {
    fn from(value: Scaling) -> Self {
        match value {
            Scaling::AspectFit => Self::AspectFit,
            Scaling::Fit => Self::Fill,
            Scaling::Actual => Self::ActualSize,
        }
    }
}

impl ViewPreferences {
    pub fn choices() -> [(FrameFit, &'static str); 3] {
        [
            (FrameFit::AspectFit, "Aspect fit"),
            (FrameFit::Fill, "Fit to window"),
            (FrameFit::ActualSize, "Actual size"),
        ]
    }

    pub fn quality_choices() -> [(QualityPreset, &'static str); 5] {
        [
            (QualityPreset::Auto, "Auto"),
            (QualityPreset::High, "Sharp"),
            (QualityPreset::Medium, "Balanced"),
            (QualityPreset::Low, "Responsive"),
            (QualityPreset::BlackAndWhite, "Black & White"),
        ]
    }

    pub fn fit(self) -> FrameFit {
        self.scale.map_or(FrameFit::AspectFit, Into::into)
    }

    pub fn quality(self) -> QualityPreset {
        self.quality.unwrap_or_default()
    }

    pub fn set_fit(&mut self, fit: FrameFit) {
        self.scale = Some(fit.into());
        self.zoom = None;
    }

    pub fn set_quality(&mut self, quality: QualityPreset) {
        self.quality = Some(quality);
    }

    pub fn set_display(&mut self, display: Option<u32>) {
        self.display = display;
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = Some(zoom);
    }

    pub fn set_apple_encoding(&mut self, mode: AppleEncodingPreference) {
        self.apple_encoding = Some(mode);
    }

    pub fn set_pan_edges(&mut self, enabled: bool) {
        self.pan_edges = Some(enabled);
    }

    pub fn apply_options(self, options: &mut ConnectOptions) {
        if let Some(quality) = self.quality {
            options.quality = quality;
        }
        if options.kind() == ProtocolKind::Vnc {
            if let Some(mode) = self.apple_encoding {
                options.vnc_mut().apple_encoding = mode;
            }
        }
    }

    pub fn apply_viewer(self, viewer: &mut Viewer) {
        if let Some(scale) = self.scale {
            viewer.fit = scale.into();
        }
        viewer.display = self.display;
        viewer.pan_edges = self.pan_edges.unwrap_or(false);
        viewer.zoom = self
            .zoom
            .filter(|zoom| (0.25..=8.).contains(zoom))
            .unwrap_or(1.);
    }
}

impl Library {
    fn read_view_preferences(&self, key: &str) -> Option<ViewPreferences> {
        serde_json::from_str(&self.store.get_setting(key).ok().flatten()?).ok()
    }

    pub(super) fn view_defaults(&self) -> ViewPreferences {
        self.read_view_preferences(DEFAULTS).unwrap_or_default()
    }

    pub(super) fn update_view_default(
        &self,
        update: impl FnOnce(&mut ViewPreferences),
    ) -> anyhow::Result<()> {
        let mut settings = self.view_defaults();
        update(&mut settings);
        self.store
            .set_setting(DEFAULTS, &serde_json::to_string(&settings)?)?;
        Ok(())
    }

    pub(super) fn connection_view_preferences(
        &self,
        options: &ConnectOptions,
        saved: bool,
    ) -> ViewPreferences {
        let key = endpoint_key(options.kind(), &options.host, options.port);
        key.as_deref()
            .and_then(|key| self.read_view_preferences(key))
            .unwrap_or_else(|| {
                if saved {
                    ViewPreferences::default()
                } else {
                    self.view_defaults()
                }
            })
    }

    pub(super) fn update_session_view(
        &self,
        update: impl FnOnce(&mut ViewPreferences),
    ) -> anyhow::Result<()> {
        let Some(viewer) = self.viewer() else {
            return Ok(());
        };
        let Some(key) = endpoint_key(viewer.kind(), &viewer.endpoint.0, viewer.endpoint.1) else {
            return Ok(());
        };
        let mut settings = self.read_view_preferences(&key).unwrap_or_default();
        update(&mut settings);
        self.store
            .set_setting(&key, &serde_json::to_string(&settings)?)?;
        Ok(())
    }
}

fn endpoint_key(protocol: ProtocolKind, host: &str, port: u16) -> Option<String> {
    (protocol != ProtocolKind::Ssh
        && !(protocol == ProtocolKind::Boundary && host.starts_with("boundary-")))
    .then(|| {
        format!(
            "session-view-{}-{port}-{}",
            protocol.as_str(),
            vnc_store::normalize_address(host)
        )
    })
}
