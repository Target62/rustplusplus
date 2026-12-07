/**
 * Typed command/event layer mirroring API.md §5. Every screen talks to the desktop core only
 * through `api` and `events`; the active {@link Transport} decides whether calls go to Tauri,
 * to the browser-only dev fixtures, or nowhere (production build opened outside the app).
 */
import type {
  AppInfo,
  AppSettings,
  AppStatus,
  AudioDeviceInfo,
  AuthEvent,
  ClipId,
  ClipList,
  ClipMetadata,
  ClipQueryInput,
  ClipSavedNotice,
  ClipThumbnail,
  CommandErrorBody,
  DeviceAuthStart,
  EncoderInfo,
  ErrorCode,
  ExportResult,
  FeedItem,
  FieldError,
  FirstRunState,
  FolderKind,
  Highlight,
  Me,
  Notice,
  RecorderHealth,
  UpdateClipRequest,
  UploadDetail,
  UploadProgress,
  UserId,
} from './contracts';

export type UpdateClipArgs = UpdateClipRequest;

/** Command name → `{args, result}`; names and argument keys exactly as in API.md §5. */
export interface CommandMap {
  get_status: { args: undefined; result: AppStatus };
  get_settings: { args: undefined; result: AppSettings };
  save_settings: { args: { settings: AppSettings }; result: AppSettings };
  list_clips: { args: { query: ClipQueryInput }; result: ClipList };
  get_clip: { args: { id: ClipId }; result: ClipMetadata };
  update_clip: { args: UpdateClipArgs; result: ClipMetadata };
  delete_clip: { args: { id: ClipId; delete_file: boolean }; result: null };
  reveal_clip: { args: { id: ClipId }; result: null };
  save_clip_now: { args: { seconds?: number }; result: ClipId };
  start_buffer: { args: undefined; result: null };
  stop_buffer: { args: undefined; result: null };
  upload_clip: { args: { id: ClipId }; result: null };
  cancel_upload: { args: { id: ClipId }; result: null };
  sign_in: { args: undefined; result: DeviceAuthStart };
  sign_out: { args: undefined; result: null };
  get_me: { args: undefined; result: Me | null };
  list_audio_devices: { args: undefined; result: AudioDeviceInfo[] };
  list_encoders: { args: undefined; result: EncoderInfo[] };
  // Desktop additions (documented in the agent report as API.md change requests).
  get_app_info: { args: undefined; result: AppInfo };
  open_folder: { args: { kind: FolderKind }; result: null };
  pause_upload: { args: { id: ClipId }; result: null };
  /** SEC-315: the signed-in player confirmed that an upload of an older build goes to `user_id`. */
  adopt_upload: { args: { id: ClipId; user_id: UserId }; result: null };
  get_upload_details: { args: undefined; result: UploadDetail[] };
  get_recorder_health: { args: undefined; result: RecorderHealth };
  set_clip_thumbnail: { args: { thumbnail: ClipThumbnail }; result: null };
  export_account_data: { args: undefined; result: ExportResult };
  delete_account: { args: undefined; result: null };
  get_first_run: { args: undefined; result: FirstRunState };
  complete_first_run: { args: undefined; result: FirstRunState };
}

export type CommandName = keyof CommandMap;
export type ArgsOf<C extends CommandName> = CommandMap[C]['args'];
export type ResultOf<C extends CommandName> = CommandMap[C]['result'];

/** Event name → payload (API.md §5 plus the desktop additions). */
export interface EventMap {
  'app://status': AppStatus;
  'app://clip-saved': ClipSavedNotice;
  /** A library entry changed outside a UI command (upload state, cloud link). */
  'app://clip-updated': ClipMetadata;
  'app://upload-progress': UploadProgress;
  /** Failure reason / capacity wait of one upload changed (desktop addition, F-35/F-41). */
  'app://upload-detail': UploadDetail;
  'app://notification': Notice;
  /** ADR-0012: only delivered after the round of the highlight has ended. */
  'app://highlight': Highlight;
  /** ADR-0012: round/match results only (no kill feed). */
  'app://feed': FeedItem;
  'app://recorder': RecorderHealth;
  'app://auth': AuthEvent;
}
export type EventName = keyof EventMap;
export type Unlisten = () => void;

export interface WindowControls {
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  /** Close button: hides to the tray (the buffer keeps running). */
  hide(): Promise<void>;
  /**
   * Reports whether the native window is on screen (shown and not minimised) whenever that may
   * have changed. Drives the motion gate (src/lib/motion.ts). Resolves to an unsubscribe function.
   */
  watchShown(onChange: (shown: boolean) => void): Promise<Unlisten>;
}

export type TransportKind = 'tauri' | 'fixtures' | 'unavailable';

