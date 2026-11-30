//! Voice input for the assistant (gated behind the optional `voice` feature so builds without
//! libclang / whisper.cpp compile cleanly).

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};

#[derive(Default)]
pub struct VoiceState;

impl VoiceState {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Serialize)]
pub struct ModelStatus {
    id: &'static str,
    bytes: u64,
    english: bool,
    installed: bool,
}

#[derive(Serialize)]
pub struct VoiceStatus {
    models: Vec<ModelStatus>,
    languages: Vec<&'static str>,
}

#[derive(Serialize, Clone)]
pub struct Progress {
    done: u64,
    total: u64,
}

#[tauri::command]
pub fn voice_status(_app: AppHandle) -> VoiceStatus {
    VoiceStatus { models: Vec::new(), languages: Vec::new() }
}

#[tauri::command]
pub async fn voice_install(_app: AppHandle, _model: String, _on_progress: Channel<Progress>) -> Result<(), String> {
    Err("Voice transcription is disabled in this build (compile with --features voice).".into())
}

#[tauri::command]
pub fn voice_remove(_app: AppHandle, _state: State<'_, VoiceState>, _model: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
pub fn voice_start(_app: AppHandle, _state: State<'_, VoiceState>, _model: String, _on_level: Channel<f32>) -> Result<(), String> {
    Err("Voice transcription is disabled in this build (compile with --features voice).".into())
}

#[tauri::command]
pub async fn voice_stop(_app: AppHandle, _model: String, _language: String, _prompt: String) -> Result<String, String> {
    Err("Voice transcription is disabled in this build (compile with --features voice).".into())
}

#[tauri::command]
pub fn voice_cancel(_state: State<'_, VoiceState>) {}

pub(crate) fn transcribe_clip(_app: &AppHandle, _model: &str, _language: &str, _prompt: &str, _audio: &[f32]) -> Result<String, String> {
    Err("Voice transcription is disabled in this build.".into())
}

pub(crate) fn is_recording(_app: &AppHandle) -> bool {
    false
}
