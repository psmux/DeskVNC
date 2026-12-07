use super::onboarding::Palette;
use gpui::{div, prelude::*, px, rgb, rgba, AnyElement};
use remote_core::{RfbUpdateMode, RttSource};
use vnc_core::types::{encoding, SecurityType};

use crate::viewer::Viewer;

impl Viewer {
    pub(super) fn stats_overlay(&self, palette: Palette, toolbar: bool) -> AnyElement {
        let size = self.presentation.facts.size.map_or_else(
            || "Waiting for desktop size".to_owned(),
            |(w, h)| format!("{w} × {h}"),
        );
        let mut panel = div()
            .id("connection-metrics")
            .occlude()
            .cursor_default()
            .w_full()
            .max_w(px(350.))
            .max_h_full()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.outline))
            .bg(rgba((palette.inset << 8) | 0xeb))
            .text_color(rgb(palette.primary))
            .text_size(px(11.))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Connection metrics"),
            )
            .child(row(palette, "Remote desktop", size));
        if let Some(sample) = self.presentation.metrics {
            let wire = sample.wire;
            let work = sample.work;
            if let Some(rfb) = wire.rfb_negotiation {
                let updates = match rfb.updates {
                    RfbUpdateMode::IncrementalRequests => "Incremental requests",
                    RfbUpdateMode::ContinuousUpdates => "Continuous updates",
                    RfbUpdateMode::AppleHighPerformance => "High Performance (SRTP)",
                    RfbUpdateMode::ApplePush => "Apple push updates",
                    RfbUpdateMode::SwitchingToRequests => "Switching to requests",
                    RfbUpdateMode::AwaitingFullRefresh => "Waiting for full refresh",
                };
                panel = panel
                    .child(row(
                        palette,
                        "RFB transport",
                        if rfb.apple_record_layer {
                            "Apple encrypted RFB"
                        } else {
                            "RFB"
                        },
                    ))
                    .child(row(
                        palette,
                        "Security · update delivery",
                        format!("{} · {updates}", security_name(rfb.security_type)),
                    ));
            }
            if let Some(audio) = wire.gamestream_audio {
                panel = panel
                    .child(row(
                        palette,
                        self.presentation
                            .gamestream_decoder
                            .unwrap_or("GameStream video"),
                        format!(
                            "{:.1} fps · {:.2} Mb/s",
                            wire.fps,
                            wire.throughput_bps / 1e6
                        ),
                    ))
                    .child(row(palette, "Video decode", ms(work.media_ms)))
                    .child(row(
                        palette,
                        "Opus stereo · 48 kHz",
                        format!("{:.0} kb/s", audio.payload_kbps),
                    ))
                    .child(row(
                        palette,
                        "Audio packets · received / decoded",
                        format!("{} / {}", audio.data_packets, audio.decoded_packets),
                    ))
                    .child(row(
                        palette,
                        "Missing / concealed",
                        format!("{} / {}", audio.missing_packets, audio.concealed_packets),
                    ))
                    .child(row(
                        palette,
                        "Invalid / delivery drops",
                        format!("{} / {}", audio.invalid_packets, audio.delivery_drops),
                    ));
                panel = panel.child(row(
                    palette,
                    "Longest audio receive gap",
                    format!("{:.1} ms", audio.max_receive_gap_ms),
                ));
                if let Some(playback) = sample.playback {
                    let state = match playback.state {
                        remote_audio::playout::OutputState::Waiting => "Waiting for audio",
                        remote_audio::playout::OutputState::Buffering => "Buffering",
                        remote_audio::playout::OutputState::Playing => "Playing",
                        remote_audio::playout::OutputState::Unavailable => "Unavailable",
                    };
                    let peak = if playback.peak == 0 {
                        "Silence".to_owned()
                    } else {
                        format!(
                            "{:.1} dBFS",
                            20. * (f64::from(playback.peak) / 32768.).log10()
                        )
                    };
                    panel = panel
                        .child(row(palette, "Output peak", peak))
                        .child(row(palette, "Audio output", state))
                        .child(row(
                            palette,
                            "Queued / refill target",
                            format!(
                                "{:.1} / {:.0} ms",
                                playback.queued_frames as f64 / 48.,
                                playback.reserve_frames as f64 / 48.
                            ),
                        ))
                        .child(row(
                            palette,
                            "Underruns / device errors",
                            format!("{} / {}", playback.underruns, playback.device_errors),
                        ))
                        .child(row(
                            palette,
                            "PCM discarded",
                            format!("{:.1} ms", playback.discarded_frames as f64 / 48.),
                        ));
                }
            } else {
                let (latency_label, latency) = match wire.rtt_source {
                    RttSource::Fence => ("RTT · Fence", Some(wire.rtt_ms)),
                    RttSource::IdleProbe => ("RTT estimate · idle probe", Some(wire.rtt_ms)),
                    RttSource::UpdatePipeline => ("Request → update · estimate", Some(wire.rtt_ms)),
                    RttSource::None => ("Network RTT", None),
                };
                let gpu = self
                    .presentation
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.gpu);
                let (decode_label, decode_value) =
                    if let Some(hevc) = wire.apple_media.filter(|m| m.hevc) {
                        (
                            "Hardware HEVC decode · max strip",
                            ms(Some(f64::from(hevc.hevc_decode_max_ms))),
                        )
                    } else if wire.rfb_mvs_decode.is_some()
                        || wire.current_encoding == encoding::APPLE_MVS
                    {
                        let value = wire.rfb_mvs_decode.map_or_else(
                            || ms(None),
                            |timing| {
                                let mean_ms = timing.total_ms / timing.rectangles as f32;
                                format!("{mean_ms:.2} / {:.2} ms", timing.max_ms)
                            },
                        );
                        ("MVS decode · rect avg / max", value)
                    } else {
                        (
                            if gpu {
                                "DXVA decode + GPU conversion"
                            } else {
                                "Per update · JPEG / H.264 decode"
                            },
                            ms(work.media_ms),
                        )
                    };

                panel = panel
                    .child(row(
                        palette,
                        "RFB encoding · last rectangle",
                        if wire.current_encoding == vnc_core::apple::wire::encoding::MEDIA_ANNOUNCE
                            && wire.apple_media.is_some_and(|m| m.hevc)
                        {
                            String::from("Apple HEVC 4:4:4 (SRTP)")
                        } else {
                            encoding_name(wire.current_encoding)
                        },
                    ))
                    .child(row(palette, latency_label, ms(latency.map(f64::from))))
                    .child(row(
                        palette,
                        "Receive / send",
                        format!(
                            "{:.2} / {:.2} Mb/s",
                            wire.throughput_bps / 1e6,
                            wire.throughput_up_bps / 1e6
                        ),
                    ))
                    .child(row(
                        palette,
                        "RFB update time share",
                        format!("{:.0}%", wire.server_duty_cycle * 100.),
                    ))
                    .child(row(
                        palette,
                        "RFB updates · receive / change",
                        format!("{:.1} / {:.1} per s", wire.fps, work.changed_hz),
                    ))
                    .child(row(
                        palette,
                        "Longest RFB update gap",
                        ms(wire.rfb_max_update_gap_ms.map(f64::from)),
                    ))
                    .child(row(
                        palette,
                        "RFB → viewer delivery · max",
                        ms(wire.rfb_max_delivery_ms.map(f64::from)),
                    ))
                    .child(row(
                        palette,
                        "Per rect · read / wake wait",
                        ms(wire.rfb_rect_timing.map(|timing| f64::from(timing.wait_ms))),
                    ))
                    .child(row(
                        palette,
                        "Per rect · active processing",
                        ms(wire
                            .rfb_rect_timing
                            .map(|timing| f64::from(timing.active_ms))),
                    ))
                    .child(row(palette, decode_label, decode_value))
                    .child(row(
                        palette,
                        "Per update · framebuffer apply",
                        ms(work.compose_ms),
                    ))
                    .child(row(
                        palette,
                        if gpu {
                            "Video surface"
                        } else {
                            "BGRA snapshot"
                        },
                        if gpu {
                            "D3D11 shared BGRA".to_owned()
                        } else {
                            format!(
                                "{} · {:.1}/s · {:.1} MiB/s",
                                ms(work.snapshot_ms),
                                work.snapshot_hz,
                                work.snapshot_mib_s
                            )
                        },
                    ));
                if let Some(media) = wire.apple_media {
                    #[cfg(target_os = "macos")]
                    {
                        let output = self.presentation.audio_playback;
                        panel = panel
                            .child(row(
                                palette,
                                "AAC-ELD decoded / missing / errors / queue drops",
                                format!(
                                    "{} / {} / {} / {}",
                                    media.audio_decoded,
                                    media.audio_missing,
                                    media.audio_errors,
                                    media.audio_queue_drops
                                ),
                            ))
                            .child(row(
                                palette,
                                "CoreAudio buffers returned / dropped",
                                format!("{} / {}", output.returned, output.dropped),
                            ))
                            .child(row(
                                palette,
                                "Audio drops · worker / ring / late / unavailable",
                                format!(
                                    "{} / {} / {} / {}",
                                    output.worker_full,
                                    output.ring_full,
                                    output.late,
                                    output.unavailable
                                ),
                            ));
                        if output.device_error != 0 {
                            panel = panel.child(row(
                                palette,
                                "CoreAudio output error",
                                output.device_error.to_string(),
                            ));
                        }
                    }
                    if media.hevc {
                        panel = panel
                            .child(row(
                                palette,
                                "Reordered packets / expired or full windows",
                                format!(
                                    "{} / {}",
                                    media.hevc_reordered_packets, media.hevc_reorder_failures
                                ),
                            ))
                            .child(row(
                                palette,
                                "Decode queue waits",
                                media.hevc_decode_queue_waits.to_string(),
                            ));
                    }
                    if let Some(reason) = &self.presentation.dxva_fallback {
                        panel = panel.child(row(palette, "DXVA fallback", reason.to_string()));
                    }
                    panel = panel
                        .child(row(
                            palette,
                            "RCTL reports sent",
                            media.rate_reports.to_string(),
                        ))
                        .child(row(
                            palette,
                            if media.hevc {
                                "HEVC strip gap · max"
                            } else {
                                "H.264 picture gap · max"
                            },
                            ms(media.max_picture_gap_ms.map(f64::from)),
                        ))
                        .child(row(
                            palette,
                            "Keyframe recovery · max",
                            ms(media.max_keyframe_wait_ms.map(f64::from)),
                        ))
                        .child(row(
                            palette,
                            "Keyframe requests",
                            media.keyframe_requests.to_string(),
                        ));
                }
                if let Some(update) = wire.rfb_longest_update {
                    panel = panel
                        .child(row(
                            palette,
                            "Slow update · before / after header",
                            format!(
                                "{} / {}",
                                ms(update.before_header_ms.map(f64::from)),
                                ms(Some(f64::from(update.after_header_ms)))
                            ),
                        ))
                        .child(row(
                            palette,
                            "Slow update · damage bounds",
                            format!(
                                "{} rects · {} × {}",
                                update.rectangles, update.damage.width, update.damage.height
                            ),
                        ));
                }
            }
            if let Some(paint) = self.paint_sample {
                panel = panel
                    .child(row(
                        palette,
                        "New images painted",
                        format!("{:.1}/s", paint.hz),
                    ))
                    .child(row(
                        palette,
                        "Snapshot ready → paint",
                        ms(paint.ready_to_paint_ms),
                    ))
                    .child(row(palette, "GPUI paint submission", ms(paint.submit_ms)))
                    .child(row(
                        palette,
                        "Longest gap between paints",
                        ms(paint.max_gap_ms),
                    ));
            }
        } else {
            panel = panel.child(
                div()
                    .text_color(rgb(palette.secondary))
                    .child("Waiting for session statistics"),
            );
        }
        let top = if toolbar && !self.toolbar_bottom {
            62.
        } else {
            12.
        };
        let bottom = if toolbar && self.toolbar_bottom {
            62.
        } else {
            12.
        };
        div()
            .absolute()
            .top(px(top))
            .bottom(px(bottom))
            .left_3()
            .right_3()
            .flex()
            .justify_end()
            .items_start()
            .child(
                panel.child(
                    div()
                        .pt_1()
                        .text_color(rgb(palette.secondary))
                        .child("Last sample · F9 to hide"),
                ),
            )
            .into_any_element()
    }
}

