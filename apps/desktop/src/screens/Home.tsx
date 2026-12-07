import {
  ArrowRight,
  Cpu,
  FolderOpen,
  Gauge,
  HardDrive,
  MonitorPlay,
  Power,
  PowerOff,
  Radio,
  Sparkles,
  Swords,
} from 'lucide-react';
import { useState } from 'react';
import { ClipCard } from '../components/ClipCard';
import { SaveClipButton } from '../components/Sidebar';
import { FeedList } from '../components/FeedList';
import { GameAudioNotice } from '../components/GameAudioNotice';
import { LiveScore } from '../components/LiveScore';
import {
  Badge,
  Button,
  Card,
  CardHeader,
  EmptyState,
  SegmentMeter,
  Stat,
  StatusDot,
  cx,
} from '../components/ui';
import { api } from '../lib/api';
import type { AppStatus, ClipQuery, RecorderHealth } from '../lib/contracts';
import { formatBytes, formatDuration, resolutionLabel, splitEncoder } from '../lib/format';
import { useClipQuery } from '../state/useClips';
import {
  feedStore,
  recorderHealthStore,
  settingsStore,
  statusStore,
  toastError,
} from '../state/app';
import { useStore } from '../state/store';

const RECENT_QUERY: ClipQuery = {
  search: null,
  favorites_only: false,
  match_only: false,
  min_score: null,
  sort: 'newest',
  limit: 500,
  offset: 0,
};

function heroState(status: AppStatus | null) {
  if (!status) return { key: 'loading', title: 'Connecting…', tone: 'neutral' as const };
  if (!status.recorder_connected)
    return { key: 'offline', title: 'Recorder offline', tone: 'neutral' as const };
  switch (status.recorder.state) {
    case 'buffering':
      return { key: 'buffering', title: 'Recording', tone: 'danger' as const };
    case 'waiting_for_target':
      return { key: 'waiting', title: 'Waiting for Rust', tone: 'warn' as const };
    case 'error':
      return { key: 'error', title: 'Recorder error', tone: 'danger' as const };
    case 'idle':
      return { key: 'idle', title: 'Buffer off', tone: 'neutral' as const };
  }
}

/** Why the recorder is offline, from the supervisor's health report. */
function offlineText(health: RecorderHealth | null): string {
  if (health?.state === 'restarting') {
    const secs = health.restart_in_ms != null ? Math.ceil(health.restart_in_ms / 1000) : null;
    return `The recorder stopped unexpectedly${health.crash_count > 1 ? ` (${health.crash_count} times so far)` : ''} and restarts${secs !== null ? ` in ${secs} s` : ' shortly'}. Nothing is captured until it is back.`;
  }
  if (health?.state === 'starting') return 'Starting the recorder…';
  if (health?.state === 'stopped' && health.last_error) {
    return `The recorder is not running: ${health.last_error}`;
  }
  return 'The csl-recorder process is not running, so nothing is being captured. Recording controls unlock as soon as it connects.';
}

