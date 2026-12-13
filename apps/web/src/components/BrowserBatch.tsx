import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useT, type MessageKey } from "../i18n";
import {
  ApiError, createUploadUrl, getJob, listDocuments, putPdf, registerBatch,
  type BrowserImportItem, type BrowserReceipt,
} from "../lib/api";
import { DOC_TYPES, type DocType, type DocumentSummary, type JobResponse } from "../lib/types";
import { useAsyncAction } from "../lib/useAsyncAction";
import { RevisionGuard, revisionGuard, type ImportTarget } from "./DocumentImportDialog";
import { Modal, ErrorNotice, StatusBadge } from "./ui";
import { CoverageNote } from "./Coverage";

const formats = {
  pdf: "application/pdf",
  xlsx: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  xlsm: "application/vnd.ms-excel.sheet.macroEnabled.12",
  docx: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  pptx: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
};

export function detectMime(file: File) {
  return Object.entries(formats).find(([ext, mime]) =>
    file.type === mime || file.name.toLowerCase().endsWith("." + ext))?.[1];
}

export function fileIssue(file: File): MessageKey | null {
  if (!detectMime(file)) return "upload.unsupported";
  if (!file.size) return "upload.empty";
  if (file.size > 100 * 1024 * 1024) return "upload.tooLarge";
  return null;
}

interface Row {
  id: string;
  file: File;
  title: string;
  docType: DocType | "";
  domain: string;
  source: string;
  target?: ImportTarget;
  replacePending?: boolean;
  reselect?: boolean;
  // Keep exactly the submitted payload on ambiguous network outcomes.
  submitted?: BrowserImportItem;
  receipt?: BrowserReceipt;
  job?: JobResponse;
  error?: unknown;
  pending?: boolean;
}

function newRow(file: File): Row {
  return { file, id: crypto.randomUUID(), title: file.name.replace(/\.[^.]+$/, ""),
    docType: "", domain: "", source: "" };
}

function conflicts(rows: Row[], row: Row): MessageKey | null {
  if (row.receipt) return null;
  if (row.target && rows.some((other) => other.id !== row.id && other.target?.id === row.target?.id)) {
    return "batch.sameTarget";
  }
  if (!row.target && row.title.trim() && rows.some((other) => !other.target && other.id !== row.id &&
      other.title.trim().toLowerCase() === row.title.trim().toLowerCase() &&
      other.domain.trim() === row.domain.trim())) return "batch.sameTitle";
  return null;
}

const terminal = new Set(["SUCCEEDED", "SUCCEEDED_WITH_ERRORS", "FAILED", "TIMEOUT", "CANCELLED"]);
const packetSize = 5;

