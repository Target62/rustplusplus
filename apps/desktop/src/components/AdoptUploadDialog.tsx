import { CloudUpload, UserCheck } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api } from '../lib/api';
import type { ClipMetadata } from '../lib/contracts';
import { bumpLibrary, meStore, pushToast, refreshMe, toastError } from '../state/app';
import { useStore } from '../state/store';
import { Dialog } from './Dialog';
import { Button } from './ui';

/**
 * SEC-315: an upload queued by an older build of CSL Capture has no account on record. It never
 * resumes in one click: the signed-in player first confirms, by name, that it goes to their
 * account. The confirmation carries that account's id, and the core refuses it if someone else
 * is signed in by then (`adopt_upload`).
 */
export function AdoptUploadDialog({
  clip,
  open,
  onClose,
}: {
  clip: ClipMetadata;
  open: boolean;
  onClose: () => void;
}) {
  const { me, loaded } = useStore(meStore);
  const [busy, setBusy] = useState(false);

  // The name must be the account signed in now, not a stale one.
  useEffect(() => {
    if (open) void refreshMe();
  }, [open]);

  const confirm = async () => {
    if (!me) return;
    setBusy(true);
    try {
      await api.adoptUpload(clip.id, me.user_id);
      onClose();
      bumpLibrary();
      pushToast({ level: 'success', title: `Uploading to ${me.display_name}`, body: clip.title });
    } catch (err) {
      toastError('Upload not resumed', err);
    } finally {
      setBusy(false);
    }
  };

  const name = me?.display_name;
  return (
    <Dialog
      open={open}
      title="Confirm the account"
      description={
        name ? (
          <>
            This upload was queued before accounts were tracked. Upload it to{' '}
            <strong className="adopt__name">{name}</strong>?
          </>
        ) : loaded ? (
          'This upload was queued before accounts were tracked. Log in to choose the account it goes to.'
        ) : (
          'This upload was queued before accounts were tracked. Checking which account is signed in…'
        )
      }
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Not now
          </Button>
          <Button
            variant="primary"
            icon={CloudUpload}
            busy={busy}
            disabled={!me}
            onClick={() => void confirm()}
          >
            {name ? `Upload to ${name}` : 'Upload'}
          </Button>
        </>
      }
    >
      <div className="adopt">
        <UserCheck size={18} aria-hidden className="adopt__icon" />
        <div>
          <p className="adopt__clip" title={clip.title}>
            {clip.title}
          </p>
          <p className="subtle">
            Only confirm if this is your clip. If someone else plays on this PC, choose Not now and
            cancel the upload instead; they can upload the clip from their own account.
          </p>
        </div>
      </div>
    </Dialog>
  );
}
