import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useT, type MessageKey } from "../i18n";
import {
  cancelJob, importLines, projectJobs, retryJob, type HistoryEntry, type ImportLine,
} from "../lib/api";
import { formatDate } from "../lib/format";
import { useAsyncAction } from "../lib/useAsyncAction";
import { ErrorNotice, StatusBadge } from "./ui";
import { CoverageNote, coverageOf, ExtractionNote } from "./Coverage";

const kindLabels: Record<string, MessageKey> = {
  BULK_IMPORT: "ux.batch", DOCUMENT_PARSE: "phase.PARSE",
  INDEX_BUILD: "nav.indexes", GRAPH_REBUILD: "nav.graph",
};

const actions: Record<string, MessageKey> = {
  RETRY: "daily.retry", REPLACE_SOURCE: "daily.replace", SPLIT_SOURCE: "daily.split",
  REINDEX: "daily.reindex", CHECK_SETTINGS: "daily.settings", SUPERSEDED: "daily.obsolete",
};

export function NextAction({ code, projectId }: { code?: string | null; projectId: string }) {
  const { t } = useT();
  if (!code || !Object.hasOwn(actions, code)) return null;
  return <span className="next-action">
    {t(actions[code])} {code === "REINDEX" && <Link to={"/projects/" + projectId + "/indexes"}>{t("nav.indexes")}</Link>}
  </span>;
}

function Edition({ item, projectId }: { item: ImportLine | HistoryEntry; projectId: string }) {
  const { t } = useT();
  const title = "document_title" in item && item.document_title || t("document.title");
  if (!item.document_id || !item.revision_id) return null;
  const jobId = "job_id" in item ? (item.kind === "DOCUMENT_PARSE" && !item.retry_job_id ? item.job_id : null)
    : item.effective_job_id;
  return <Link to={"/projects/" + projectId + "/documents/" + item.document_id + "?revision=" + item.revision_id}
    state={jobId ? {receipt: {jobId, revisionId: item.revision_id}} : undefined}>
    {title} · {item.revision_id.slice(0, 8)}
  </Link>;
}

function Lines({ id, projectId, onChanged }: { id: string; projectId: string; onChanged: () => void }) {
  const { t } = useT();
  const [lines, setLines] = useState<ImportLine[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [pages, setPages] = useState([0]);
  const after = pages.at(-1)!;
  const action = useAsyncAction();
  const { run, loading, error } = useAsyncAction();
  const fetchLines = useCallback(() => run(async (current) => {
    const result = await importLines(id, after);
    if (!current()) return;
    setLines(result.items);
    setNext(result.next_after ?? null);
  }), [id, after, run]);
  useEffect(() => { setLines([]); setNext(null); void fetchLines(); }, [fetchLines]);
  const inFlight = lines.some((line) => ["PENDING", "QUEUED", "RUNNING"].includes(line.effective_status ?? line.child_status ?? ""));
  useEffect(() => {
    if (!inFlight || loading || error || action.loading) return;
    const timer = window.setTimeout(() => void fetchLines(), 4000);
    return () => window.clearTimeout(timer);
  }, [lines, inFlight, loading, error, action.loading, fetchLines]);

  const busy = loading || action.loading;
  return <div className="stack-sm">
    <p>{t("ux.batchHint")}</p>
    <div className="row row-wrap">
      <button className="btn btn-sm" disabled={busy} onClick={() => void fetchLines()}>{t("ux.refresh")}</button>
      {after > 0 && <button className="btn btn-sm" disabled={busy}
        onClick={() => setPages(pages.slice(0, -1))}>{t("document.prev")}</button>}
      {next != null && <button className="btn btn-sm" disabled={busy}
        onClick={() => setPages([...pages, next])}>{t("document.next")}</button>}
    </div>
    {error || action.error ? <ErrorNotice error={error ?? action.error} /> : null}
    {!loading && !error && !lines.length && <span>{t("ux.noLines")}</span>}
    {lines.map((line) => {
      const status = line.effective_status ?? line.child_status;
      const issue = line.effective_job_id ? line.effective_error : line.error;
      return <div className="row row-wrap line-result" key={line.line}>
        <strong>#{line.line}</strong>
        <span>{t("ux.registration")}: {line.status === "QUEUED" ? t("ux.accepted")
          : line.status === "SKIPPED" ? t("ux.skipped") : line.status}</span>
        {status && <><span>{t("documents.colStatus")}</span><StatusBadge status={status} /></>}
        {line.effective_job_id && <span className="num">{line.effective_job_id.slice(0, 8)}</span>}
        {!!line.attempt_count && line.attempt_count > 1 && <span>
          {t("daily.attempts", { n: line.attempt_count })}
        </span>}
        <Edition item={line} projectId={projectId} />
        {issue && <span>{issue.message || issue.code}</span>}
        <NextAction code={line.next_action} projectId={projectId} />
        <ExtractionNote source={line} showUnknown={status === "SUCCEEDED"} />
        {line.can_retry && line.effective_job_id && <button className="btn btn-sm" disabled={busy}
          onClick={() => void action.run(async () => {
            await retryJob(line.effective_job_id!);
            await fetchLines();
            onChanged();
          })}>{t("ux.retryParse")}</button>}
      </div>;
    })}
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
  const [open, setOpen] = useState(() => window.location.hash === "#history");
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

  return <section id="history" className="panel section-gap task-log">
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
        <NextAction code={item.next_action} projectId={projectId} />
        <CoverageNote job={item} />
        {expanded === item.job_id && <Lines id={item.job_id} projectId={projectId} onChanged={() => { void load(); onChanged(); }} />}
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