export interface Transport {
  readonly kind: TransportKind;
  invoke<C extends CommandName>(cmd: C, args: ArgsOf<C>): Promise<ResultOf<C>>;
  listen<E extends EventName>(event: E, handler: (payload: EventMap[E]) => void): Promise<Unlisten>;
  /** URL the webview can load for a local clip file (Tauri asset protocol). */
  assetUrl(path: string): string;
  readonly window: WindowControls;
}

export const ERROR_CODES: readonly ErrorCode[] = [
  'recorder_unavailable',
  'recorder_error',
  'not_integrated',
  'not_signed_in',
  'not_found',
  'validation_failed',
  'network',
  'io',
  'internal',
];

/** Rejection value of every failed command. */
export class CommandError extends Error {
  readonly code: ErrorCode;
  readonly fields: FieldError[];
  constructor(body: CommandErrorBody) {
    super(body.message);
    this.name = 'CommandError';
    this.code = body.code;
    this.fields = body.fields ?? [];
  }

  /** Normalise anything thrown by a transport into a CommandError. */
  static from(err: unknown): CommandError {
    if (err instanceof CommandError) return err;
    if (typeof err === 'object' && err !== null && 'code' in err && 'message' in err) {
      const { code, message } = err;
      const fields = (err as { fields?: unknown }).fields;
      if (typeof code === 'string' && ERROR_CODES.includes(code as ErrorCode)) {
        return new CommandError({
          code: code as ErrorCode,
          message: typeof message === 'string' ? message : String(message),
          fields: Array.isArray(fields) ? (fields as FieldError[]) : [],
        });
      }
    }
    const message = err instanceof Error ? err.message : String(err);
    return new CommandError({ code: 'internal', message });
  }
}

export function isCommandError(err: unknown, code?: ErrorCode): err is CommandError {
  return err instanceof CommandError && (code === undefined || err.code === code);
}

// ---------------------------------------------------------------- active transport

let active: Transport | null = null;

export function setTransport(t: Transport): void {
  active = t;
}

export function getTransport(): Transport {
  if (!active) throw new Error('Transport not initialised');
  return active;
}

export function hasTransport(): boolean {
  return active !== null;
}

async function call<C extends CommandName>(cmd: C, args: ArgsOf<C>): Promise<ResultOf<C>> {
  try {
    return await getTransport().invoke(cmd, args);
  } catch (err) {
    throw CommandError.from(err);
  }
}

export const api = {
  getStatus: () => call('get_status', undefined),
  getSettings: () => call('get_settings', undefined),
  saveSettings: (settings: AppSettings) => call('save_settings', { settings }),
  listClips: (query: ClipQueryInput) => call('list_clips', { query }),
  getClip: (id: ClipId) => call('get_clip', { id }),
  updateClip: (args: UpdateClipArgs) => call('update_clip', args),
  deleteClip: (id: ClipId, deleteFile: boolean) =>
    call('delete_clip', { id, delete_file: deleteFile }),
  revealClip: (id: ClipId) => call('reveal_clip', { id }),
  saveClipNow: (seconds?: number) =>
    call('save_clip_now', seconds === undefined ? {} : { seconds }),
  startBuffer: () => call('start_buffer', undefined),
  stopBuffer: () => call('stop_buffer', undefined),
  uploadClip: (id: ClipId) => call('upload_clip', { id }),
  cancelUpload: (id: ClipId) => call('cancel_upload', { id }),
  pauseUpload: (id: ClipId) => call('pause_upload', { id }),
  adoptUpload: (id: ClipId, userId: UserId) => call('adopt_upload', { id, user_id: userId }),
  getUploadDetails: () => call('get_upload_details', undefined),
  signIn: () => call('sign_in', undefined),
  signOut: () => call('sign_out', undefined),
  getMe: () => call('get_me', undefined),
  listAudioDevices: () => call('list_audio_devices', undefined),
  listEncoders: () => call('list_encoders', undefined),
  getAppInfo: () => call('get_app_info', undefined),
  openFolder: (kind: FolderKind) => call('open_folder', { kind }),
  getRecorderHealth: () => call('get_recorder_health', undefined),
  setClipThumbnail: (thumbnail: ClipThumbnail) => call('set_clip_thumbnail', { thumbnail }),
  exportAccountData: () => call('export_account_data', undefined),
  deleteAccount: () => call('delete_account', undefined),
  getFirstRun: () => call('get_first_run', undefined),
  completeFirstRun: () => call('complete_first_run', undefined),
};

export function listen<E extends EventName>(
  event: E,
  handler: (payload: EventMap[E]) => void,
): Promise<Unlisten> {
  return getTransport().listen(event, handler);
}

export function assetUrl(path: string): string {
  return getTransport().assetUrl(path);
}
