/**
 * First-run privacy step (ADR-0013): voice chat and microphone recording, and uploading
 * voice tracks, are off until the player turns them on. Shown once, before anything is
 * recorded with voice; the choice is saved to settings and the step marked as done.
 */
import { ShieldCheck } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api } from '../lib/api';
import type { AppSettings } from '../lib/contracts';
import { settingsStore, toastError } from '../state/app';
import { useStore } from '../state/store';
import { PARTNER_DESCRIPTOR } from './brand/partner';
import { Dialog } from './Dialog';
import { Button, Toggle } from './ui';

interface Choices {
  voice: boolean;
  microphone: boolean;
  uploadVoice: boolean;
}

function apply(s: AppSettings, c: Choices): AppSettings {
  return {
    ...s,
    audio: {
      ...s.audio,
      voice: { ...s.audio.voice, enabled: c.voice },
      microphone: { ...s.audio.microphone, enabled: c.microphone },
    },
    upload: { ...s.upload, upload_voice_tracks: c.uploadVoice },
  };
}

export function FirstRun() {
  const settings = useStore(settingsStore);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [choices, setChoices] = useState<Choices>({
    voice: false,
    microphone: false,
    uploadVoice: false,
  });

  useEffect(() => {
    let alive = true;
    api.getFirstRun().then(
      (state) => alive && setOpen(!state.privacy_acknowledged),
      // Not available (older core): nothing to show; the defaults are already private.
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, []);

  const finish = async () => {
    if (!settings) return;
    setBusy(true);
    try {
      const saved = await api.saveSettings(apply(settings, choices));
      settingsStore.set(saved);
      await api.completeFirstRun();
      setOpen(false);
    } catch (err) {
      toastError('Could not save your privacy choices', err);
    } finally {
      setBusy(false);
    }
  };

  const set = (patch: Partial<Choices>) => setChoices((c) => ({ ...c, ...patch }));

  return (
    <Dialog
      open={open && settings !== null}
      title="Your voice stays private"
      description="By default, CSL Capture records Rust's game audio only. Choose whether your comms are recorded too. You can change this any time in Settings."
      // Closing keeps the private defaults; the step is shown again on the next launch.
      onClose={() => setOpen(false)}
      brand
      footerNote={PARTNER_DESCRIPTOR}
      footer={
        <Button variant="primary" icon={ShieldCheck} busy={busy} onClick={finish}>
          Save and continue
        </Button>
      }
    >
      <div className="first-run">
        <Toggle
          label="Record voice chat"
          description="Your team comms app (e.g. Discord), on its own track."
          checked={choices.voice}
          onChange={(voice) => set({ voice })}
        />
        <Toggle
          label="Record microphone"
          description="Your own voice, on its own track."
          checked={choices.microphone}
          onChange={(microphone) => set({ microphone })}
        />
        <Toggle
          label="Upload voice tracks"
          description="Off: voice and microphone are removed from clips before they are uploaded. Your local clips keep them."
          checked={choices.uploadVoice}
          onChange={(uploadVoice) => set({ uploadVoice })}
        />
      </div>
    </Dialog>
  );
}
