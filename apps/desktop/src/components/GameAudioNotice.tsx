import { AlertTriangle, Info } from 'lucide-react';
import { gameAudioNotice } from '../lib/gameAudio';
import { statusStore } from '../state/app';
import { useStore } from '../state/store';
import { cx } from './ui';

/**
 * SEC-301: persistent note while the recorder reports that game audio comes from the whole PC
 * (warning) or is not recorded at all (info). Renders nothing otherwise, and nothing while the
 * recorder is offline (its last mode no longer applies).
 */
export function GameAudioNotice({
  settingsLink = false,
  className,
}: {
  /** Add a link to Settings → Audio (not on the audio page itself). */
  settingsLink?: boolean;
  className?: string;
}) {
  const status = useStore(statusStore);
  const mode = status?.recorder_connected ? status.recorder.game_audio_mode : null;
  const notice = gameAudioNotice(mode);
  if (!notice) return null;
  const Icon = notice.tone === 'warn' ? AlertTriangle : Info;
  return (
    <div
      className={cx(
        'inline-note',
        'game-audio-note',
        notice.tone === 'warn' && 'inline-note--warn',
        className,
      )}
      role="status"
      data-tone={notice.tone}
    >
      <Icon size={16} aria-hidden />
      <div>
        <p className="inline-note__title">{notice.title}</p>
        <p>
          {notice.body}
          {settingsLink && (
            <>
              {' '}
              <a href="#/settings/audio">Audio settings</a>
            </>
          )}
        </p>
      </div>
    </div>
  );
}
