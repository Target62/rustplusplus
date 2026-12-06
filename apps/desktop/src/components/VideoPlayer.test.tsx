import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { VideoPlayer } from './VideoPlayer';

function setup() {
  const user = userEvent.setup();
  render(
    <VideoPlayer
      src="asset://clip.mp4"
      durationHint={24}
      fps={60}
      markers={[{ at: 10, label: 'Team wipe' }]}
      label="Team wipe on the oil rig"
    />,
  );
  const region = screen.getByRole('region', { name: 'Video player: Team wipe on the oil rig' });
  const seek = screen.getByRole('slider', { name: 'Seek' });
  const video = region.querySelector('video');
  if (!video) throw new Error('video element missing');
  return { user, region, seek, video };
}

describe('VideoPlayer', () => {
  it('toggles play and pause from the button and the keyboard', async () => {
    const { user, region, video } = setup();
    await user.click(screen.getByRole('button', { name: 'Play' }));
    expect(video.paused).toBe(false);
    expect(screen.getByRole('button', { name: 'Pause' })).toBeInTheDocument();

    fireEvent.keyDown(region, { key: ' ' });
    expect(video.paused).toBe(true);
    expect(screen.getByRole('button', { name: 'Play' })).toBeInTheDocument();

    fireEvent.keyDown(region, { key: 'k' });
    expect(video.paused).toBe(false);
  });

  it('seeks with arrows, Home/End and clamps to the clip length', () => {
    const { region, seek } = setup();
    fireEvent.keyDown(region, { key: 'ArrowRight' });
    expect(seek).toHaveAttribute('aria-valuenow', '5');
    fireEvent.keyDown(region, { key: 'End' });
    expect(seek).toHaveAttribute('aria-valuenow', '24');
    fireEvent.keyDown(region, { key: 'ArrowRight' });
    expect(seek).toHaveAttribute('aria-valuenow', '24');
    fireEvent.keyDown(region, { key: 'Home' });
    fireEvent.keyDown(region, { key: 'ArrowLeft' });
    expect(seek).toHaveAttribute('aria-valuenow', '0');
  });

  it('jumps to the highlight peak with a 3 s lead-in', async () => {
    const { user, region, seek } = setup();
    await user.click(screen.getByRole('button', { name: /Jump to Team wipe/ }));
    expect(seek).toHaveAttribute('aria-valuenow', '7');
    fireEvent.keyDown(region, { key: 'End' });
    fireEvent.keyDown(region, { key: 'p' });
    expect(seek).toHaveAttribute('aria-valuenow', '7');
  });

  it('steps single frames and pauses playback', async () => {
    const { user, region, seek, video } = setup();
    await user.click(screen.getByRole('button', { name: 'Play' }));
    fireEvent.keyDown(region, { key: 'End' });
    fireEvent.keyDown(region, { key: ',' });
    expect(video.paused).toBe(true);
    // 60 fps → one frame back from 24 s; aria-valuenow is rounded, the visible clock is not.
    expect(seek.getAttribute('aria-valuetext')).toMatch(/^0:23\.9/);
  });

  it('changes playback speed and volume', async () => {
    const { user, video } = setup();
    await user.selectOptions(screen.getByRole('combobox', { name: 'Playback speed' }), '0.5');
    expect(video.playbackRate).toBe(0.5);
    fireEvent.change(screen.getByRole('slider', { name: 'Volume' }), { target: { value: '0.25' } });
    expect(video.volume).toBe(0.25);
    await user.click(screen.getByRole('button', { name: 'Mute' }));
    expect(video.muted).toBe(true);
  });

  it('shows an honest error when the file cannot be played', () => {
    const { video } = setup();
    fireEvent.error(video);
    expect(screen.getByRole('alert')).toHaveTextContent("This clip can't be played");
  });
});
