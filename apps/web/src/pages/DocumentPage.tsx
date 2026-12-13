import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router-dom";
import type { MessageKey } from "../i18n";
import { useT } from "../i18n";
import {
  activateDocumentRevision,
  ApiError,
  cancelJob,
  deleteDocument,
  documentRevisionContentUrl,
  getDocument,
  getEvidence,
  getJob,
  listDocumentRevisions,
  parseDocument,
  projectJobs,
  retryJob,
  type HistoryEntry,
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
import { matchesEvidence, originalFilename } from "../lib/evidence";
import { asLocator, canManageDocuments } from "../lib/types";
import { ExtractionNote } from "../components/Coverage";
import { NextAction } from "../components/JobHistory";
import { OfficePreview } from "../components/OfficePreview";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice, JobStrip, Modal, StatusBadge, statusText } from "../components/ui";
const PdfViewer = lazy(() => import("../pdf/PdfViewer").then((module) => ({ default: module.PdfViewer })));

const FAILED = new Set(["FAILED", "TIMEOUT", "CANCELLED"]);
const ACTIVE = new Set(["RUNNING", "PENDING", "QUEUED"]);
const TERMINAL = new Set(["SUCCEEDED", "SUCCEEDED_WITH_ERRORS", "FAILED", "CANCELLED", "TIMEOUT"]);

type Activation = { current: RevisionSummary; pending?: RevisionSummary; target: RevisionSummary };

