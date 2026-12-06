import { useState } from 'react';
import { Link, useParams } from 'react-router-dom';
import { ArrowLeft, FileDown, FileJson, FileSpreadsheet, Link2 } from 'lucide-react';
import { useApi } from '../../api/ApiContext';
import type { CollectionDetail } from '../../api/contracts';
import { decodeDownloadUrl } from '../../api/decoders';
import { describeError } from '../../api/errors';
import { useCollection } from '../../api/queries';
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

  return (
    <>
      <PageHeader
        title={collection.name}
        subtitle={collection.description ?? `${collection.item_count} clips, in recap order`}
        actions={
          <div className="btn-row">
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
          <table className="data-table">
            <caption className="sr-only">Clips in {collection.name}, in order</caption>
            <thead>
              <tr>
                <th scope="col" className="num">
                  #
                </th>
                <th scope="col" className="col-score">
                  Score
                </th>
                <th scope="col">Clip</th>
                <th scope="col">Match</th>
                <th scope="col">Length</th>
                <th scope="col">Status</th>
              </tr>
            </thead>
            <tbody>
              {items.map((i, idx) => {
                const m = matchLabel(i);
                return (
                  <tr key={i.clip.id}>
                    <td className="num">{idx + 1}</td>
                    <td className="col-score">
                      <ScoreBadge score={clipScore(i.clip)} />
                    </td>
                    <td className="col-clip">
                      <Link to={`/clips/${i.clip.id}`} className="clip-link">
                        {clipTitle(i)}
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
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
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
