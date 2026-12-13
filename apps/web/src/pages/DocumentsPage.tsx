import { useCallback, useEffect, useRef, useState, type DragEvent, type FormEvent } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import type { MessageKey } from "../i18n";
import { useT } from "../i18n";
import {
  createUploadUrl,
  getJob,
  listDocuments,
  parseDocument,
  putPdf,
  registerDocument,
  registerDocumentRevision,
  ApiError,
} from "../lib/api";
import { useAsyncAction } from "../lib/useAsyncAction";
import { formatDate, formatNumber } from "../lib/format";
import { canManageDocuments, DOC_TYPES } from "../lib/types";
import { DocumentImportDialog, type ImportMetadata, type ImportTarget } from "../components/DocumentImportDialog";
import type { DocumentSummary, JobResponse, Me, Membership } from "../lib/types";
import { BrowserBatch, fileIssue, detectMime } from "../components/BrowserBatch";
import { ExtractionNote } from "../components/Coverage";
import { JobHistory } from "../components/JobHistory";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice, JobStrip, StatusBadge, statusText } from "../components/ui";

const TERMINAL = new Set(["SUCCEEDED", "SUCCEEDED_WITH_ERRORS", "FAILED", "CANCELLED", "TIMEOUT"]);
const emptyFilters = { q: "", docType: "", domain: "", status: "" };
const statuses = ["NOT_PARSED", "PENDING", "RUNNING", "SUCCEEDED", "PARTIAL", "FAILED", "TIMEOUT", "CANCELLED"];