function editionLabel(revision: RevisionSummary) {
  return [revision.source_revision, revision.id.slice(0, 8)].filter(Boolean).join(" · ");
}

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
  const [activation, setActivation] = useState<Activation | null>(null);
  const [discard, setDiscard] = useState(false);
  const [activationError, setActivationError] = useState<unknown>(null);
  const [activating, setActivating] = useState("");
  const { loading, error, run: runLoad, setError } = useAsyncAction();
  const canWrite = canManageDocuments(membership);
  const [retry, setRetry] = useState<{
    target: RevisionSummary; key: string; acceptedId?: string; retryOf?: string;
  } | null>(null);
  const [recovery, setRecovery] = useState<HistoryEntry[]>([]);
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
  const recent = canWrite && state?.receipt?.revisionId === revisionId && typeof state.receipt.jobId === "string"
    ? state.receipt.jobId as string : null;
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
      // Recovery authority comes from job history, not an interpretation of
      // the parser error. Unavailable/older records must not imply permission.
      const failed = canWrite ? history.items.filter((item) =>
        (item.status === "CURRENT" || item.status === "PENDING") && FAILED.has(item.parse_status)) : [];
      const jobs = await Promise.all(failed.map((item) =>
        projectJobs(membership.project_id, undefined, { revisionId: item.id })
          .then((result) => result.items).catch(() => [])));
      if (isCurrent()) {
        setRecovery(jobs.flat());
        setCitation(source);
        // Detail and history can straddle a publication. Derive both sides
        // of the switch from the same history response, including on polls.
        setDocument({ ...loaded, current_revision: history.items.find((item) => item.status === "CURRENT") ?? null });
        setRevisions(history.items);
      }
    });
  }, [did, evidenceId, revisionId, membership.project_id, runLoad, t, canWrite]);

  useEffect(() => {
    void load();
  }, [load]);

  // A receipt link resumes GET polling, never a second parse. A bookmarked
  // revision without a receipt can still follow its own parse status.
  const [polls, setPolls] = useState(0);
  useEffect(() => { setPolls(0); }, [revisionId, recent]);
  const receiptPending = recent && !parsing && (!job || (job.job_id === recent && !TERMINAL.has(job.status)));
  const tracking = !!revision && !evidenceId && revision.status !== "SUPERSEDED" && (
    receiptPending || ACTIVE.has(revision.parse_status) ||
    (revision.parse_status === "NOT_PARSED" && !recent && (revisionId || revision.status === "PENDING"))
  );
  useEffect(() => {
    if (!tracking || loading || error || parsing || activating || activation || confirmOpen || polls >= 240) return;
    const timer = window.setTimeout(() => {
      setPolls((n) => n + 1);
      if (!receiptPending || !recent) { void load(); return; }
      void runLoad(async (isCurrent) => {
        const next = await getJob(recent);
        if (!isCurrent()) return;
        setJob(next);
        if (TERMINAL.has(next.status)) await load();
      });
    }, polls === 0 ? 700 : 3000);
    return () => window.clearTimeout(timer);
  }, [tracking, loading, error, parsing, activating, activation, confirmOpen, polls, recent, receiptPending, load, runLoad]);

  async function runParse(target: RevisionSummary, key = crypto.randomUUID() as string,
    acceptedId?: string, retryOf?: string) {
    if (parsing || !canWrite || activating) return;
    if (!acceptedId && !retryOf && FAILED.has(target.parse_status)) return;
    const run = ++active.current;
    setParsing(true);
    setParseError(null);
    setRetry(null);
    setJob(null);
    try {
      acceptedId ??= retryOf ? (await retryJob(retryOf)).job_id
        : (await parseDocument(did, target.id, key)).job_id;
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
      if (cause instanceof ApiError && cause.status < 500 && cause.status !== 429) {
        await load();
      } else {
        setRetry({ target, key, acceptedId, retryOf });
      }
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

  function proposeActivation(target: RevisionSummary) {
    if (!document?.current_revision || !canWrite || activating || loading || error) return;
    setActivationError(null);
    setDiscard(false);
    setActivation({
      target, current: document.current_revision,
      pending: revisions.find((item) => item.status === "PENDING"),
    });
  }

  async function activateRevision() {
    if (!activation || !canWrite || activating || parsing) return;
    setActivating(activation.target.id);
    try {
      // Compare the versions actually shown in the dialog. Never silently
      // retry a rejected change against a newly loaded current version.
      await activateDocumentRevision(membership.project_id, did, activation.target.id, {
        expected_current_revision_id: activation.current.id,
        expected_pending_revision_id: activation.pending?.id ?? null,
        pending_policy: activation.pending && discard ? "discard" : "preserve",
      });
      setActivation(null);
      await load();
    } catch (cause) {
      setActivationError(cause);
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

  function parseAction(item: RevisionSummary) {
    if (!canWrite || item.status === "SUPERSEDED") return null;
    const disabled = parsing || !!activating || loading || !!error || (!!receiptPending && revisionId === item.id);
    const previous = retry?.target.id === item.id ? retry : null;
    if (FAILED.has(item.parse_status)) {
      const latest = recovery.find((entry) => entry.kind === "DOCUMENT_PARSE" &&
        entry.document_id === did && entry.revision_id === item.id);
      if (!latest || latest.retry_job_id || !latest.next_action) {
        return <Link to={`/projects/${membership.project_id}/documents?revision_id=${item.id}#history`}>{t("ux.history")}</Link>;
      }
      return <>
        <NextAction code={latest.next_action} projectId={membership.project_id} />
        {latest.can_retry && latest.next_action === "RETRY" && <button className="btn btn-sm"
          disabled={disabled}
          onClick={() => void runParse(item, previous?.key, previous?.acceptedId, latest.job_id)}>
          {t("ux.retryParse")}
        </button>}
      </>;
    }
    return <button className="btn btn-sm"
      disabled={disabled || ACTIVE.has(item.parse_status)}
      onClick={() => void runParse(item, previous?.key, previous?.acceptedId)}>
      {t(item.status === "PENDING" ? "document.retryPending" :
        item.parse_status === "NOT_PARSED" ? "document.parse" : "document.reparse")}
    </button>;
  }

  const management = (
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
            business_domain: document.business_domain, project_id: membership.project_id,
            current_revision_id: document.current_revision?.id,
            pending_revision_id: revisions.find((item) => item.status === "PENDING")?.id,
            pending_source_revision: revisions.find((item) => item.status === "PENDING")?.source_revision } }}>
          {t("upload.append")}
        </Link>
      )}
      {revision && viewingCurrent && parseAction(revision)}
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
  );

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
              {unitLabel} / {revision.chunk_count} {t("documents.colChunks")}
            </p>
          ) : null}
        </div>
        {evidenceId ? (
          <details className="source-actions">
            <summary className="btn">{t("daily.actions")}</summary>
            {management}
          </details>
        ) : management}
      </div>

      {error ? (
        <div className="page-error">
          <ErrorNotice error={error} onRetry={() => void load()} />
        </div>
      ) : null}
      {parseError ? <div className="page-error">
        <ErrorNotice error={parseError} />
        {retry && <button className="btn btn-primary" disabled={parsing || !!activating}
          onClick={() => void runParse(retry.target, retry.key, retry.acceptedId, retry.retryOf)}>
          {t(retry.acceptedId ? "ux.refreshJob" : "ux.retryParse")} · {retry.target.id.slice(0, 8)}
        </button>}
      </div> : null}
      {job ? <JobStrip job={job} /> : null}

      {revision && <div className="edition-summary">
        <div className="row row-wrap">
          <strong>{t("document.revision")} · {editionLabel(revision)}</strong>
          <span className="chip">{t(viewingCurrent ? "daily.current" : revision.status === "PENDING" ? "daily.pending" : "daily.historical")}</span>
          <StatusBadge status={revision.parse_status} />
          {!viewingCurrent && document?.current_revision && <span className="muted">
            {t("daily.current")} · {editionLabel(document.current_revision)}
          </span>}
          {!evidenceId && <button className="btn btn-sm" disabled={loading || parsing || !!activating}
            onClick={() => { setPolls(0); void load(); }}>{t("common.refresh")}</button>}
          {tracking && !error && <span role="status">{t(polls >= 240 ? "upload.waitTimeout" : "daily.follow")}</span>}
        </div>
        <ExtractionNote source={revision} showUnknown={!!revision.parsed_at} />
      </div>}

      <details key={evidenceId} className="panel panel-body revision-history" open={!evidenceId}>
        <summary className="panel-title">{t("document.revisions")} ({revisions.length})</summary>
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
                          download={item.mime_type === "application/pdf" ? undefined : originalFilename(document?.title ?? "", item)}
                          aria-label={t("document.revisionOriginal") + " · " + editionLabel(item)}
                          target="_blank"
                          rel="noreferrer"
                        >
                          {t("document.revisionOriginal")}
                        </a>
                        {item.status === "PENDING" ? parseAction(item) : item.parsed_at ? (
                          <Link
                            className="btn btn-sm"
                            to={`/projects/${membership.project_id}/search?${new URLSearchParams({ revision: item.id, document: did })}`}
                          >
                            {t("document.revisionSearch")}
                          </Link>
                        ) : null}
                        {canWrite && item.status === "SUPERSEDED" && item.parsed_at && (
                          <button
                            className="btn btn-sm"
                            disabled={!!activating || parsing || loading || !!error || !document?.current_revision}
                            onClick={() => proposeActivation(item)}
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
      </details>

      {loading && !document ? (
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
        <div className="split source-layout">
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
                  <a className="btn btn-sm" href={documentRevisionContentUrl(did, revision.id)}
                    download={originalFilename(document.title, revision)}
                    aria-label={t("document.saveOriginal") + " · " + editionLabel(revision)}>
                    {t("document.saveOriginal")}
                  </a>
                </div>
                <Suspense fallback={<div role="status">{t("common.loading")}</div>}>
                  <PdfViewer key={revision.id} documentId={did} revisionId={revision.id} page={page} quote={quote} before={evidence?.context_before} after={evidence?.context_after} />
                </Suspense>
              </>
            ) : (
              <div className="panel panel-body stack">
                {evidence ? <OfficePreview location={locator} text={quote}
                  before={evidence.context_before} after={evidence.context_after} />
                  : <span className="panel-title">{t("document.office")}</span>}
                <p className="muted" style={{ margin: 0 }}>{t("document.officeHint")}</p>
                <a
                  className="btn btn-primary"
                  href={documentRevisionContentUrl(did, revision.id)}
                  download={originalFilename(document.title, revision)}
                  aria-label={t("document.revisionOriginal") + " · " + editionLabel(revision)}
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

      {activation && (
        <Modal title={t("daily.confirm")} locked={!!activating} onClose={() => { if (!activating) setActivation(null); }}>
          <div className="stack">
            <dl className="meta-grid">
              <div><dt>{t("daily.current")}</dt><dd>{editionLabel(activation.current)}</dd></div>
              <div><dt>{t("daily.next")}</dt><dd>{editionLabel(activation.target)}</dd></div>
              <div><dt>{t("daily.pending")}</dt><dd>{activation.pending ? editionLabel(activation.pending) : "—"}</dd></div>
            </dl>
            <p>{t("daily.switch")}</p>
            {activation.pending && <>
              <p>{t("daily.preserve")}</p>
              <label><input type="checkbox" checked={discard} disabled={!!activating || !!activationError}
                onChange={(event) => setDiscard(event.target.checked)} /> {t("daily.discard")}</label>
            </>}
            {activationError ? <>
              {activationError instanceof ApiError && [409, 412].includes(activationError.status)
                ? <p role="alert">{t("daily.changed")}</p> : <ErrorNotice error={activationError} />}
              <button className="btn" onClick={() => { setActivation(null); void load(); }}>{t("common.refresh")}</button>
            </> : <button className={discard ? "btn btn-danger" : "btn btn-primary"} disabled={!!activating}
              onClick={() => void activateRevision()}>{t(discard ? "daily.confirmDiscard" : "document.revisionActivate")}</button>}
          </div>
        </Modal>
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
