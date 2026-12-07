import { useCallback } from 'react';
import type { ClipId, UploadDetail, UploadStatus } from '../lib/contracts';
import { describeUpload, type UploadIssue } from '../lib/uploadIssue';
import { uploadDetailStore } from './app';
import { useStore } from './store';

/** The clip's {@link UploadIssue} (failure reason, capacity wait), re-rendered on detail pushes. */
export function useUploadIssue(id: ClipId, status: UploadStatus): UploadIssue | null {
  const select = useCallback(
    (s: Readonly<Record<ClipId, UploadDetail>>): UploadDetail | undefined => s[id],
    [id],
  );
  const detail = useStore(uploadDetailStore, select);
  return describeUpload(status, detail);
}
