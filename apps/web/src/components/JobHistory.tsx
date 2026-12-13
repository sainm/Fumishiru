import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useT, type MessageKey } from "../i18n";
import {
  cancelJob, importLines, projectJobs, retryJob, type HistoryEntry, type ImportLine,
} from "../lib/api";
import { formatDate } from "../lib/format";
import { useAsyncAction } from "../lib/useAsyncAction";
import { ErrorNotice, StatusBadge } from "./ui";
import { CoverageNote, coverageOf } from "./Coverage";

const kindLabels: Record<string, MessageKey> = {
  BULK_IMPORT: "ux.batch", DOCUMENT_PARSE: "phase.PARSE",
  INDEX_BUILD: "nav.indexes", GRAPH_REBUILD: "nav.graph",
};

function Edition({ item, projectId }: { item: ImportLine | HistoryEntry; projectId: string }) {
  const { t } = useT();
  const title = "document_title" in item && item.document_title || t("document.title");
  if (!item.document_id || !item.revision_id) return null;
  return <Link to={"/projects/" + projectId + "/documents/" + item.document_id + "?revision=" + item.revision_id}>
    {title} · {item.revision_id.slice(0, 8)}
  </Link>;
}

function Lines({ id, projectId }: { id: string; projectId: string }) {
  const { t } = useT();
  const [lines, setLines] = useState<ImportLine[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const { run, loading, error } = useAsyncAction();
  const fetchLines = useCallback((after: number) => run(async (current) => {
    const result = await importLines(id, after);
    if (!current()) return;
    setLines((rows) => after ? [...rows, ...result.items] : result.items);
    setNext(result.next_after ?? null);
  }), [id, run]);
  useEffect(() => { void fetchLines(0); }, [fetchLines]);

  return <div className="stack-sm">
    <p>{t("ux.batchHint")}</p>
    <button className="btn btn-sm" disabled={loading} onClick={() => void fetchLines(0)}>{t("ux.refresh")}</button>
    {error ? <ErrorNotice error={error} /> : null}
    {!loading && !error && !lines.length && <span>{t("ux.noLines")}</span>}
    {lines.map((line) => <div className="row row-wrap" key={line.line}>
      <strong>#{line.line}</strong>
      <span>{t("ux.registration")}: {line.status === "QUEUED" ? t("ux.accepted")
        : line.status === "SKIPPED" ? t("ux.skipped") : line.status}</span>
      {line.child_status && <><span>{t("documents.colStatus")}</span><StatusBadge status={line.child_status} /></>}
      <Edition item={line} projectId={projectId} />
      {line.error && <span>{line.error.message || line.error.code}</span>}
      {line.retry_job_id && <span>{t("ux.retried")} · {line.retry_job_id.slice(0, 8)}</span>}
    </div>)}
    {next != null && <button className="btn btn-sm" disabled={loading}
      onClick={() => void fetchLines(next)}>{t("documents.more")}</button>}
  </div>;
}

export function JobHistory({ projectId, refresh, onChanged }: {
  projectId: string; refresh: number; onChanged: () => void;
}) {
  const { t, lang } = useT();
  const [rows, setRows] = useState<HistoryEntry[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [cursors, setCursors] = useState<string[]>([]);
  const [expanded, setExpanded] = useState("");
  const [open, setOpen] = useState(false);
  const [notice, setNotice] = useState("");
  const { run, loading, error } = useAsyncAction();
  const action = useAsyncAction();
  const cursor = cursors.at(-1);
  const pending = useRef(new Set<string>());
  const handleCompletion = useRef(onChanged);
  handleCompletion.current = onChanged;
  const load = useCallback(() => run(async (current) => {
    const result = await projectJobs(projectId, cursor);
    if (!current()) return;
    const running = new Set(result.items.filter((item) =>
      ["PENDING", "RUNNING", "QUEUED"].includes(item.status)).map((item) => item.job_id));
    if (result.items.some((item) => pending.current.has(item.job_id) && !running.has(item.job_id))) {
      handleCompletion.current();
    }
    pending.current = running;
    setRows(result.items);
    setNext(result.next_cursor ?? null);
  }), [projectId, cursor, run]);

  useEffect(() => { void load(); }, [load, refresh]);
  const active = rows.some((item) => ["PENDING", "RUNNING", "QUEUED"].includes(item.status));
  const review = rows.filter((item) => item.status === "FAILED" || item.status === "SUCCEEDED_WITH_ERRORS"
    || item.status === "TIMEOUT" || coverageOf(item)?.needs_review).length;
  useEffect(() => {
    if (!active || loading || error || action.loading) return;
    const timeout = window.setTimeout(() => void load(), 4000);
    return () => window.clearTimeout(timeout);
  }, [active, load, loading, error, action.loading, rows]);

  function act(item: HistoryEntry, retry: boolean) {
    setNotice("");
    void action.run(async () => {
      const result = await (retry ? retryJob(item.job_id) : cancelJob(item.job_id));
      setNotice(t(retry ? "ux.retried" : "ux.cancelRequested") + " · " + result.job_id.slice(0, 8));
      if (cursor) { setRows([]); setCursors([]); } else await load();
      onChanged();
    });
  }

  return <section className="panel section-gap task-log">
    <div className="panel-head">
      <button className="btn btn-sm" aria-expanded={open} onClick={() => setOpen(!open)}>
        {t("ux.history")} {open ? "−" : "+"}
      </button>
      {active && <span role="status">{t("status.RUNNING")}</span>}
      {review > 0 && <span className="badge badge-warn">{t("ux.review")} · {review}</span>}
      <button className="btn btn-sm" disabled={loading || action.loading} onClick={() => void load()}>{t("ux.refresh")}</button>
    </div>
    {error ? <ErrorNotice error={error} onRetry={() => void load()} /> : null}
    {open && <div className="panel-body stack">
      {action.error ? <ErrorNotice error={action.error} /> : null}
      {notice && <div role="status">{notice}</div>}
      {!loading && !error && !rows.length && <span>{t("ux.noJobs")}</span>}
      {rows.map((item) => <article className="stack-sm" key={item.job_id}>
        <div className="row row-wrap">
          <span className="muted">{formatDate(item.created_at, lang)}</span>
          <strong>{Object.hasOwn(kindLabels, item.kind) ? t(kindLabels[item.kind]) : item.kind}</strong>
          <Edition item={item} projectId={projectId} />
          <StatusBadge status={item.status} />
          {item.progress.files_total > 0 && <span>{item.progress.files_done} / {item.progress.files_total}</span>}
          <small className="num faint">{item.job_id.slice(0, 8)}</small>
          {item.can_retry && <button className="btn btn-sm" disabled={action.loading}
            onClick={() => act(item, true)}>{t("ux.retryParse")}</button>}
          {item.can_cancel && <button className="btn btn-sm" disabled={action.loading}
            onClick={() => act(item, false)}>{t("ux.stop")}</button>}
          {item.retry_job_id && <span>{t("ux.retried")} · {item.retry_job_id.slice(0, 8)}</span>}
          {item.kind === "BULK_IMPORT" && <button className="btn btn-sm" aria-expanded={expanded === item.job_id}
            onClick={() => setExpanded(expanded === item.job_id ? "" : item.job_id)}>{t("ux.lines")}</button>}
        </div>
        {item.errors.map((issue, i) => <div key={i}>{issue.message || issue.code}</div>)}
        <CoverageNote job={item} />
        {expanded === item.job_id && <Lines id={item.job_id} projectId={projectId} />}
      </article>)}
      <div className="row row-wrap">
        {cursor && <button className="btn btn-sm" disabled={loading || action.loading}
          onClick={() => { setRows([]); setCursors(cursors.slice(0, -1)); }}>{t("document.prev")}</button>}
        {next && <button className="btn btn-sm" disabled={loading || action.loading}
          onClick={() => { setRows([]); setCursors([...cursors, next]); }}>{t("document.next")}</button>}
      </div>
    </div>}
  </section>;
}