function BufferHero() {
  const status = useStore(statusStore);
  const health = useStore(recorderHealthStore);
  const settings = useStore(settingsStore);
  const [busy, setBusy] = useState(false);
  const state = heroState(status);
  const rec = status?.recorder;
  const connected = Boolean(status?.recorder_connected);
  const capacityMs = (settings?.replay.buffer_seconds ?? 120) * 1000;
  const fill = rec && connected ? rec.buffered_ms / capacityMs : 0;
  const active = connected && (rec?.state === 'buffering' || rec?.state === 'waiting_for_target');
  const encoder = rec?.encoder ? splitEncoder(rec.encoder) : null;

  const toggleBuffer = async () => {
    setBusy(true);
    try {
      if (active) await api.stopBuffer();
      else await api.startBuffer();
    } catch (err) {
      toastError('Replay buffer unavailable', err);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card className={cx('hero', `hero--${state.key}`)} accent aria-labelledby="hero-title">
      <div className="hero__glow" aria-hidden />
      <div className="hero__top">
        <div>
          <p className="eyebrow">Replay buffer</p>
          <h1 className="hero__title display" id="hero-title">
            <StatusDot tone={state.tone} pulse={state.key === 'buffering'} />
            {state.title}
          </h1>
          <p className="hero__lede">
            {state.key === 'offline' && offlineText(health)}
            {state.key === 'buffering' &&
              `Keeping the last ${formatDuration(capacityMs)} in memory. Highlights from your CSL match are clipped automatically.`}
            {state.key === 'waiting' &&
              'Buffer armed. Capture starts as soon as RustClient.exe opens.'}
            {state.key === 'idle' &&
              'The buffer is off. Turn it on before your match so highlights can be saved.'}
            {state.key === 'error' && 'The recorder reported an error and is trying to recover.'}
            {state.key === 'loading' && 'Reading the recorder status…'}
          </p>
          {state.key === 'offline' && health?.state === 'restarting' && (
            <Button
              size="sm"
              variant="ghost"
              icon={FolderOpen}
              className="hero__crash-link"
              title="Crash reports and dumps stay on this PC"
              onClick={() =>
                void api
                  .openFolder('crashes')
                  .catch((e: unknown) => toastError('Could not open folder', e))
              }
            >
              Open crash folder
            </Button>
          )}
        </div>
        <div className="hero__actions">
          <SaveClipButton />
          <Button
            variant="secondary"
            size="lg"
            icon={active ? PowerOff : Power}
            busy={busy}
            disabled={!connected}
            title={connected ? undefined : 'Recorder not running'}
            onClick={toggleBuffer}
            kbd={settings?.hotkeys.toggle_buffer}
          >
            {active ? 'Stop buffer' : 'Start buffer'}
          </Button>
        </div>
      </div>

      <GameAudioNotice settingsLink className="hero__note" />

      <div className="hero__meter">
        <div className="hero__meter-head">
          <span className="eyebrow">Buffered</span>
          <span className="tabular hero__meter-value">
            {connected && rec ? formatDuration(rec.buffered_ms) : '—'}
            <span className="subtle"> / {formatDuration(capacityMs)}</span>
          </span>
        </div>
        <SegmentMeter
          value={fill}
          segments={60}
          tone={state.key === 'buffering' ? 'accent' : 'muted'}
          label="Replay buffer fill"
          valueText={
            connected && rec
              ? `${formatDuration(rec.buffered_ms)} of ${formatDuration(capacityMs)}`
              : 'Recorder offline'
          }
        />
      </div>

      <dl className="hero__stats">
        <Stat
          label="Encoder"
          value={connected && encoder ? encoder.name : '—'}
          sub={connected ? (encoder?.vendor ?? undefined) : 'Detected when the recorder runs'}
        />
        <Stat
          label="Capture"
          value={connected && rec ? resolutionLabel(rec.capture_width, rec.capture_height) : '—'}
          sub={
            connected && rec?.capture_width
              ? `${rec.capture_width}×${rec.capture_height}`
              : undefined
          }
        />
        <Stat
          label="Frame rate"
          value={connected && rec ? `${rec.fps_actual.toFixed(0)} fps` : '—'}
          sub={settings ? `Target ${settings.video.fps} fps` : undefined}
        />
        <Stat
          label="Game"
          value={connected && rec?.target_process ? 'Detected' : 'Not detected'}
          sub={
            rec?.target_process ??
            (settings?.video.capture_target.type === 'game_window'
              ? settings.video.capture_target.exe_name
              : 'Monitor capture')
          }
          tone={connected && rec?.target_process ? 'success' : undefined}
        />
      </dl>
    </Card>
  );
}

const HOME_FEED_ROWS = 3;

function LiveMatchCard() {
  const status = useStore(statusStore);
  const feed = useStore(feedStore);
  const live = status?.live_match ?? null;
  return (
    <Card className="live-card" aria-labelledby="live-title">
      <CardHeader
        id="live-title"
        eyebrow="CSL match"
        title={live ? (live.tournament_name ?? 'Live match') : 'No live match'}
        actions={
          live ? (
            <Badge tone="danger" icon={Radio}>
              Live
            </Badge>
          ) : (
            <Badge tone="neutral">{status?.realtime_connected ? 'Standing by' : 'Offline'}</Badge>
          )
        }
      />
      {live ? (
        <>
          <LiveScore match={live} />
          {feed.length > 0 && (
            <div className="live-card__feed">
              <p className="eyebrow">Latest in this match</p>
              <FeedList entries={feed.slice(0, HOME_FEED_ROWS)} compact />
            </div>
          )}
          <a className="card-link" href="#/tournament">
            Scoreboard &amp; feed <ArrowRight size={14} aria-hidden />
          </a>
        </>
      ) : (
        <EmptyState
          icon={Swords}
          title={status?.signed_in ? 'Waiting for your match' : 'Not connected to CSL'}
          compact
        >
          {status?.signed_in
            ? 'When a CSL server reports a match with you on the clan roster, clans, round and score appear here.'
            : 'Login with Steam so CSL Capture can follow your scrims and matches and auto-clip your highlights.'}
        </EmptyState>
      )}
    </Card>
  );
}

function RecentHighlights() {
  const { data, loading, fetchedAt: now } = useClipQuery(RECENT_QUERY);
  const items = (data?.items ?? []).filter((c) => c.highlight && c.highlight.score > 0).slice(0, 4);
  return (
    <Card className="recent" aria-labelledby="recent-title">
      <CardHeader
        id="recent-title"
        eyebrow="Latest"
        title="Recent highlights"
        actions={
          <a className="card-link" href="#/clips">
            All clips <ArrowRight size={14} aria-hidden />
          </a>
        }
      />
      {items.length > 0 ? (
        <div className="recent__strip">
          {items.map((clip) => (
            <ClipCard
              key={clip.id}
              clip={clip}
              selected={false}
              selectionMode={false}
              onToggleSelect={() => undefined}
              now={now}
              compact
            />
          ))}
        </div>
      ) : (
        !loading && (
          <EmptyState
            icon={Sparkles}
            title="No highlights yet. Go make some."
            compact
            art="operator"
          >
            Play a CSL scrim or match with the replay buffer on. Multi-kills, clutches and team
            wipes reported by the tournament server are saved here automatically, or press your
            save-clip hotkey any time.
          </EmptyState>
        )
      )}
    </Card>
  );
}

function StorageCard() {
  const { data } = useClipQuery(RECENT_QUERY);
  const status = useStore(statusStore);
  const settings = useStore(settingsStore);
  const total = data?.items.reduce((sum, c) => sum + c.size_bytes, 0) ?? 0;
  const count = data?.total ?? 0;
  const uploaded = data?.items.filter((c) => c.upload.type === 'uploaded').length ?? 0;
  const bufferCap = (settings?.replay.max_memory_mb ?? 1024) * 1024 * 1024;
  const bufferUsed = status?.recorder_connected ? status.recorder.buffered_bytes : 0;
  return (
    <Card className="storage" aria-labelledby="storage-title">
      <CardHeader
        id="storage-title"
        eyebrow="Storage"
        title="Library"
        actions={
          <Button
            size="sm"
            variant="ghost"
            icon={FolderOpen}
            onClick={() =>
              api.openFolder('clips').catch((e: unknown) => toastError('Could not open folder', e))
            }
          >
            Open folder
          </Button>
        }
      />
      <dl className="storage__stats">
        <Stat label="Clips" value={count} sub={`${uploaded} uploaded`} />
        <Stat label="On disk" value={formatBytes(total)} sub="Clips folder" />
      </dl>
      <div className="storage__row">
        <div className="storage__row-head">
          <span className="storage__label">
            <HardDrive size={14} aria-hidden /> Buffer memory
          </span>
          <span className="tabular subtle">
            {status?.recorder_connected
              ? `${formatBytes(bufferUsed)} / ${formatBytes(bufferCap, 0)}`
              : `Cap ${formatBytes(bufferCap, 0)}`}
          </span>
        </div>
        <SegmentMeter
          value={bufferUsed / bufferCap}
          segments={32}
          tone="muted"
          label="Replay buffer memory"
        />
      </div>
    </Card>
  );
}

function QuickFacts() {
  const settings = useStore(settingsStore);
  if (!settings) return null;
  const v = settings.video;
  return (
    <ul className="quick-facts" aria-label="Recording profile">
      <li>
        <Gauge size={14} aria-hidden /> {v.fps} fps
      </li>
      <li>
        <MonitorPlay size={14} aria-hidden />{' '}
        {v.resolution.type === 'native' ? 'Native' : `${v.resolution.width}×${v.resolution.height}`}
      </li>
      <li>
        <Cpu size={14} aria-hidden /> {v.codec.toUpperCase()} ·{' '}
        {v.encoder === 'auto' ? 'Auto encoder' : v.encoder}
      </li>
      <li>
        <Sparkles size={14} aria-hidden /> Auto-clip{' '}
        {settings.clips.auto_clip ? `≥ ${settings.clips.min_score}` : 'off'}
      </li>
      <li className="quick-facts__link">
        <a href="#/settings/video">Edit</a>
      </li>
    </ul>
  );
}

export function Home() {
  return (
    <div className="page page--home">
      <div className="page__head">
        <div>
          <h1 className="page__title display">Home</h1>
        </div>
        <QuickFacts />
      </div>
      <div className="home-grid">
        <BufferHero />
        <LiveMatchCard />
        <RecentHighlights />
        <StorageCard />
      </div>
    </div>
  );
}
