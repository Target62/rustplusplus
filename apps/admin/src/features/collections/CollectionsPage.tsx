import { useState } from 'react';
import { Link } from 'react-router-dom';
import { FolderKanban, Plus } from 'lucide-react';
import { describeError } from '../../api/errors';
import { useCollections, useCreateCollection } from '../../api/queries';
import { Modal } from '../../components/Modal';
import { useToast } from '../../components/Toasts';
import { Button, EmptyState, ErrorState, PageHeader, SkeletonRows } from '../../components/ui';
import { formatWhen } from '../../lib/format';

export function CollectionsPage() {
  const q = useCollections();
  const [creating, setCreating] = useState(false);
  return (
    <div className="page">
      <PageHeader
        title="Collections"
        subtitle="Tournament recaps: curated, ordered sets of approved clips"
        actions={
          <Button
            variant="primary"
            icon={<Plus size={14} aria-hidden />}
            onClick={() => {
              setCreating(true);
            }}
          >
            New collection
          </Button>
        }
      />
      {q.isPending ? (
        <SkeletonRows rows={5} cols={4} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : q.data.items.length === 0 ? (
        <EmptyState
          icon={<FolderKanban size={26} aria-hidden />}
          title="No collections yet"
          hint="Create a collection, then add clips from the clip view."
          action={
            <Button
              variant="primary"
              onClick={() => {
                setCreating(true);
              }}
            >
              New collection
            </Button>
          }
        />
      ) : (
        <div className="table-wrap">
          <table className="data-table">
            <caption className="sr-only">Collections</caption>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Description</th>
                <th scope="col" className="num">
                  Clips
                </th>
                <th scope="col">Created (UTC)</th>
              </tr>
            </thead>
            <tbody>
              {q.data.items.map((c) => (
                <tr key={c.id}>
                  <td>
                    <Link to={`/collections/${c.id}`} className="clip-link">
                      {c.name}
                    </Link>
                  </td>
                  <td className="muted">{c.description ?? '—'}</td>
                  <td className="num">{c.item_count}</td>
                  <td>{formatWhen(c.created_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {creating ? (
        <CreateDialog
          onClose={() => {
            setCreating(false);
          }}
        />
      ) : null}
    </div>
  );
}

function CreateDialog({ onClose }: { onClose: () => void }) {
  const create = useCreateCollection();
  const toast = useToast();
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  return (
    <Modal title="New collection" onClose={onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          create.mutate(
            { name: name.trim(), description: description.trim() },
            {
              onSuccess: (c) => {
                toast.push('success', `Created “${c.name}”`);
                onClose();
              },
            },
          );
        }}
      >
        <label htmlFor="col-name">Name</label>
        <input
          id="col-name"
          data-autofocus
          required
          maxLength={120}
          value={name}
          placeholder="Week 3 recap"
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <label htmlFor="col-desc">Description (optional)</label>
        <textarea
          id="col-desc"
          rows={3}
          maxLength={500}
          value={description}
          onChange={(e) => {
            setDescription(e.target.value);
          }}
        />
        {create.isError ? (
          <p className="field-error" role="alert">
            {describeError(create.error)}
          </p>
        ) : null}
        <div className="btn-row end">
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            loading={create.isPending}
            disabled={!name.trim()}
          >
            Create
          </Button>
        </div>
      </form>
    </Modal>
  );
}
