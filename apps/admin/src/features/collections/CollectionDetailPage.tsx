import { useEffect, useRef, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import {
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  FileDown,
  FileJson,
  FileSpreadsheet,
  GripVertical,
  Info,
  Link2,
  Pencil,
  Trash2,
  X,
} from 'lucide-react';
import { useApi } from '../../api/ApiContext';
import { useUnsupported } from '../../api/capabilities';
import type { Collection, CollectionDetail } from '../../api/contracts';
import { decodeDownloadUrl } from '../../api/decoders';
import { describeError, describeMutationError, NOT_SUPPORTED_MESSAGE } from '../../api/errors';
import {
  useCollection,
  useDeleteCollection,
  useRemoveFromCollection,
  useReorderCollection,
  useUpdateCollection,
} from '../../api/queries';
import { clipScore, clipTitle, matchLabel } from '../../components/clipParts';
import { Modal } from '../../components/Modal';
import { useToast } from '../../components/Toasts';
import {
  Button,
  EmptyState,
  ErrorState,
  PageHeader,
  ScoreBadge,
  SkeletonRows,
  StatusBadge,
} from '../../components/ui';
import { attachLinks, buildRows, saveFile, slug, toCsv, toJson } from '../../lib/export';
import { formatDuration } from '../../lib/format';
import { moveItem } from '../../lib/reorder';

export function CollectionDetailPage() {
  const { id = '' } = useParams();
  const q = useCollection(id);
  return (
    <div className="page">
      <Link to="/collections" className="back-link">
        <ArrowLeft size={14} aria-hidden /> Collections
      </Link>
      {q.isPending ? (
        <SkeletonRows rows={6} cols={5} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          title="Could not load this collection"
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : (
        <CollectionView detail={q.data} />
      )}
    </div>
  );
}

type ExportKind = { format: 'csv' | 'json'; links: boolean };

function CollectionView({ detail }: { detail: CollectionDetail }) {
  const { collection, items } = detail;
  const api = useApi();
  const toast = useToast();
  const [exporting, setExporting] = useState<{ done: number; total: number } | null>(null);
  const [editing, setEditing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const reorder = useReorderCollection();
  const remove = useRemoveFromCollection();
  const noReorder = useUnsupported('collection_reorder');
  const noRemove = useUnsupported('collection_remove');
  const noEdit = useUnsupported('collection_edit');
  const [dragId, setDragId] = useState<string | null>(null);
  const [overId, setOverId] = useState<string | null>(null);
  const [announce, setAnnounce] = useState('');
  const focusAfter = useRef<string | null>(null);

  // Keep keyboard focus on the moved row's button after the optimistic re-render.
  useEffect(() => {
    if (!focusAfter.current) return;
    document.querySelector<HTMLElement>(`[data-focus-key="${focusAfter.current}"]`)?.focus();
    focusAfter.current = null;
  }, [items]);

  const ids = items.map((i) => i.clip.id);

  function applyOrder(next: string[], movedId: string, focusKey?: string) {
    const moved = items.find((i) => i.clip.id === movedId);
    const pos = next.indexOf(movedId) + 1;
    if (focusKey) focusAfter.current = focusKey;
    reorder.mutate(
      { id: collection.id, clipIds: next },
      {
        onSuccess: () => {
          setAnnounce(
            `Moved ${moved ? clipTitle(moved) : 'clip'} to position ${pos} of ${next.length}`,
          );
        },
        onError: (e) => {
          toast.push('error', describeMutationError(e));
        },
      },
    );
  }

  function moveBy(idx: number, delta: number, dir: 'up' | 'down') {
    const target = idx + delta;
    const id = ids[idx];
    if (id === undefined || target < 0 || target >= ids.length) return;
    applyOrder(moveItem(ids, idx, target), id, `${id}:${dir}`);
  }

  function dropOn(targetId: string) {
    const from = dragId ? ids.indexOf(dragId) : -1;
    const to = ids.indexOf(targetId);
    const moving = dragId;
    setDragId(null);
    setOverId(null);
    if (from < 0 || to < 0 || from === to || !moving) return;
    applyOrder(moveItem(ids, from, to), moving);
  }

  async function run({ format, links }: ExportKind) {
    let rows = buildRows(items);
    try {
      if (links) {
        setExporting({ done: 0, total: rows.length });
        rows = await attachLinks(
          rows,
          (clipId) => api.get(`/v1/admin/clips/${clipId}/download`, decodeDownloadUrl),
          {
            onProgress: (done, total) => {
              setExporting({ done, total });
            },
          },
        );
      }
      const base = `${slug(collection.name)}${links ? '-links' : ''}`;
      if (format === 'csv') saveFile(`${base}.csv`, 'text/csv', toCsv(rows));
      else saveFile(`${base}.json`, 'application/json', toJson(collection, rows));
      toast.push('success', `Exported ${rows.length} clip${rows.length === 1 ? '' : 's'}`);
    } catch (e) {
      toast.push('error', describeError(e));
    } finally {
      setExporting(null);
    }
  }

  const canReorder = !noReorder && items.length > 1;

  return (
    <>
      <PageHeader
        title={collection.name}
        subtitle={collection.description ?? `${collection.item_count} clips, in recap order`}
        actions={
          <div className="btn-row">
            <Button
              icon={<Pencil size={14} aria-hidden />}
              disabled={noEdit}
              onClick={() => {
                setEditing(true);
              }}
            >
              Rename
            </Button>
            <Button
              variant="danger"
              icon={<Trash2 size={14} aria-hidden />}
              disabled={noEdit}
              onClick={() => {
                setDeleting(true);
              }}
            >
              Delete
            </Button>
            <Button
              icon={<FileSpreadsheet size={14} aria-hidden />}
              disabled={items.length === 0}
              onClick={() => {
                void run({ format: 'csv', links: false });
              }}
            >
              CSV
            </Button>
            <Button
              icon={<FileJson size={14} aria-hidden />}
              disabled={items.length === 0}
              onClick={() => {
                void run({ format: 'json', links: false });
              }}
            >
              JSON
            </Button>
            <Button
              variant="primary"
              icon={<Link2 size={14} aria-hidden />}
              disabled={items.length === 0}
              onClick={() => {
                void run({ format: 'csv', links: true });
              }}
              title="Generates fresh presigned download links (valid ~10 minutes)"
            >
              CSV + links
            </Button>
            <Button
              icon={<FileDown size={14} aria-hidden />}
              disabled={items.length === 0}
              onClick={() => {
                void run({ format: 'json', links: true });
              }}
              title="Generates fresh presigned download links (valid ~10 minutes)"
            >
              JSON + links
            </Button>
          </div>
        }
      />
      {noReorder || noRemove || noEdit ? (
        <p className="notice" role="note">
          <Info size={14} aria-hidden /> {NOT_SUPPORTED_MESSAGE}
        </p>
      ) : null}
      {items.length === 0 ? (
        <EmptyState
          title="This collection is empty"
          hint="Open a clip and use “Add to collection”."
          action={
            <Link className="btn btn-primary btn-md" to="/">
              Browse highlights
            </Link>
          }
        />
      ) : (
        <div className="table-wrap">
          {canReorder ? (
            <p className="table-hint muted small">
              Drag the handle to reorder, or use the arrow buttons (keyboard friendly).
            </p>
          ) : null}
          <table className="data-table" aria-busy={reorder.isPending || remove.isPending}>
            <caption className="sr-only">Clips in {collection.name}, in order</caption>
            <thead>
              <tr>
                <th scope="col" className="num">
                  #
                </th>
                <th scope="col" className="col-order">
                  <span className="sr-only">Order</span>
                </th>
                <th scope="col" className="col-score">
                  Score
                </th>
                <th scope="col">Clip</th>
                <th scope="col">Match</th>
                <th scope="col">Length</th>
                <th scope="col">Status</th>
                <th scope="col" className="col-actions">
                  <span className="sr-only">Remove</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {items.map((i, idx) => {
                const m = matchLabel(i);
                const id = i.clip.id;
                const t = clipTitle(i);
                const cls = [
                  dragId === id ? 'dragging' : '',
                  overId === id && dragId !== id ? 'drop-target' : '',
                ]
                  .filter(Boolean)
                  .join(' ');
                return (
                  <tr
                    key={id}
                    className={cls || undefined}
                    data-clip-id={id}
                    onDragOver={
                      canReorder
                        ? (e) => {
                            if (!dragId) return;
                            e.preventDefault();
                            e.dataTransfer.dropEffect = 'move';
                            if (overId !== id) setOverId(id);
                          }
                        : undefined
                    }
                    onDrop={
                      canReorder
                        ? (e) => {
                            e.preventDefault();
                            dropOn(id);
                          }
                        : undefined
                    }
                  >
                    <td className="num">{idx + 1}</td>
                    <td className="col-order">
                      <span className="order-ctl">
                        <button
                          type="button"
                          className="icon-btn drag-handle"
                          aria-label={`Drag to reorder ${t}`}
                          draggable={canReorder}
                          disabled={!canReorder}
                          title="Drag to reorder"
                          onDragStart={(e) => {
                            e.dataTransfer.effectAllowed = 'move';
                            e.dataTransfer.setData('text/plain', id);
                            setDragId(id);
                          }}
                          onDragEnd={() => {
                            setDragId(null);
                            setOverId(null);
                          }}
                        >
                          <GripVertical size={15} aria-hidden />
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          data-focus-key={`${id}:up`}
                          aria-label={`Move ${t} up`}
                          title="Move up"
                          disabled={!canReorder || idx === 0 || reorder.isPending}
                          onClick={() => {
                            moveBy(idx, -1, 'up');
                          }}
                        >
                          <ArrowUp size={14} aria-hidden />
                        </button>
                        <button
                          type="button"
                          className="icon-btn"
                          data-focus-key={`${id}:down`}
                          aria-label={`Move ${t} down`}
                          title="Move down"
                          disabled={!canReorder || idx === items.length - 1 || reorder.isPending}
                          onClick={() => {
                            moveBy(idx, 1, 'down');
                          }}
                        >
                          <ArrowDown size={14} aria-hidden />
                        </button>
                      </span>
                    </td>
                    <td className="col-score">
                      <ScoreBadge score={clipScore(i.clip)} />
                    </td>
                    <td className="col-clip">
                      <Link to={`/clips/${id}`} className="clip-link">
                        {t}
                      </Link>
                      <span className="sub">{i.owner_display_name}</span>
                    </td>
                    <td>
                      <span className="cell-main">{m.teams}</span>
                      <span className="sub">{i.tournament_name ?? '—'}</span>
                    </td>
                    <td>{formatDuration(i.clip.duration_ms)}</td>
                    <td>
                      <StatusBadge status={i.review_status} />
                    </td>
                    <td className="col-actions">
                      <button
                        type="button"
                        className="icon-btn bad"
                        aria-label={`Remove ${t} from collection`}
                        title="Remove from collection"
                        disabled={noRemove || remove.isPending}
                        onClick={() => {
                          remove.mutate(
                            { id: collection.id, clipId: id },
                            {
                              onSuccess: () => {
                                toast.push('success', `Removed “${t}”`);
                              },
                              onError: (e) => {
                                toast.push('error', describeMutationError(e));
                              },
                            },
                          );
                        }}
                      >
                        <X size={15} aria-hidden />
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      <p className="sr-only" role="status" aria-live="polite">
        {announce}
      </p>
      {editing ? (
        <EditDialog
          collection={collection}
          onClose={() => {
            setEditing(false);
          }}
        />
      ) : null}
      {deleting ? (
        <DeleteDialog
          collection={collection}
          onClose={() => {
            setDeleting(false);
          }}
        />
      ) : null}
      {exporting ? (
        <Modal title="Preparing export" onClose={() => undefined} dismissible={false}>
          <p>
            Generating download links… {exporting.done} / {exporting.total}
          </p>
          <progress max={exporting.total} value={exporting.done} aria-label="Export progress" />
        </Modal>
      ) : null}
    </>
  );
}

function EditDialog({ collection, onClose }: { collection: Collection; onClose: () => void }) {
  const update = useUpdateCollection();
  const toast = useToast();
  const [name, setName] = useState(collection.name);
  const [description, setDescription] = useState(collection.description ?? '');
  const changed =
    name.trim() !== collection.name || description.trim() !== (collection.description ?? '');
  return (
    <Modal title="Edit collection" onClose={onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          update.mutate(
            {
              id: collection.id,
              name: name.trim(),
              description: description.trim() || null,
            },
            {
              onSuccess: () => {
                toast.push('success', 'Collection updated');
                onClose();
              },
            },
          );
        }}
      >
        <label htmlFor="edit-col-name">Name</label>
        <input
          id="edit-col-name"
          data-autofocus
          required
          maxLength={120}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <label htmlFor="edit-col-desc">Description (optional)</label>
        <textarea
          id="edit-col-desc"
          rows={3}
          maxLength={500}
          value={description}
          onChange={(e) => {
            setDescription(e.target.value);
          }}
        />
        {update.isError ? (
          <p className="field-error" role="alert">
            {describeMutationError(update.error)}
          </p>
        ) : null}
        <div className="btn-row end">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            loading={update.isPending}
            disabled={!name.trim() || !changed}
          >
            Save
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function DeleteDialog({ collection, onClose }: { collection: Collection; onClose: () => void }) {
  const del = useDeleteCollection();
  const toast = useToast();
  const navigate = useNavigate();
  return (
    <Modal title="Delete collection?" onClose={onClose}>
      <p>
        “{collection.name}” will be deleted. The {collection.item_count} clip
        {collection.item_count === 1 ? '' : 's'} in it are not deleted.
      </p>
      {del.isError ? (
        <p className="field-error" role="alert">
          {describeMutationError(del.error)}
        </p>
      ) : null}
      <div className="btn-row end">
        <Button variant="ghost" data-autofocus onClick={onClose}>
          Cancel
        </Button>
        <Button
          variant="danger"
          loading={del.isPending}
          onClick={() => {
            del.mutate(
              { id: collection.id },
              {
                onSuccess: () => {
                  toast.push('success', `Deleted “${collection.name}”`);
                  void navigate('/collections', { replace: true });
                },
              },
            );
          }}
        >
          Delete collection
        </Button>
      </div>
    </Modal>
  );
}