export function DocumentsPage({
  me,
  membership,
  onLoggedOut,
}: {
  me: Me;
  membership: Membership;
  onLoggedOut: () => void;
}) {
  const { t, lang } = useT();
  const navigate = useNavigate();
  const { state, search, hash } = useLocation();
  const jobRevision = new URLSearchParams(search).get("revision_id") ?? "";
  const initial: ImportTarget | undefined = state?.append?.project_id === membership.project_id ? state.append : undefined;
  const [retryUpload, setRetryUpload] = useState<(() => void) | null>(null);
  const [refresh, setRefresh] = useState(0);
  const generation = useRef(0);
  useEffect(() => () => { generation.current++; }, []);
  const fileRef = useRef<HTMLInputElement | null>(null);
  const canWrite = canManageDocuments(membership);
  const [selection, setSelection] = useState<File | null>(null);
  const [batch, setBatch] = useState<File[]>([]);
  const [registered, setRegistered] = useState<{documentId: string; revisionId: string; jobId?: string} | null>(null);
  const [documents, setDocuments] = useState<DocumentSummary[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const [filter, setFilter] = useState(emptyFilters);
  const [appliedFilter, setAppliedFilter] = useState(emptyFilters);
  const filtered = Object.values(appliedFilter).some(Boolean);
  const { loading, error, run: runLoad } = useAsyncAction();
  const [uploadError, setUploadError] = useState<unknown>(null);
  const [uploadStep, setUploadStep] = useState<string | null>(null);
  const [job, setJob] = useState<JobResponse | null>(null);
  const [drag, setDrag] = useState(false);

  const load = useCallback(
    async (append: boolean, nextCursor?: string) => {
      await runLoad(async (isCurrent) => {
        if (!append) { setDocuments([]); setHasMore(false); }
        const response = await listDocuments(membership.project_id, {
          ...appliedFilter,
          cursor: nextCursor,
        });
        if (!isCurrent()) return;
        setDocuments((current) =>
          append ? [...current, ...response.items] : response.items,
        );
        setCursor(response.next_cursor ?? null);
        setHasMore(response.has_more);
      });
    },
    [appliedFilter, membership.project_id, runLoad],
  );

  useEffect(() => {
    void load(false);
  }, [load]);

  useEffect(() => {
    if (error instanceof ApiError && error.status === 401) {
      onLoggedOut();
    }
  }, [error, onLoggedOut]);

  const latestLoad = useRef(load);
  latestLoad.current = load;
  async function watchJob(jobId: string, run: number) {
    for (let attempt = 0; attempt < 240 && generation.current === run; attempt++) {
      const current = await getJob(jobId);
      if (generation.current !== run) return;
      setJob(current);
      if (TERMINAL.has(current.status)) {
        setRefresh((value) => value + 1);
        await latestLoad.current(false);
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, Math.min(3000, 600 * (attempt + 1))));
    }
    if (generation.current === run) throw new Error(t("upload.waitTimeout"));
  }

  function prepare(files: File[]) {
    if (!canWrite || uploadStep || selection || batch.length || !files.length) return;
    setUploadError(null);
    setRetryUpload(null);
    if (files.length > 100 || (initial && files.length > 1)) {
      setUploadError(new Error(t(initial ? "upload.oneFile" : "batch.limit")));
    } else if (files.length > 1) {
      setBatch(files);
    } else {
      const issue = fileIssue(files[0]);
      if (issue) setUploadError(new Error(t(issue)));
      else setSelection(files[0]);
    }
  }

  function ingest(metadata: ImportMetadata, targetId: string) {
    const file = selection;
    if (!file || uploadStep || !canWrite) return;
    const mimeType = detectMime(file);
    if (!mimeType) return;
    setSelection(null);
    setRegistered(null);
    setJob(null);
    const run = ++generation.current;
    let objectKey: string | undefined;
    let documentId = targetId;
    let revisionId: string | undefined;
    let jobId: string | undefined;
    const requestKey = crypto.randomUUID();

    // Each retry reuses the last confirmed step, not a second document or parse.
    const resume = async () => {
      if (run !== generation.current) return;
      setRetryUpload(null);
      setUploadError(null);
      try {
        if (!objectKey) {
          setUploadStep(t("ux.sending"));
          const upload = await createUploadUrl(membership.project_id, {
            filename: file.name, size_bytes: file.size, mime_type: mimeType,
          });
          await putPdf(upload.upload_url, file, mimeType);
          objectKey = upload.object_key;
        }
        if (!revisionId) {
          setUploadStep(t("ux.register"));
          const body = { ...metadata, object_key: objectKey, mime_type: mimeType };
          if (targetId) {
            const registered = await registerDocumentRevision(membership.project_id, targetId, body);
            revisionId = registered.revision.id;
            jobId = registered.job_id ?? undefined;
          } else {
            const registered = await registerDocument(membership.project_id, body);
            documentId = registered.document.id;
            revisionId = registered.document.current_revision?.id;
            jobId = registered.job_id ?? undefined;
          }
          if (!revisionId) throw new Error(t("upload.failed"));
          setRegistered({ documentId, revisionId, jobId });
          if (initial) navigate("/projects/" + membership.project_id + "/documents", { replace: true });
        }
        setUploadStep(t("documents.jobWaiting"));
        // Compatibility with servers predating atomic registration.
        jobId ??= (await parseDocument(documentId, revisionId, requestKey)).job_id;
        if (generation.current !== run) return;
        setRefresh((value) => value + 1);
        setRegistered({ documentId, revisionId, jobId });
        await watchJob(jobId, run);
      } catch (cause) {
        if (generation.current !== run) return;
        setUploadError(cause);
        if (initial && cause instanceof ApiError && cause.code === "CONFLICT_REVISION_SUPERSEDED") {
          navigate("/projects/" + membership.project_id + "/documents", { replace: true });
        }
        if (!(cause instanceof ApiError) || cause.status >= 500 || cause.status === 429) {
          setRetryUpload(() => resume);
        }
        setRefresh((value) => value + 1);
        await latestLoad.current(false);
      } finally {
        if (generation.current === run) setUploadStep(null);
      }
    };
    void resume();
  }

  function onFileChange(event: React.ChangeEvent<HTMLInputElement>) {
    const files = Array.from(event.target.files ?? []);
    event.target.value = "";
    prepare(files);
  }

  function onDrop(event: DragEvent) {
    event.preventDefault();
    setDrag(false);
    prepare(Array.from(event.dataTransfer.files));
  }

  function submitFilter(event: FormEvent) {
    event.preventDefault();
    const next = { ...filter, q: filter.q.trim(), domain: filter.domain.trim() };
    if (JSON.stringify(next) === JSON.stringify(appliedFilter)) void load(false);
    else setAppliedFilter(next);
  }

  function resetFilter() {
    setFilter(emptyFilters);
    setAppliedFilter(emptyFilters);
  }

  return (
    <AppShell me={me} project={membership} active="documents" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("documents.title")}</h1>
          <p className="page-subtitle">{t("documents.subtitle")}</p>
        </div>
        <div className="actions">
          <span className="chip">{t("daily.loaded", { n: documents.length })}</span>
          {canWrite && <>
          <button
            className="btn btn-primary"
            onClick={() => fileRef.current?.click()}
            disabled={uploadStep !== null}
          >
            {uploadStep ? t("documents.uploading") : t("documents.upload")}
          </button>
          <input
            ref={fileRef}
            type="file"
            multiple={!initial}
            accept="application/pdf,.pdf,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,.xlsx,application/vnd.ms-excel.sheet.macroEnabled.12,.xlsm,application/vnd.openxmlformats-officedocument.wordprocessingml.document,.docx,application/vnd.openxmlformats-officedocument.presentationml.presentation,.pptx"
            hidden
            onChange={onFileChange}
          />
          </>}
        </div>
      </div>

      {canWrite && batch.length > 0 && <BrowserBatch projectId={membership.project_id} files={batch}
        documents={documents} onClose={() => setBatch([])}
        onChange={() => { setRefresh((value) => value + 1); void load(false); }} />}
      {selection && (
        <DocumentImportDialog
          file={selection}
          projectId={membership.project_id}
          initial={initial}
          documents={documents}
          onConfirm={ingest}
          onClose={() => setSelection(null)}
        />
      )}
      {canWrite && initial && <div className="page-notice" role="status">
        {t("ux.newVersion", { name: initial.title })}{" "}
        <button className="btn btn-sm" onClick={() => navigate("/projects/" + membership.project_id + "/documents", { replace: true })}>
          {t("ux.clearAppend")}
        </button>
      </div>}
      {canWrite && <div
        className="dropzone dropzone-block"
        data-drag={drag}
        aria-disabled={!!uploadStep}
        onClick={() => !uploadStep && fileRef.current?.click()}
        onDragOver={(event) => {
          event.preventDefault();
          setDrag(true);
        }}
        onDragLeave={() => setDrag(false)}
        onDrop={onDrop}
        role="button"
        tabIndex={uploadStep ? -1 : 0}
        onKeyDown={(event) => {
          if (!uploadStep && (event.key === "Enter" || event.key === " ")) {
            event.preventDefault();
            fileRef.current?.click();
          }
        }}
      >
        <div className="dropzone-title">{t("documents.dropzone")}</div>
        <div className="faint dropzone-hint" role="status">
          {uploadStep
            ? uploadStep
            : t(initial ? "documents.uploadHint" : "batch.hint")}
        </div>
      </div>}
      {registered && (
        <div className="row section-gap">
          <Link to={`/projects/${membership.project_id}/documents/${registered.documentId}?revision=${registered.revisionId}`}
            state={{receipt: registered}}>{t("upload.openRevision")}</Link>
        </div>
      )}

      {uploadError ? (
        <div className="page-error">
          <ErrorNotice error={uploadError} onRetry={retryUpload ?? undefined} />
        </div>
      ) : null}
      {job ? <JobStrip job={job} /> : null}
      {canWrite && <JobHistory key={jobRevision + hash} revisionId={jobRevision}
        projectId={membership.project_id} refresh={refresh}
        onChanged={() => void load(false)} />}
      {error ? (
        <div className="page-error">
          <ErrorNotice error={error} onRetry={() => void load(false)} />
        </div>
      ) : null}

      <div className="panel">
        <div className="panel-head document-filters">
          <span className="panel-title">{t("documents.title")}</span>
          <form className="filters" onSubmit={submitFilter}>
            <input
              className="input"
              aria-label={t("documents.filter")}
              placeholder={t("documents.filter")}
              value={filter.q}
              onChange={(event) => setFilter({ ...filter, q: event.target.value })}
            />
            <select className="select" aria-label={t("document.docType")} value={filter.docType} name="doc_type"
              onChange={(event) => setFilter({ ...filter, docType: event.target.value })}>
              <option value="">{t("daily.allTypes")}</option>
              {DOC_TYPES.map((type) => <option value={type} key={type}>{t(("docType." + type) as MessageKey)}</option>)}
            </select>
            <select className="select" aria-label={t("documents.colStatus")} value={filter.status} name="status"
              onChange={(event) => setFilter({ ...filter, status: event.target.value })}>
              <option value="">{t("daily.allStates")}</option>
              {statuses.map((status) => <option value={status} key={status}>{statusText(status, t)}</option>)}
            </select>
            <input className="input" name="business_domain" type="search"
              aria-label={t("document.domain")} placeholder={t("daily.domainExact")} value={filter.domain}
              onChange={(event) => setFilter({ ...filter, domain: event.target.value })} />
            <button className="btn btn-sm" type="submit">
              {t("search.submit")}
            </button>
            {filtered && documents.length > 0 && <button className="btn btn-sm" type="button"
              onClick={resetFilter}>{t("ux.resetFilter")}</button>}
          </form>
        </div>
        {loading ? (
          <div className="panel-body stack">
            <div className="skeleton skeleton-70" />
            <div className="skeleton skeleton-50" />
            <div className="skeleton skeleton-60" />
          </div>
        ) : error && documents.length === 0 ? null : documents.length === 0 && filtered ? (
          <EmptyState title={t("ux.noMatch")} action={
            <button className="btn" onClick={resetFilter}>{t("ux.resetFilter")}</button>
          } />
        ) : documents.length === 0 ? (
          <EmptyState
            title={t("documents.empty")}
            hint={canWrite ? t("documents.emptyHint") : undefined}
            action={canWrite &&
              <button disabled={!!uploadStep} className="btn btn-primary" onClick={() => fileRef.current?.click()}>
                {t("documents.upload")}
              </button>
            }
          />
        ) : (
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th>{t("documents.colTitle")}</th>
                  <th>{t("documents.colType")}</th>
                  <th className="num">{t("documents.colPages")}</th>
                  <th className="num">{t("documents.colChunks")}</th>
                  <th>{t("documents.colStatus")}</th>
                  <th>{t("documents.colUpdated")}</th>
                </tr>
              </thead>
              <tbody>
                {documents.map((document) => (
                  <tr key={document.id}>
                    <td>
                      <Link
                        className="row-title"
                        to={`/projects/${membership.project_id}/documents/${document.id}`}
                      >
                        {document.title}
                      </Link>
                      {document.business_domain ? (
                        <span className="faint">{document.business_domain}</span>
                      ) : null}
                    </td>
                    <td className="muted">{t(`docType.${document.doc_type}` as MessageKey)}</td>
                    <td className="num">{formatNumber(document.page_count, lang)}</td>
                    <td className="num">{formatNumber(document.chunk_count, lang)}</td>
                    <td>
                      {document.pending_revision_id && <>{t("daily.current")} </>}
                      <StatusBadge status={document.parse_status} />
                      <ExtractionNote source={document} showUnknown={document.parse_status === "SUCCEEDED" || document.chunk_count > 0} />
                      {document.pending_revision_id && <div className="row pending-revision">
                        <Link to={`/projects/${membership.project_id}/documents/${document.id}?revision=${document.pending_revision_id}`}>
                          {t("daily.pending")} · {document.pending_source_revision || document.pending_revision_id.slice(0, 8)}
                        </Link>
                        {document.pending_parse_status && <StatusBadge status={document.pending_parse_status} />}
                      </div>}
                    </td>
                    <td className="muted num">{formatDate(document.updated_at, lang)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {hasMore ? (
          <div className="panel-body panel-footer">
            <button
              className="btn"
              onClick={() => void load(true, cursor ?? undefined)}
              disabled={loading}
            >
              {t("documents.more")}
            </button>
          </div>
        ) : null}
      </div>
      <div className="row back-row">
        <button className="btn btn-sm btn-ghost" onClick={() => navigate("/")}>
          {t("common.back")}
        </button>
      </div>
    </AppShell>
  );
}
