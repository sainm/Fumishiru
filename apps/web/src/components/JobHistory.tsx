import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useT, type MessageKey } from "../i18n";
import {
  cancelJob, importLines, projectJobs, retryJob, type HistoryEntry, type ImportLine,
} from "../lib/api";
import { formatDate } from "../lib/format";
import { useAsyncAction } from "../lib/useAsyncAction";
import { ErrorNotice, StatusBadge } from "./ui";
import { CoverageNote, ExtractionNote } from "./Coverage";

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

function processing(item: HistoryEntry) {
  return ["PENDING", "RUNNING", "QUEUED"].includes(item.status) || (item.bulk_counts?.processing ?? 0) > 0;
}

function BatchStatus({ item }: { item: HistoryEntry }) {
  const { t } = useT();
  const counts = item.bulk_counts;
  return <>
    {item.status === "RUNNING" ? <span className="badge badge-run">
      {t(item.progress.phase === "PINNING" ? "ux.pinning" : "ux.registering")}
    </span> : <span>{t("ux.registration")}: <StatusBadge status={item.status} /></span>}
    {item.progress.files_total > 0 && <span>{item.progress.files_done} / {item.progress.files_total}</span>}
    {counts ? <span className="row row-wrap batch-counts">
      <span>{t("ux.parsed")} {counts.parsed}</span>
      <span className={counts.failed ? "badge badge-danger" : ""}>{t("ux.batchFailed")} {counts.failed}</span>
      <span>{t("ux.processing")} {counts.processing}</span>
      <span>{t("ux.skipped")} {counts.skipped}</span>
      {!!counts.unprocessed && <span>{t("ux.unprocessed")} {counts.unprocessed}</span>}
    </span> : <span className="muted">{t("ux.checkLines")}</span>}
  </>;
}

