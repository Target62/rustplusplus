import {
  ChevronLeft,
  ChevronRight,
  FileWarning,
  Maximize,
  Minimize,
  Pause,
  Play,
  Volume1,
  Volume2,
  VolumeX,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from 'react';
import { formatClock } from '../lib/format';
import { IconButton, cx } from './ui';

export interface PlayerMarker {
  at: number;
  label: string;
}

export interface VideoPlayerProps {
  src: string;
  /** Duration from metadata, used until the media reports its own. */
  durationHint: number;
  fps: number;
  markers?: PlayerMarker[];
  label: string;
  autoPlay?: boolean;
}

export const SPEEDS = [0.25, 0.5, 1, 1.5, 2] as const;
const SEEK_STEP = 5;

export const PLAYER_SHORTCUTS: readonly [string, string][] = [
  ['Space / K', 'Play / pause'],
  ['← / →', 'Back / forward 5 s'],
  [', / .', 'Previous / next frame'],
  ['P', 'Jump to highlight peak'],
  ['↑ / ↓', 'Volume'],
  ['M', 'Mute'],
  ['[ / ]', 'Slower / faster'],
  ['F', 'Fullscreen'],
];

export function VideoPlayer({
  src,
  durationHint,
  fps,
  markers = [],
  label,
  autoPlay,
}: VideoPlayerProps) {
  const root = useRef<HTMLDivElement>(null);
  const video = useRef<HTMLVideoElement>(null);
  const track = useRef<HTMLDivElement>(null);
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(durationHint);
  const [buffered, setBuffered] = useState(0);
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);
  const [rate, setRate] = useState(1);
  const [fullscreen, setFullscreen] = useState(false);
  const [error, setError] = useState(false);
  const [hover, setHover] = useState<number | null>(null);
  const scrubbing = useRef(false);

  const frame = 1 / Math.max(1, fps);

  // Smooth playhead while playing only (rAF stops when paused → idle costs nothing).
  useEffect(() => {
    if (!playing) return;
    let id = 0;
    const tick = () => {
      const v = video.current;
      if (v && !scrubbing.current) setTime(v.currentTime);
      id = requestAnimationFrame(tick);
    };
    id = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(id);
  }, [playing]);

  useEffect(() => {
    const onFs = () => setFullscreen(document.fullscreenElement === root.current);
    document.addEventListener('fullscreenchange', onFs);
    return () => document.removeEventListener('fullscreenchange', onFs);
  }, []);

  const seek = useCallback(
    (t: number) => {
      const v = video.current;
      const clamped = Math.max(0, Math.min(duration || 0, t));
      if (v) v.currentTime = clamped;
      setTime(clamped);
    },
    [duration],
  );

  const toggle = useCallback(() => {
    const v = video.current;
    if (!v) return;
    if (v.paused || v.ended) void v.play().catch(() => setError(true));
    else v.pause();
  }, []);

  const step = useCallback(
    (dir: 1 | -1) => {
      const v = video.current;
      if (!v) return;
      v.pause();
      seek(v.currentTime + dir * frame);
    },
    [frame, seek],
  );

  const setVol = (v: number) => {
    const el = video.current;
    const clamped = Math.max(0, Math.min(1, v));
    if (el) {
      el.volume = clamped;
      el.muted = clamped === 0;
    }
  };

  const changeRate = (dir: 1 | -1) => {
    const i = SPEEDS.indexOf(rate as (typeof SPEEDS)[number]);
    const next = SPEEDS[Math.max(0, Math.min(SPEEDS.length - 1, (i === -1 ? 2 : i) + dir))] ?? 1;
    if (video.current) video.current.playbackRate = next;
  };

  const toggleFullscreen = () => {
    if (document.fullscreenElement) void document.exitFullscreen();
    else void root.current?.requestFullscreen();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const target = e.target as HTMLElement;
    if (target.tagName === 'INPUT' || target.tagName === 'SELECT') return;
    const v = video.current;
    const handled = (() => {
      switch (e.key) {
        case ' ':
        case 'k':
        case 'K':
          toggle();
          return true;
        case 'ArrowLeft':
        case 'j':
        case 'J':
          seek(time - SEEK_STEP);
          return true;
        case 'ArrowRight':
        case 'l':
        case 'L':
          seek(time + SEEK_STEP);
          return true;
        case ',':
          step(-1);
          return true;
        case '.':
          step(1);
          return true;
        case 'ArrowUp':
          setVol((v?.volume ?? volume) + 0.1);
          return true;
        case 'ArrowDown':
          setVol((v?.volume ?? volume) - 0.1);
          return true;
        case 'm':
        case 'M':
          if (v) v.muted = !v.muted;
          return true;
        case 'f':
        case 'F':
          toggleFullscreen();
          return true;
        case '[':
          changeRate(-1);
          return true;
        case ']':
          changeRate(1);
          return true;
        case 'p':
        case 'P':
          if (markers[0]) seek(Math.max(0, markers[0].at - 3));
          return markers.length > 0;
        case 'Home':
          seek(0);
          return true;
        case 'End':
          seek(duration);
          return true;
        default:
          return false;
      }
    })();
    if (handled) {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  const timeAt = (clientX: number) => {
    const rect = track.current?.getBoundingClientRect();
    if (!rect || rect.width === 0) return 0;
    return ((clientX - rect.left) / rect.width) * duration;
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    scrubbing.current = true;
    e.currentTarget.setPointerCapture(e.pointerId);
    seek(timeAt(e.clientX));
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const t = timeAt(e.clientX);
    setHover(t);
    if (scrubbing.current) seek(t);
  };
  const onPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    scrubbing.current = false;
    e.currentTarget.releasePointerCapture(e.pointerId);
  };

  const pct = duration > 0 ? (time / duration) * 100 : 0;
  const bufPct = duration > 0 ? (buffered / duration) * 100 : 0;
  const VolIcon = muted || volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2;

  return (
    <div
      ref={root}
      className={cx('player', playing && 'is-playing', fullscreen && 'is-fullscreen')}
      onKeyDown={onKeyDown}
      role="region"
      aria-label={`Video player: ${label}`}
      aria-keyshortcuts="Space K J L ArrowLeft ArrowRight Comma Period M F P"
    >
      <div className="player__stage" onClick={toggle} onDoubleClick={toggleFullscreen}>
        <video
          ref={video}
          src={src}
          className="player__video"
          preload="metadata"
          playsInline
          autoPlay={autoPlay}
          onPlay={() => setPlaying(true)}
          onPause={() => {
            setPlaying(false);
            if (video.current) setTime(video.current.currentTime);
          }}
          onEnded={() => setPlaying(false)}
          onSeeked={() => video.current && setTime(video.current.currentTime)}
          onLoadedMetadata={() => {
            const d = video.current?.duration;
            if (d && Number.isFinite(d)) setDuration(d);
            setError(false);
          }}
          onProgress={() => {
            const v = video.current;
            if (v && v.buffered.length > 0) setBuffered(v.buffered.end(v.buffered.length - 1));
          }}
          onVolumeChange={() => {
            const v = video.current;
            if (!v) return;
            setVolume(v.volume);
            setMuted(v.muted);
          }}
          onRateChange={() => video.current && setRate(video.current.playbackRate)}
          onError={() => setError(true)}
        />
        {error ? (
          <div className="player__error" role="alert">
            <FileWarning size={28} aria-hidden />
            <p className="player__error-title">This clip can't be played</p>
            <p className="player__error-body">
              The file may have been moved, deleted or is still being written.
            </p>
          </div>
        ) : (
          !playing && (
            <span className="player__bigplay" aria-hidden>
              <Play size={30} fill="currentColor" />
            </span>
          )
        )}
      </div>

      <div className="player__controls">
        {/* Highlight markers are buttons, so they sit beside the seek slider rather than inside
            it (an ARIA slider cannot contain interactive children). */}
        <div className="scrub-wrap">
          <div
            ref={track}
            className="scrub"
            role="slider"
            tabIndex={0}
            aria-label="Seek"
            aria-valuemin={0}
            aria-valuemax={Math.round(duration)}
            aria-valuenow={Math.round(time)}
            aria-valuetext={`${formatClock(time)} of ${formatClock(duration)}`}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerLeave={() => setHover(null)}
          >
            <div className="scrub__rail">
              <span className="scrub__buffered" style={{ width: `${bufPct}%` }} />
              <span className="scrub__played" style={{ width: `${pct}%` }} />
            </div>
            <span className="scrub__head" style={{ left: `${pct}%` }} aria-hidden />
            {hover !== null && (
              <span
                className="scrub__tip tabular"
                style={{ left: `${(hover / (duration || 1)) * 100}%` }}
                aria-hidden
              >
                {formatClock(hover)}
              </span>
            )}
          </div>
          <div className="scrub__markers">
            {markers.map((m) => (
              <button
                key={`${m.label}-${m.at}`}
                type="button"
                className="scrub__marker"
                style={{ left: `${duration > 0 ? (m.at / duration) * 100 : 0}%` }}
                aria-label={`Jump to ${m.label} at ${formatClock(m.at)}`}
                title={m.label}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={(e) => {
                  e.stopPropagation();
                  seek(Math.max(0, m.at - 3));
                }}
              />
            ))}
          </div>
        </div>

        <div className="player__bar">
          <IconButton
            icon={playing ? Pause : Play}
            label={playing ? 'Pause' : 'Play'}
            onClick={toggle}
          />
          <IconButton
            icon={ChevronLeft}
            label="Previous frame"
            size="sm"
            onClick={() => step(-1)}
          />
          <IconButton icon={ChevronRight} label="Next frame" size="sm" onClick={() => step(1)} />
          <span className="player__time tabular" aria-live="off">
            <span>{formatClock(time)}</span>
            <span className="player__time-sep">/</span>
            <span className="subtle">{formatClock(duration)}</span>
          </span>
          <span className="player__spacer" />
          <label className="player__speed">
            <span className="visually-hidden">Playback speed</span>
            <select
              value={rate}
              onChange={(e) => {
                if (video.current) video.current.playbackRate = Number(e.target.value);
              }}
            >
              {SPEEDS.map((s) => (
                <option key={s} value={s}>
                  {s}×
                </option>
              ))}
            </select>
          </label>
          <div className="player__volume">
            <IconButton
              icon={VolIcon}
              label={muted ? 'Unmute' : 'Mute'}
              onClick={() => {
                if (video.current) video.current.muted = !video.current.muted;
              }}
            />
            <input
              type="range"
              min={0}
              max={1}
              step={0.05}
              value={muted ? 0 : volume}
              aria-label="Volume"
              aria-valuetext={`${Math.round((muted ? 0 : volume) * 100)}%`}
              onChange={(e) => setVol(Number(e.target.value))}
              style={{ '--pct': `${(muted ? 0 : volume) * 100}%` } as React.CSSProperties}
            />
          </div>
          <IconButton
            icon={fullscreen ? Minimize : Maximize}
            label={fullscreen ? 'Exit fullscreen' : 'Fullscreen'}
            onClick={toggleFullscreen}
          />
        </div>
      </div>
    </div>
  );
}