fn row(
    palette: Palette,
    label: &'static str,
    value: impl Into<gpui::SharedString>,
) -> impl IntoElement {
    div()
        .flex()
        .justify_between()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_color(rgb(palette.secondary))
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .max_w(px(174.))
                .text_right()
                .child(value.into()),
        )
}

fn ms(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value:.2} ms"))
}

fn security_name(value: u8) -> String {
    let name = match SecurityType::from_wire(value) {
        SecurityType::None => "None",
        SecurityType::VncAuth => "VNC Auth",
        SecurityType::AppleDh => "Apple DH",
        SecurityType::AppleRsaSrp => "Apple RSA/SRP",
        SecurityType::AppleSrp => "Apple SRP",
        SecurityType::VeNCrypt => "VeNCrypt",
        SecurityType::Tight => "Tight",
        security => return format!("{security:?} ({value})"),
    };
    format!("{name} ({value})")
}

pub(super) fn encoding_name(value: i32) -> String {
    match value {
        encoding::RAW => "Raw",
        encoding::COPY_RECT => "CopyRect",
        encoding::RRE => "RRE",
        encoding::HEXTILE => "Hextile",
        encoding::ZLIB => "Zlib",
        encoding::ZRLE => "ZRLE",
        encoding::TIGHT => "Tight",
        encoding::OPEN_H264 => "Open H.264",
        encoding::APPLE_THOUSANDS => "Apple Thousands",
        vnc_core::apple::wire::encoding::MEDIA_ANNOUNCE => "Apple H.264 (SRTP)",
        encoding::APPLE_MVS => "Apple Adaptive (MVS)",
        _ => return value.to_string(),
    }
    .into()
}
