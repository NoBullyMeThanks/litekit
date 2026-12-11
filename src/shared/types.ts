export type LocalAsrKind = 'sense_voice' | 'whisper_turbo';
export type LocalTranslatorKind = 'online_free' | 'custom_api' | 'qwen25_local';
export type ThemeMode = 'dark' | 'light';
export type DockEdge = 'none' | 'top' | 'bottom' | 'left' | 'right';
export interface DockStateEvent {
  edge: DockEdge;
  hidden: boolean;
}
export type CloseAction = 'minimize_to_tray' | 'exit';
export type VadSensitivity = 'high' | 'standard' | 'noise_resistant';

export interface CustomApiConfig {
  api_base: string;
  api_key: string;
  model: string;
}

export interface TranslationTestResult {
  translated_text: string;
  provider_label: string;
  elapsed_ms: number;
}

export interface OverlayStyleConfig {
  bilingual: boolean;
  font_size: number;
  bg_opacity: number;
  max_lines: number;
  click_through: boolean;
  show_audio_meter: boolean;
}

export interface HotkeyConfig {
  toggle_subtitle: string;
  toggle_click_through: string;
  screenshot: string;
  recorder: string;
  dictionary: string;
  note: string;
  color_picker: string;
}

export type RecordingFormat = 'mp4' | 'gif';
export type RecorderResolution = 'original' | '1080p' | '720p';

export interface RecorderSettingsConfig {
  default_format: RecordingFormat;
  resolution: RecorderResolution;
  mp4_fps: number;
  mp4_bitrate_mbps: number;
  gif_fps: number;
  gif_max_width: number;
  record_audio: boolean;
  show_cursor: boolean;
}

export interface ToastPayload {
  id: number;
  kind: 'ok' | 'err';
  message: string;
  duration_ms: number;
}

export interface RecorderStatusEvent {
  state: 'idle' | 'recording' | 'paused' | 'saving' | 'done' | 'error';
  format: RecordingFormat;
  elapsed_sec: number;
  record_audio: boolean;
  file_path: string | null;
  error: string | null;
}

export interface OcrResultPayload {
  status: 'loading' | 'done' | 'error';
  source_text: string;
  translated_text: string;
  is_chinese_only: boolean;
  engine_label: string;
  elapsed_ms: number;
  error: string | null;
}

export interface DetectedWindowRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface CapturedScreenMeta {
  monitor_idx: number;
  width: number;
  height: number;
  monitor_x: number;
  monitor_y: number;
  scale_factor: number;
  is_cursor_monitor: boolean;
  initial_cursor_x: number | null;
  initial_cursor_y: number | null;
  windows: DetectedWindowRect[];
}

export interface AppSettings {
  theme: ThemeMode;
  auto_start: boolean;
  close_action: CloseAction;
  screenshots_dir: string | null;
  recordings_dir: string | null;
  models_dir: string | null;
  asr_engine: LocalAsrKind;
  translator_engine: LocalTranslatorKind;
  custom_api: CustomApiConfig;
  source_lang: string;
  vad_sensitivity: VadSensitivity;
  audio_device_id: string | null;
  overlay: OverlayStyleConfig;
  hotkeys: HotkeyConfig;
  recorder: RecorderSettingsConfig;
}

export interface AudioDeviceInfo {
  id: string;
  name: string;
  is_default: boolean;
}

export interface ModelPackageStatus {
  id: string;
  name: string;
  category: 'asr' | 'translator' | 'ocr' | 'dict';
  description: string;
  size_label: string;
  required: boolean;
  installed: boolean;
  local_path: string;
}

export interface DictMeaning {
  pos: string;
  definitions: string[];
}

export interface DictExample {
  en: string;
  zh: string;
}

export interface DictWordForm {
  label: string;
  value: string;
}

export interface DictSuggestion {
  word: string;
  brief: string;
}

export interface DictLookupResult {
  query: string;
  mode: 'word' | 'sentence';
  status: 'idle' | 'loading' | 'done' | 'error';
  headword: string;
  phonetic_uk: string;
  phonetic_us: string;
  audio_uk_url: string;
  audio_us_url: string;
  exam_tags: string[];
  meanings: DictMeaning[];
  forms: DictWordForm[];
  examples: DictExample[];
  sentence_translation: string;
  source_label: string;
  elapsed_ms: number;
  error: string | null;
}

export interface DownloadProgressEvent {
  package_id: string;
  stage: string;
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
}

export interface SubtitleLine {
  segment_id: number;
  source_text: string;
  translated_text: string;
  is_translating: boolean;
  timestamp_ms: number;
  latency_ms: number;
}

export interface SubtitleStatusEvent {
  running: boolean;
  click_through: boolean;
  active_engine_label: string;
  error: string | null;
}

export interface ToolDescriptor {
  id: string;
  name: string;
  description: string;
  default_hotkey: string | null;
  phase: string;
  availability: 'active' | 'planned';
  shared_engines: string[];
}