function Lines({ batch, projectId, onChanged }: { batch: HistoryEntry; projectId: string; onChanged: () => void }) {
  const { t } = useT();
  const id = batch.job_id;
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
  useEffect(() => { setLines([]); setNext(null); }, [fetchLines]);
  // Follow every parent refresh, including the final one. There may be no
  // child rows yet when the operator expands a running registration.
  const observed = useRef<{ batch: HistoryEntry; fetchLines: typeof fetchLines } | null>(null);
  useEffect(() => {
    if (loading || action.loading) return;
    // Coalesce ticks on a slow connection instead of invalidating an
    // in-flight page on every poll. Never skip the last parent update.
    if (observed.current?.batch === batch && observed.current.fetchLines === fetchLines) return;
    observed.current = { batch, fetchLines };
    void fetchLines();
  }, [fetchLines, batch, loading, action.loading]);
  const inFlight = lines.some((line) => ["PENDING", "QUEUED", "RUNNING"].includes(line.effective_status ?? line.child_status ?? ""));
  useEffect(() => {
    if (processing(batch) || !inFlight || loading || error || action.loading) return;
    const timer = window.setTimeout(() => void fetchLines(), 4000);
    return () => window.clearTimeout(timer);
  }, [batch, lines, inFlight, loading, error, action.loading, fetchLines]);

  const busy = loading || action.loading;
  return <div className="stack-sm">
    <p>{t("ux.batchHint")}</p>
    <div className="row row-wrap">
      <button className="btn btn-sm" disabled={busy} onClick={() => { void fetchLines(); onChanged(); }}>{t("ux.refresh")}</button>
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

export function JobHistory({ projectId, revisionId, refresh, onChanged }: {
  projectId: string; revisionId: string; refresh: number; onChanged: () => void;
}) {
  const { t, lang } = useT();
  const [rows, setRows] = useState<HistoryEntry[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [cursors, setCursors] = useState<string[]>([]);
  const [expanded, setExpanded] = useState("");
  const [unresolvedOnly, setUnresolvedOnly] = useState(false);
  const [review, setReview] = useState<number>();
  const [open, setOpen] = useState(() => window.location.hash === "#history");
  const [notice, setNotice] = useState("");
  const { run, loading, error } = useAsyncAction();
  const action = useAsyncAction();
  const cursor = cursors.at(-1);
  const pending = useRef(new Set<string>());
  const handleCompletion = useRef(onChanged);
  handleCompletion.current = onChanged;
  const load = useCallback(() => run(async (current) => {
    const result = await projectJobs(projectId, cursor, { revisionId, unresolved: unresolvedOnly });
    if (!current()) return;
    const running = new Set(result.items.filter(processing).map((item) => item.job_id));
    if (result.items.some((item) => pending.current.has(item.job_id) && !running.has(item.job_id))) {
      handleCompletion.current();
    }
    pending.current = running;
    setReview(result.unresolved_count);
    setRows(result.items);
    setNext(result.next_cursor ?? null);
  }), [projectId, revisionId, unresolvedOnly, cursor, run]);

  useEffect(() => { void load(); }, [load, refresh]);
  const active = rows.some(processing);
  useEffect(() => {
    if (!active || loading || error || action.loading) return;
    const timeout = window.setTimeout(() => void load(), 4000);
    return () => window.clearTimeout(timeout);
  }, [active, load, loading, error, action.loading, rows]);

  function filter(only: boolean) {
    setRows([]);
    setExpanded("");
    setNext(null);
    setCursors([]);
    setUnresolvedOnly(only);
  }

  function act(item: HistoryEntry, retry: boolean) {
    setNotice("");
    void action.run(async () => {
      const result = await (retry ? retryJob(item.job_id) : cancelJob(item.job_id));
      setNotice(t(retry ? "ux.retried" : "ux.cancelRequested") + " · " + result.job_id.slice(0, 8));
      if (cursor || unresolvedOnly) filter(false);
      else await load();
      onChanged();
    });
  }

  return <section id="history" className="panel section-gap task-log">
    <div className="panel-head">
      <button className="btn btn-sm" aria-expanded={open} onClick={() => setOpen(!open)}>
        {t("ux.history")} {open ? "−" : "+"}
      </button>
      {active && <span role="status">{t("status.RUNNING")}</span>}
      {!error && review != null && review > 0 && <span className="badge badge-warn">
        {t(revisionId ? "ux.reviewEdition" : "ux.reviewAll")} · {review}
      </span>}
      <button className="btn btn-sm" disabled={loading || action.loading} onClick={() => void load()}>{t("ux.refresh")}</button>
    </div>
    {error ? <ErrorNotice error={error} onRetry={() => void load()} /> : null}
    {open && <div className="panel-body stack">
      <div className="row row-wrap">
        {revisionId && <>
          <span>{t("ux.editionScope")} · {revisionId.slice(0, 8)}</span>
          <Link to={"/projects/" + projectId + "/documents#history"}>{t("ux.allEditions")}</Link>
        </>}
        {(review != null || unresolvedOnly) && <label className="check">
          <input type="checkbox" checked={unresolvedOnly} disabled={loading || action.loading}
            onChange={(event) => filter(event.target.checked)} />
          {t("ux.onlyUnresolved")}
        </label>}
      </div>
      {action.error ? <ErrorNotice error={action.error} /> : null}
      {notice && <div role="status">{notice}</div>}
      {!loading && !error && !rows.length && <span>{t(unresolvedOnly ? "ux.noUnresolved" : "ux.noJobs")}</span>}
      {rows.map((item) => <article className="stack-sm" key={item.job_id}>
        <div className="row row-wrap">
          <span className="muted">{formatDate(item.created_at, lang)}</span>
          <strong>{Object.hasOwn(kindLabels, item.kind) ? t(kindLabels[item.kind]) : item.kind}</strong>
          <Edition item={item} projectId={projectId} />
          {item.kind === "BULK_IMPORT" ? <BatchStatus item={item} /> : <>
            <StatusBadge status={item.status} />
            {item.progress.files_total > 0 && <span>{item.progress.files_done} / {item.progress.files_total}</span>}
          </>}
          {item.unresolved && <span className="badge badge-warn">{t("ux.review")}</span>}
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
        {expanded === item.job_id && <Lines batch={item} projectId={projectId} onChanged={() => { void load(); onChanged(); }} />}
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
