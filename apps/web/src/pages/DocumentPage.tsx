import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router-dom";
import type { MessageKey } from "../i18n";
import { useT } from "../i18n";
import {
  activateDocumentRevision,
  cancelJob,
  deleteDocument,
  documentRevisionContentUrl,
  getDocument,
  getEvidence,
  getJob,
  listDocumentRevisions,
  parseDocument,
} from "../lib/api";
import { useAsyncAction } from "../lib/useAsyncAction";
import { formatBytes, formatDate } from "../lib/format";
import type {
  DocumentDetail,
  EvidenceResponse,
  JobResponse,
  Me,
  Membership,
  RevisionSummary,
} from "../lib/types";
import { locationLabel, matchesEvidence } from "../lib/evidence";
import { asLocator, canManageDocuments } from "../lib/types";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice, JobStrip, Modal, StatusBadge, statusText } from "../components/ui";
const PdfViewer = lazy(() => import("../pdf/PdfViewer").then((module) => ({ default: module.PdfViewer })));

const TERMINAL = new Set(["SUCCEEDED", "SUCCEEDED_WITH_ERRORS", "FAILED", "CANCELLED", "TIMEOUT"]);

export function DocumentPage({
  me,
  membership,
  onLoggedOut,
}: {
  me: Me;
  membership: Membership;
  onLoggedOut: () => void;
}) {
  const { t, lang } = useT();
  const { did = "" } = useParams();
  const navigate = useNavigate();
  const { state } = useLocation();
  const fromSearch = typeof state?.search === "string" && state.search.startsWith("?");
  function goBack() {
    if (fromSearch) {
      navigate({ pathname: "/projects/" + membership.project_id + "/search", search: state.search },
        { replace: true, state: { focusChunk: state.focusChunk } });
    } else navigate("/projects/" + membership.project_id + "/documents");
  }
  const [searchParams, setSearchParams] = useSearchParams();
  const [loadedDocument, setDocument] = useState<DocumentDetail | null>(null);
  const [loadedRevisions, setRevisions] = useState<RevisionSummary[]>([]);
  const [activating, setActivating] = useState("");
  const { loading, error, run: runLoad, setError } = useAsyncAction();
  const canWrite = canManageDocuments(membership);
  const [retry, setRetry] = useState<{ target: RevisionSummary; key: string; acceptedId?: string } | null>(null);
  const [parseError, setParseError] = useState<unknown>(null);
  const active = useRef(0);
  useEffect(() => () => { active.current++; }, []);
  const [parsing, setParsing] = useState(false);
  const [job, setJob] = useState<JobResponse | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [confirmTitle, setConfirmTitle] = useState("");
  const [deleteError, setDeleteError] = useState<unknown>(null);

  const document = loadedDocument?.id === did ? loadedDocument : null;
  const revisions = document ? loadedRevisions : [];
  const revisionId = searchParams.get("revision") ?? "";
  const revision = revisionId ? revisions.find((item) => item.id === revisionId) : document?.current_revision;
  const viewingCurrent = revision?.id === document?.current_revision?.id;
  const evidenceId = searchParams.get("evidence_id") ?? "";
  const [citation, setCitation] = useState<EvidenceResponse | null>(null);
  const evidence = citation && evidenceId && revisionId &&
    matchesEvidence(citation, evidenceId, did, revisionId) ? citation : null;
  const locator = asLocator(evidence?.locator);
  const quote = evidence?.quote ?? "";
  const requestedPage = evidenceId ? locator.page ?? 1 : Number(searchParams.get("page") ?? "1");
  const pageCount = Math.max(1, revision?.page_count ?? 1);
  const page = Number.isFinite(requestedPage) && requestedPage > 0
    ? Math.min(pageCount, Math.floor(requestedPage))
    : 1;
  const mimeType = revision?.mime_type ?? "";
  const isPdf = mimeType === "application/pdf";
  const unitLabel = isPdf
    ? t("document.pages")
    : mimeType.includes("wordprocessingml")
      ? t("document.sections")
      : mimeType.includes("presentationml")
        ? t("document.slides")
        : t("document.sheets");

  const load = useCallback(async () => {
    await runLoad(async (isCurrent) => {
      const [loaded, history] = await Promise.all([
        getDocument(did),
        listDocumentRevisions(did),
      ]);
      if (loaded.id !== did || loaded.project_id !== membership.project_id) {
        throw new Error(t("document.requestedRevisionMissing"));
      }
      let source = null;
      if (evidenceId) {
        const fixed = history.items.find((item) => item.id === revisionId);
        if (!fixed) throw new Error(t("document.requestedRevisionMissing"));
        source = await getEvidence(evidenceId);
        const position = asLocator(source.locator);
        if (!matchesEvidence(source, evidenceId, did, revisionId) ||
            (source.mime_type && source.mime_type !== fixed.mime_type) ||
            (fixed.mime_type === "application/pdf" &&
              (position.kind !== "pdf" || !position.page || position.page > fixed.page_count))) {
          throw new Error(t("evidence.mismatch"));
        }
      }
      if (isCurrent()) {
        setCitation(source);
        setDocument(loaded);
        setRevisions(history.items);
      }
    });
  }, [did, evidenceId, revisionId, membership.project_id, runLoad, t]);

  useEffect(() => {
    void load();
  }, [load]);

  async function runParse(target = document?.current_revision, key = crypto.randomUUID() as string, acceptedId?: string) {
    if (!target || parsing || !canWrite || activating) return;
    const run = ++active.current;
    setParsing(true);
    setParseError(null);
    setRetry(null);
    setJob(null);
    try {
      acceptedId ??= (await parseDocument(did, target.id, key)).job_id;
      for (let attempt = 0; attempt < 240 && active.current === run; attempt++) {
        const current = await getJob(acceptedId);
        if (active.current !== run) return;
        setJob(current);
        if (TERMINAL.has(current.status)) {
          await load();
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, Math.min(3000, 600 * (attempt + 1))));
      }
      if (active.current === run) throw new Error(t("upload.waitTimeout"));
    } catch (cause) {
      if (active.current !== run) return;
      setParseError(cause);
      setRetry({ target, key, acceptedId });
    } finally {
      if (active.current === run) setParsing(false);
    }
  }

  async function cancelParse() {
    if (!job) return;
    try {
      setJob(await cancelJob(job.job_id));
    } catch (cause) {
      setError(cause);
    }
  }

  async function activateRevision(revisionId: string) {
    setActivating(revisionId);
    try {
      const history = await activateDocumentRevision(
        membership.project_id,
        did,
        revisionId,
      );
      setRevisions(history.items);
      setDocument(await getDocument(did));
    } catch (cause) {
      setError(cause);
    } finally {
      setActivating("");
    }
  }

  async function confirmDelete() {
    if (!document || confirmTitle !== document.title) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await deleteDocument(did);
      navigate(`/projects/${membership.project_id}/documents`, { replace: true });
    } catch (cause) {
      setDeleteError(cause);
    } finally {
      setDeleting(false);
    }
  }

  function movePage(nextPage: number) {
    const clamped = Math.max(1, Math.min(pageCount || 1, nextPage));
    const next = new URLSearchParams(searchParams);
    next.delete("evidence_id");
    next.delete("quote");
    next.set("page", String(clamped));
    setSearchParams(next, { replace: true, state });
  }

  return (
    <AppShell me={me} project={membership} active="documents" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <div className="faint breadcrumb">
            <Link to={`/projects/${membership.project_id}/documents`}>
              {t("nav.documents")}
            </Link>
            {" / "}
            {document?.title}
          </div>
          <h1 className="page-title">{document?.title ?? t("common.loading")}</h1>
          {revision ? (
            <p className="page-subtitle">
              {t(`docType.${document?.doc_type}` as MessageKey)} / {revision.page_count}{" "}
              {t("document.pagesUnit")} / {revision.chunk_count} {t("documents.colChunks")}
            </p>
          ) : null}
        </div>
        <div className="actions">
          {revision?.parsed_at ? (
            <Link
              className="btn"
              to={`/projects/${membership.project_id}/documents/${did}/explorer?revision=${revision.id}`}
            >
              {t("document.explorer")}
            </Link>
          ) : null}
          {canWrite && document && (
            <Link className="btn btn-primary" to={"/projects/" + membership.project_id + "/documents"}
              state={{ append: { id: document.id, title: document.title, doc_type: document.doc_type,
                business_domain: document.business_domain, project_id: membership.project_id } }}>
              {t("upload.append")}
            </Link>
          )}
          {canWrite && revision && viewingCurrent ? (
            <button
              className="btn"
              onClick={() => void runParse(undefined, retry?.target.id === revision?.id ? retry?.key : undefined,
                retry?.target.id === revision?.id ? retry?.acceptedId : undefined)}
              disabled={parsing || !!activating || ["RUNNING", "PENDING", "QUEUED"].includes(revision.parse_status)}
            >
              {revision.parse_status === "NOT_PARSED" ? t("document.parse") : t("document.reparse")}
            </button>
          ) : null}
          {job && !TERMINAL.has(job.status) ? (
            <button className="btn" onClick={() => void cancelParse()}>
              {t("document.cancelParse")}
            </button>
          ) : null}
          {canWrite && (
            <button className="btn btn-danger" disabled={parsing || !!activating} onClick={() => setConfirmOpen(true)}>
              {t("document.delete")}
            </button>
          )}
        </div>
      </div>

      {error ? (
        <div className="page-error">
          <ErrorNotice error={error} onRetry={() => void load()} />
        </div>
      ) : null}
      {parseError && retry ? <div className="page-error">
        <ErrorNotice error={parseError} />
        <button className="btn btn-primary" disabled={parsing || !!activating}
          onClick={() => void runParse(retry.target, retry.key, retry.acceptedId)}>
          {t(retry.acceptedId ? "ux.refreshJob" : "ux.retryParse")} · {retry.target.id.slice(0, 8)}
        </button>
      </div> : null}
      {job ? <JobStrip job={job} /> : null}

      <section className="panel panel-body section-gap stack">
        <h2 className="panel-title">{t("document.revisions")}</h2>
        {revisions.length === 0 ? (
          <p className="muted">{t("document.noRevisions")}</p>
        ) : (
          <div className="table-scroll">
            <table className="data">
              <thead>
                <tr>
                  <th>{t("document.revisionId")}</th>
                  <th>{t("document.revisionSource")}</th>
                  <th>{t("document.revisionStatus")}</th>
                  <th>{t("documents.colChunks")}</th>
                  <th>{t("document.revisionAcquired")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {revisions.map((item) => (
                  <tr key={item.id} className="revision-row">
                    <td className="num">{item.id.slice(0, 8)}</td>
                    <td>{item.source_revision ?? "-"}</td>
                    <td>
                      <span
                        className={
                          item.status === "CURRENT" ? "chip chip-success" : "chip"
                        }
                      >
                        {item.status}
                      </span>
                      <StatusBadge status={item.parse_status} />
                      {!item.parsed_at && item.status === "SUPERSEDED" && (
                        <p className="muted">{t("document.reopenHint")}</p>
                      )}
                    </td>
                    <td className="num">{item.chunk_count}</td>
                    <td className="num">{formatDate(item.acquired_at, lang)}</td>
                    <td>
                      <span className="row row-wrap">
                        <a
                          className="btn btn-sm"
                          href={documentRevisionContentUrl(did, item.id)}
                          target="_blank"
                          rel="noreferrer"
                        >
                          {t("document.revisionOriginal")}
                        </a>
                        {item.status === "PENDING" ? (
                          canWrite && (
                            <button
                              className="btn btn-sm"
                              disabled={!!activating || parsing || ["RUNNING", "PENDING", "QUEUED"].includes(item.parse_status)}
                              onClick={() => void runParse(item, retry?.target.id === item.id ? retry.key : undefined,
                                retry?.target.id === item.id ? retry.acceptedId : undefined)}
                            >
                              {t("document.retryPending")}
                            </button>
                          )
                        ) : item.parsed_at ? (
                          <Link
                            className="btn btn-sm"
                            to={`/projects/${membership.project_id}/search?revision=${item.id}`}
                          >
                            {t("document.revisionSearch")}
                          </Link>
                        ) : null}
                        {canWrite && item.status === "SUPERSEDED" && item.parsed_at && (
                          <button
                            className="btn btn-sm"
                            disabled={!!activating || parsing}
                            onClick={() => void activateRevision(item.id)}
                          >
                            {t("document.revisionActivate")}
                          </button>
                        )}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {loading ? (
        <div className="panel panel-body stack">
          <div className="skeleton skeleton-60" />
          <div className="skeleton skeleton-40" />
        </div>
      ) : evidenceId && !evidence ? null : !document ? (
        <div className="panel"><EmptyState title={t("error.title")} /></div>
      ) : !revision ? (
        <div className="panel">
          <EmptyState title={t(revisionId ? "document.requestedRevisionMissing" : "document.noRevision")} />
        </div>
      ) : (
        <div className="split">
          <aside className="aside-stack">
            <div className="panel">
              <div className="panel-head">
                <span className="panel-title">{t("document.meta")}</span>
                <StatusBadge status={revision.parse_status} />
              </div>
              <div className="panel-body">
                <dl className="meta-grid">
                  <div>
                    <dt>{t("document.docType")}</dt>
                    <dd>{t(`docType.${document.doc_type}` as MessageKey)}</dd>
                  </div>
                  <div>
                    <dt>{t("document.domain")}</dt>
                    <dd>{document.business_domain ?? "—"}</dd>
                  </div>
                  <div>
                    <dt>{t("document.status")}</dt>
                    <dd>{statusText(revision.parse_status, t)}</dd>
                  </div>
                  <div>
                    <dt>{t("document.size")}</dt>
                    <dd className="num">{formatBytes(revision.file_size, lang)}</dd>
                  </div>
                  <div>
                    <dt>{unitLabel}</dt>
                    <dd className="num">{revision.page_count}</dd>
                  </div>
                  <div>
                    <dt>{t("document.chunks")}</dt>
                    <dd className="num">{revision.chunk_count}</dd>
                  </div>
                  <div>
                    <dt>{t("document.acquired")}</dt>
                    <dd className="num">{formatDate(revision.acquired_at, lang)}</dd>
                  </div>
                  <div>
                    <dt>{t("document.revision")}</dt>
                    <dd className="num">{revision.id.slice(0, 8)}</dd>
                  </div>
                </dl>
                <div className="hash-block">
                  <div className="label">{t("document.hash")}</div>
                  <div className="mono faint hash-line">{revision.content_hash}</div>
                </div>
              </div>
            </div>
            <button
              className="btn btn-ghost btn-sm"
              onClick={goBack}
            >
              {t(fromSearch ? "ux.toSearch" : "common.back")}
            </button>
          </aside>

          <section className="viewer-pane">
            {isPdf ? (
              <>
                <div className="viewer-toolbar viewer-toolbar-framed">
                  <button className="btn btn-sm" onClick={() => movePage(page - 1)} disabled={page <= 1}>
                    {t("document.prev")}
                  </button>
                  <span className="chip">
                    {t("document.page")} {page} / {Math.max(pageCount, 1)}
                  </span>
                  <button
                    className="btn btn-sm"
                    onClick={() => movePage(page + 1)}
                    disabled={page >= pageCount}
                  >
                    {t("document.next")}
                  </button>
                  {quote ? <span className="chip chip-accent">{t("search.quote")}</span> : null}
                </div>
                <Suspense fallback={<div role="status">{t("common.loading")}</div>}>
                  <PdfViewer key={revision.id} documentId={did} revisionId={revision.id} page={page} quote={quote} before={evidence?.context_before} after={evidence?.context_after} />
                </Suspense>
              </>
            ) : (
              <div className="panel panel-body stack">
                <span className="panel-title">{t("document.office")}</span>
                <p className="muted" style={{ margin: 0 }}>{t("document.officeHint")}</p>
                {evidence && <strong className="evidence-location">{locationLabel(locator, t)}</strong>}
                {quote ? <blockquote className="quote">{quote}</blockquote> : null}
                <a
                  className="btn btn-primary"
                  href={documentRevisionContentUrl(did, revision.id)}
                  target="_blank"
                  rel="noreferrer"
                >
                  {t("document.revisionOriginal")}
                </a>
              </div>
            )}
          </section>
        </div>
      )}

      {confirmOpen && document ? (
        <Modal title={t("document.deleteTitle")} onClose={() => setConfirmOpen(false)}>
          <p className="muted modal-copy">{t("document.deleteBody")}</p>
          <input
            className="input"
            aria-label={t("document.deletePlaceholder")}
            placeholder={t("document.deletePlaceholder")}
            value={confirmTitle}
            onChange={(event) => setConfirmTitle(event.target.value)}
          />
          {deleteError ? (
            <div className="modal-error">
              <ErrorNotice error={deleteError} />
            </div>
          ) : null}
          <div className="row row-end modal-actions">
            <button className="btn" onClick={() => setConfirmOpen(false)}>
              {t("common.cancel")}
            </button>
            <button
              className="btn btn-danger"
              disabled={confirmTitle !== document.title || deleting}
              onClick={() => void confirmDelete()}
            >
              {t("document.deleteConfirm")}
            </button>
          </div>
        </Modal>
      ) : null}
    </AppShell>
  );
}
