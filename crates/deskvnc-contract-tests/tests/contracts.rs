#[cfg(any(unix, windows))]
mod agent_listener_contract;
mod agent_mirror_contract;
mod agent_rpc_contract;
mod agent_wire_contract;
mod bench_stage_contract;
mod credential_unlock_contract;
mod desktop_instance_contract;
mod desktop_store_contract;
mod h264_fixture;
mod hevc_contract;
mod rdp_defaults_contract;
mod remote_audio_contract;
mod remote_core_contract;
mod remote_frame_ipc_contract;
mod remote_input_contract;
mod remote_media_transport_contract;
mod remote_session_contract;
mod remote_session_facts_contract;
mod remote_terminal_contract;
mod video_decode_contract;
mod video_render_contract;
mod vnc_apple_codecs_contract;
mod vnc_apple_media_contract;
mod vnc_apple_setup_contract;
mod vnc_presentation_contract;
#[cfg(windows)]
mod windows_video_contract;

mod gamestream_contract;
mod tunnel_settings_contract;

#[cfg(target_os = "macos")]
mod apple_audio_contract;