export function BrowserBatch({ projectId, files, documents, onClose, onChange }: {
  projectId: string; files: File[]; documents: DocumentSummary[];
  onClose: () => void; onChange: () => void;
}) {
  const { t } = useT();
  const [rows, setRows] = useState(() => files.map(newRow));
  const [defaults, setDefaults] = useState<Pick<Row, "docType" | "domain" | "source">>({
    docType: "", domain: "", source: "",
  });
  const [query, setQuery] = useState("");
  const [targets, setTargets] = useState<ImportTarget[]>(documents);
  const [cursor, setCursor] = useState("");
  const [applied, setApplied] = useState<string | null>(null);
  const lookup = useAsyncAction();
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  useEffect(() => {
    if (!busy) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [busy]);

  const ready = rows.filter((row) => !row.receipt);
  const accepted = rows.filter((row) => row.receipt);
  const pending = accepted.filter((row) => !row.job || !terminal.has(row.job.status));
  const editable = (row: Row) => !busy && !row.receipt && !row.submitted;
  const valid = ready.length > 0 && ready.every((row) =>
    !fileIssue(row.file) && !conflicts(rows, row) && !row.reselect && (row.target
      ? row.target.current_revision_id && (!row.target.pending_revision_id || row.replacePending)
      : row.title.trim() && row.docType));

  function findTargets(next?: string) {
    const q = next ? applied ?? "" : query.trim();
    void lookup.run(async (current) => {
      const result = await listDocuments(projectId, { q, cursor: next });
      if (!current()) return;
      setTargets((items) => next ? [...items, ...result.items] : result.items);
      setApplied(q);
      setCursor(result.next_cursor ?? "");
    });
  }

  function update(id: string, patch: Partial<Row>) {
    setRows((all) => all.map((row) => row.id === id ? { ...row, ...patch } : row));
  }

  async function upload(row: Row): Promise<BrowserImportItem | null> {
    update(row.id, { pending: true, error: null });
    if (row.submitted) return row.submitted;
    try {
      const mime_type = detectMime(row.file)!;
      const grant = await createUploadUrl(projectId, {
        filename: row.file.name, mime_type, size_bytes: row.file.size,
      });
      if (!mounted.current) return null;
      await putPdf(grant.upload_url, row.file, mime_type);
      const item: BrowserImportItem = {
        ...revisionGuard(row.target),
        client_id: row.id, object_key: grant.object_key, mime_type,
        title: row.target?.title ?? row.title.trim(), doc_type: row.target?.doc_type ?? row.docType as DocType,
        business_domain: row.target ? row.target.business_domain : (row.domain.trim() || null),
        source_revision: row.source.trim() || null, target_document_id: row.target?.id,
      };
      update(row.id, { submitted: item });
      return item;
    } catch (error) {
      update(row.id, { error, pending: false });
      return null;
    }
  }

  async function submit() {
    if (busy || !valid) return;
    setBusy(true);
    // Validate *all* destinations before sending anything. Two revisions of a
    // document, even across packets, would invalidate the earlier pending one.
    try {
      for (let i = 0; i < ready.length && mounted.current; i += packetSize) {
        const items = (await Promise.all(ready.slice(i, i + packetSize).map(upload)))
          .filter((item): item is BrowserImportItem => item !== null);
        if (!items.length || !mounted.current) continue;
        try {
          const response = await registerBatch(projectId, items);
          for (const item of items) {
            const matches = response.items.filter((result) => result.client_id === item.client_id);
            const result = matches[0];
            if (matches.length !== 1 || (!result.error &&
                (!result.document_id || !result.revision_id || !result.job_id ||
                (item.target_document_id && result.document_id !== item.target_document_id)))) {
              update(item.client_id, { pending: false, error: new Error(t("batch.uncertain")) });
            } else if (result.error) {
              const issue = result.error;
              update(item.client_id, {
                pending: false,
                reselect: issue.code === "CONFLICT_REVISION_SUPERSEDED",
                replacePending: false,
                submitted: issue.status >= 400 && issue.status < 500 && issue.status !== 429 ? undefined : item,
                error: new ApiError(issue.status, issue.code, issue.trace_id, issue.detail ?? undefined),
              });
            } else {
              update(item.client_id, { pending: false, receipt: result, submitted: undefined });
            }
          }
        } catch (error) {
          for (const item of items) update(item.client_id, { error, pending: false });
          if (error instanceof ApiError && [401, 403, 429].includes(error.status)) break;
        }
      }
    } finally {
      if (mounted.current) { setBusy(false); onChange(); }
    }
  }

  async function refresh() {
    if (busy) return;
    setBusy(true);
    try {
      for (let i = 0; i < pending.length && mounted.current; i += packetSize) {
        await Promise.all(pending.slice(i, i + packetSize).map(async (row) => {
          try {
            const job = await getJob(row.receipt!.job_id!);
            update(row.id, { job, error: null });
          } catch (error) { update(row.id, { error }); }
        }));
      }
    } finally {
      if (mounted.current) { setBusy(false); onChange(); }
    }
  }

  function typeOptions() {
    return <>
      <option value="">{t("upload.chooseType")}</option>
      {DOC_TYPES.map((type) => <option key={type} value={type}>{t(("docType." + type) as MessageKey)}</option>)}
    </>;
  }

  return <Modal title={t("batch.review")} onClose={() => { if (!busy) onClose(); }} locked={busy}>
    <div className="browser-batch stack">
      <div className="batch-head stack-sm">
        <div className="row row-wrap">
          <strong role="status">{t("batch.count", { received: accepted.length, all: rows.length })}</strong>
          {ready.length > 0 && <button className="btn btn-primary batch-submit" disabled={!valid || busy || lookup.loading}
            onClick={() => void submit()}>{t("batch.submit", { n: ready.length })}</button>}
          {pending.length > 0 && <button className="btn batch-refresh" disabled={busy}
            onClick={() => void refresh()}>{t("ux.refreshJob")}</button>}
        </div>
        <span className="muted">{t("batch.note")}</span>
      </div>
      {ready.length > 0 && <details open={!accepted.length}>
        <summary>{t("batch.common")}</summary>
        <div className="batch-grid">
          <label className="field">{t("document.docType")}
            <select id="batch-type" className="select" disabled={busy} value={defaults.docType}
              onChange={(e) => setDefaults({...defaults, docType: e.target.value as DocType})}>{typeOptions()}</select>
          </label>
          <label className="field">{t("document.domain")}
            <input className="input" id="batch-domain" disabled={busy} value={defaults.domain}
              onChange={(e) => setDefaults({...defaults, domain: e.target.value})} />
          </label>
          <label className="field">{t("document.revisionSource")}
            <input className="input" id="batch-source" disabled={busy} value={defaults.source}
              onChange={(e) => setDefaults({...defaults, source: e.target.value})} />
          </label>
          <button className="btn batch-apply" disabled={busy}
            onClick={() => setRows(rows.map((row) => editable(row) ? {
              ...row, docType: defaults.docType || row.docType, domain: defaults.domain || row.domain,
              source: defaults.source || row.source,
            } : row))}>{t("batch.apply")}</button>
        </div>
      </details>}
      {ready.length > 0 && <details>
        <summary>{t("ux.findTarget")}</summary>
        <p>{t("upload.revisionHint")}</p>
        <form className="row row-wrap" onSubmit={(e) => { e.preventDefault(); findTargets(); }}>
          <input className="input" aria-label={t("ux.findTarget")} type="search"
            value={query} onChange={(e) => setQuery(e.target.value)} />
          <button className="btn" disabled={busy || lookup.loading}>{t("search.submit")}</button>
          {cursor && <button className="btn" type="button" disabled={busy || lookup.loading}
            onClick={() => findTargets(cursor)}>{t("documents.more")}</button>}
        </form>
        {lookup.error ? <ErrorNotice error={lookup.error} /> : applied !== null && !targets.length && <p>{t("ux.noMatch")}</p>}
      </details>}
      {rows.map((row, index) => {
        const issue = fileIssue(row.file) ?? conflicts(rows, row);
        const choices = row.target && !targets.some((item) => item.id === row.target!.id)
          ? [row.target, ...targets] : targets;
        return <article key={row.id} className="batch-row stack-sm">
          <div className="row row-wrap">
            <strong>#{index + 1} · {row.file.name}</strong>
            {row.pending && <span>{t("documents.uploading")}</span>}
            {editable(row) && <button className="btn btn-sm batch-remove"
              onClick={() => rows.length === 1 ? onClose() : setRows(rows.filter((item) => item.id !== row.id))}>
              {t("batch.remove")}
            </button>}
          </div>
          {issue && <span className="batch-warning" role="alert">{t(issue)}</span>}
          {row.error ? <ErrorNotice error={row.error} /> : null}
          {row.receipt ? <>
            <div className="row row-wrap">
              <span>{t("ux.accepted")} · {row.receipt.job_id?.slice(0, 8)}</span>
              {row.job && <StatusBadge status={row.job.status} />}
              {!busy && <Link to={`/projects/${projectId}/documents/${row.receipt.document_id}?revision=${row.receipt.revision_id}`}
                state={{ receipt: { jobId: row.receipt.job_id, revisionId: row.receipt.revision_id } }}>
                {t("upload.openRevision")} · {row.receipt.revision_id?.slice(0, 8)}
              </Link>}
            </div>
            {row.job && <CoverageNote job={row.job} />}
            {row.job?.errors?.map((err, i) => <span key={i}>{err.message || err.code}</span>)}
          </> : !fileIssue(row.file) && <>
            <div className="batch-grid">
              <label className="field">{t("upload.target")}
                <select className="select batch-target" value={row.reselect ? "stale" : row.target?.id ?? ""} disabled={!editable(row)}
                  onChange={(e) => update(row.id, { target: choices.find((item) => item.id === e.target.value),
                    reselect: false, replacePending: false, error: null })}>
                  {row.reselect && <option disabled value="stale">{t("ux.findTarget")}</option>}
                  <option value="">{t("upload.new")}</option>
                  <optgroup label={t("upload.append")}>
                    {choices.map((target) => <option key={target.id} value={target.id}>
                      {[target.title, target.business_domain, target.id.slice(0, 8)].filter(Boolean).join(" / ")}
                    </option>)}
                  </optgroup>
                </select>
              </label>
              {!row.target && <>
                <label className="field">{t("documents.colTitle")}
                  <input className="input" disabled={!editable(row)} value={row.title} required
                    onChange={(e) => update(row.id, {title: e.target.value})} />
                </label>
                <label className="field">{t("document.docType")}
                  <select className="select" disabled={!editable(row)} value={row.docType} required
                    onChange={(e) => update(row.id, {docType: e.target.value as DocType})}>{typeOptions()}</select>
                </label>
                <label className="field">{t("document.domain")}
                  <input className="input" disabled={!editable(row)} value={row.domain}
                    onChange={(e) => update(row.id, {domain: e.target.value})} />
                </label>
              </>}
              <label className="field">{t("document.revisionSource")}
                <input className="input" disabled={!editable(row)} value={row.source}
                  onChange={(e) => update(row.id, {source: e.target.value})} />
              </label>
            </div>
            {row.target && !row.reselect && <RevisionGuard target={row.target} checked={!!row.replacePending}
              disabled={!editable(row)} onChange={(checked) => update(row.id, { replacePending: checked })} />}
            {row.submitted && !busy && <span className="batch-warning">{t("batch.uncertain")}</span>}
          </>}
        </article>;
      })}
    </div>
  </Modal>;
}
