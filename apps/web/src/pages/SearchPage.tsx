import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { Link, useLocation, useParams, useSearchParams } from "react-router-dom";
import type { MessageKey } from "../i18n";
import { useT } from "../i18n";
import { getEvidence, retrieve } from "../lib/api";
import { useAsyncAction } from "../lib/useAsyncAction";
import { DOC_TYPES, asLocator, type PdfLocator } from "../lib/types";
import type {
  DocType,
  EvidenceResponse,
  Me,
  Membership,
  RetrievalResponse,
  RetrievedChunk,
} from "../lib/types";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice } from "../components/ui";

import { locationLabel, matchesEvidence } from "../lib/evidence";

const DEGRADED_LABELS: Record<string, MessageKey> = {
  revision_not_found: "search.revisionMissing",
  revision_not_parsed: "search.notParsed",
  index_unavailable: "search.indexUnavailable",
  coverage_partial: "search.partial",
};

type MatchedRow = { range: string; sheet: string; evidence_id: string };
function matchedRows(locator: PdfLocator): MatchedRow[] {
  const matches = (locator as PdfLocator & { matched_rows?: MatchedRow[] }).matched_rows;
  return locator.kind === "xlsx" && Array.isArray(matches)
    ? matches.filter((row) => row.sheet === locator.sheet && row.range && row.evidence_id)
    : [];
}

function sourceHref(projectId: string, result: RetrievedChunk): string {
  const params = new URLSearchParams({ revision: result.revision_id });
  if (result.evidence_id) params.set("evidence_id", result.evidence_id);
  return `/projects/${projectId}/documents/${result.document_id}?${params}`;
}

export function SearchPage({
  me,
  membership,
  onLoggedOut,
}: {
  me: Me;
  membership: Membership;
  onLoggedOut: () => void;
}) {
  const { t } = useT();
  const { pid = "" } = useParams();
  const location = useLocation();
  const [modal, setModal] = useState(() => window.matchMedia("(max-width: 900px)").matches);
  const drawer = useRef<HTMLElement | null>(null);
  useEffect(() => {
    const media = window.matchMedia("(max-width: 900px)");
    const change = () => setModal(media.matches);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, []);
  const [searchParams, setSearchParams] = useSearchParams();
  const initialQuery = searchParams.get("q") ?? "";
  const initialType = (searchParams.get("type") as DocType | null) ?? "";
  const revisionFilter = searchParams.get("revision") ?? "";
  const scopedDocument = revisionFilter ? searchParams.get("document") ?? "" : "";
  const revisionLocation = revisionFilter && scopedDocument
    ? `/projects/${pid}/documents/${encodeURIComponent(scopedDocument)}?${new URLSearchParams({ revision: revisionFilter })}`
    : "";
  const [query, setQuery] = useState(initialQuery);
  const [docType, setDocType] = useState<DocType | "">(initialType);
  const requestedInspect = searchParams.get("inspect") === "1";
  const [inspect, setInspect] = useState(requestedInspect);
  const requestedRerank = searchParams.get("rerank") === "1";
  const [rerank, setRerank] = useState(requestedRerank);
  const [loaded, setLoaded] = useState<{ key: string; response: RetrievalResponse } | null>(null);
  const scopeKey = JSON.stringify([pid, scopedDocument, revisionFilter, initialQuery.trim(), initialType, requestedRerank]);
  const response = loaded?.key === scopeKey ? loaded.response : null;
  const degraded = response?.degraded ?? [];
  // Bounding boxes and local ranking diagnostics are not missing search coverage.
  const notices = degraded.filter((reason) =>
    !["bbox_unavailable", "embedding_local_fallback", "rerank_local_heuristic"].includes(reason) &&
    !reason.startsWith("graph_duplicate_skipped:") && !reason.startsWith("below_similarity_threshold:"));
  const noticeLabel = (reason: string) => {
    const [key, count] = reason.split(":");
    if (key === "extraction_partial") return t("search.extractionPartial", { count: Number(count) });
    if (key === "extraction_unknown") return t("search.extractionUnknown", { count: Number(count) });
    if (key === "historical_model") return t("search.historicalModel");
    return Object.hasOwn(DEGRADED_LABELS, reason) ? t(DEGRADED_LABELS[reason]) : t("search.limited");
  };
  const limited = notices.some((reason) => !reason.startsWith("historical_model:"));
  // Older servers did not attest text matches. Never label them as verified.
  const directCount = response?.chunks.filter((row) =>
    "text_match" in row && row.text_match === true).length ?? 0;
  const resultSource = (result: RetrievedChunk) => response?.sources.find(
    (source) => source.id === result.document_id && source.revision_id === result.revision_id,
  );
  const [selected, setSelected] = useState<RetrievedChunk | null>(null);
  const [evidence, setEvidence] = useState<EvidenceResponse | null>(null);
  const triggerRef = useRef<HTMLElement | null>(null);
  const drawerCloseRef = useRef<HTMLButtonElement | null>(null);
  const hadSelectionRef = useRef(false);

  // Never reuse a completed response after navigation or publication. Coalesce only
  // concurrent reads of the same scope within this mounted screen.
  const inFlight = useRef(new Map<string, Promise<RetrievalResponse>>());
  const searchAction = useAsyncAction();
  const evidenceAction = useAsyncAction();
  const { loading: searchLoading, error: searchError, run: runSearchAction, reset: resetSearch } = searchAction;
  const {
    loading: evidenceLoading,
    error: evidenceError,
    run: runEvidence,
    reset: resetEvidence,
  } = evidenceAction;

  const runSearch = useCallback(
    async (text: string, type: DocType | "", options?: { force?: boolean; rerank?: boolean }) => {
      const trimmed = text.trim();
      if (!trimmed) return;

      setSelected(null);
      setEvidence(null);
      resetEvidence();
      triggerRef.current = null;

      const useRerank = options?.rerank ?? false;
      const key = JSON.stringify([pid, scopedDocument, revisionFilter, trimmed, type, useRerank]);
      setLoaded(null);
      const inFlightSearches = inFlight.current;
      let request = options?.force ? undefined : inFlightSearches.get(key);
      if (!request) {
        request = retrieve(pid, {
          query: trimmed,
          ...(scopedDocument ? { document_ids: [scopedDocument] } : {}),
          filters: {
            ...(type ? { doc_types: [type] } : {}),
            ...(revisionFilter ? { revision_id: revisionFilter } : {}),
          },
          top_k: 12,
          rerank: useRerank,
        });
        inFlightSearches.set(key, request);
        void request
          .finally(() => {
            if (inFlightSearches.get(key) === request) inFlightSearches.delete(key);
          })
          .catch(() => undefined);
      }

      await runSearchAction(async (isCurrent) => {
        const result = await request;
        if (isCurrent()) setLoaded({ key, response: result });
      });
    },
    [pid, scopedDocument, revisionFilter, resetEvidence, runSearchAction],
  );

  useEffect(() => {
    setQuery(initialQuery);
    setDocType(initialType);
    setRerank(requestedRerank);
    setInspect(requestedInspect);
    if (initialQuery) {
      void runSearch(initialQuery, initialType, { rerank: requestedRerank });
    } else {
      resetSearch();
      resetEvidence();
      setSelected(null);
      setEvidence(null);
      setLoaded(null);
    }
  }, [initialQuery, initialType, requestedRerank, requestedInspect, runSearch, resetSearch, resetEvidence]);

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!query.trim()) return;

    const next = new URLSearchParams();
    next.set("q", query.trim());
    if (docType) next.set("type", docType);
    if (revisionFilter) next.set("revision", revisionFilter);
    if (revisionFilter && scopedDocument) next.set("document", scopedDocument);
    if (inspect) next.set("inspect", "1");
    if (rerank) next.set("rerank", "1");

    // A click is an explicit refresh even if only diagnostics changed, or
    // the same parameters are being submitted after publication.
    if (query.trim() === initialQuery && docType === initialType &&
        inspect === requestedInspect && rerank === requestedRerank) {
      void runSearch(query, docType, { force: true, rerank });
    } else {
      setSearchParams(next);
    }
  }

  async function openEvidence(result: RetrievedChunk, trigger?: HTMLElement) {
    if (trigger) triggerRef.current = trigger;
    setSelected(result);
    setEvidence(null);

    const evidenceId = result.evidence_id;
    if (!evidenceId) {
      resetEvidence();
      return;
    }

    await runEvidence(async (isCurrent) => {
      const loaded = await getEvidence(evidenceId);
      if (!matchesEvidence(loaded, evidenceId, result.document_id, result.revision_id, asLocator(result.locator))) {
        throw new Error(t("evidence.mismatch"));
      }
      if (isCurrent()) setEvidence(loaded);
    });
  }

  const closeEvidence = useCallback(() => {
    setSelected(null);
    setEvidence(null);
    resetEvidence();
    const trigger = triggerRef.current;
    triggerRef.current = null;
    trigger?.focus();
  }, [resetEvidence]);

  useEffect(() => {
    if (!selected) return;
    function onKeyDown(event: KeyboardEvent) {
      if (modal && event.key === "Tab" && drawer.current) {
        const tabbable = drawer.current.querySelectorAll<HTMLElement>("button:not([disabled]),a[href]");
        const first = tabbable[0];
        const last = tabbable[tabbable.length - 1];
        if (!drawer.current.contains(document.activeElement) ||
            document.activeElement === (event.shiftKey ? first : last)) {
          event.preventDefault();
          (event.shiftKey ? last : first)?.focus();
        }
      }
      if (event.key === "Escape") {
        event.preventDefault();
        closeEvidence();
      }
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [selected, closeEvidence, modal]);

  useEffect(() => {
    if (!selected) {
      hadSelectionRef.current = false;
      return;
    }

    if (!hadSelectionRef.current) {
      drawerCloseRef.current?.focus();
      hadSelectionRef.current = true;
    }

    if (!modal) return;
    if (!drawer.current?.contains(document.activeElement)) drawerCloseRef.current?.focus();
    document.body.classList.add("drawer-open");
    return () => document.body.classList.remove("drawer-open");
  }, [selected, modal]);

  useEffect(() => {
    const id = location.state?.focusChunk;
    if (response && id && !selected) {
      const target = Array.from(document.querySelectorAll<HTMLElement>("[data-chunk]"))
        .find((card) => card.dataset.chunk === id);
      target?.querySelector<HTMLElement>(".result-actions button, .result-actions a")?.focus();
    }
  }, [response, location.key]);

  const locator = asLocator(evidence?.locator ?? selected?.locator);
  const selectedSource = selected ? resultSource(selected) : undefined;

  return (
    <AppShell me={me} project={membership} active="search" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("search.title")}</h1>
          <p className="page-subtitle">{t("search.subtitle")}</p>
        </div>
        {response ? (
          <div className="row">
            <span className="chip">
              {t("search.candidates")}: {response.stats.candidates}
            </span>
            <span className="chip num">{response.stats.latency_ms} ms</span>
            {limited ? (
              <span className="badge badge-warn">
                {t("search.degraded")}: {notices.length}
              </span>
            ) : null}
          </div>
        ) : null}
      </div>

      <form className="panel panel-body search-form" onSubmit={submit}>
        <div className="filters">
          {revisionFilter ? (
            <span className="chip chip-accent" title={revisionFilter}>
              {t("search.revisionScoped")}: {revisionFilter.slice(0, 8)}
            </span>
          ) : null}
          {revisionLocation && <Link className="btn btn-secondary" to={revisionLocation}>
            {t("search.scopedEditionDetails")}
          </Link>}
          <input
            className="input search-query"
            aria-label={t("search.title")}
            placeholder={t("search.placeholder")}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            autoFocus
          />
          <select
            className="select"
            value={docType}
            onChange={(event) => setDocType(event.target.value as DocType | "")}
            aria-label={t("search.docType")}
          >
            <option value="">{t("common.all")}</option>
            {DOC_TYPES.map((type) => (
              <option key={type} value={type}>
                {t(`docType.${type}` as MessageKey)}
              </option>
            ))}
          </select>
          <label className="check">
            <input
              type="checkbox"
              checked={rerank}
              onChange={(event) => setRerank(event.target.checked)}
            />
            {t("search.rerank")}
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={inspect}
              onChange={(event) => setInspect(event.target.checked)}
            />
            {t("search.inspect")}
          </label>
          <button className="btn btn-primary" type="submit" disabled={searchLoading}>
            {searchLoading ? t("search.searching") : t("search.submit")}
          </button>
        </div>
      </form>

      {searchError ? (
        <div className="page-error">
          <ErrorNotice error={searchError} onRetry={() => void runSearch(initialQuery, initialType, { force: true, rerank: requestedRerank })} />
        </div>
      ) : null}

      {notices.length > 0 && (
        <div className="page-notice" role="status">
          {[...new Set(notices.map(noticeLabel))].join(" ")}
        </div>
      )}
      {inspect && response ? (
        <div className="row row-wrap inspect-strip">
          <span className="chip">{t("search.strategy")}: {response.selected_strategy}</span>
          <span>{response.strategy_reason}</span>
          {response.stages.map((stage) => (
            <span className="chip" key={stage.seq}>{stage.stage}: {stage.kept}/{stage.candidates}</span>
          ))}
          {degraded.map((item) => (
            <span key={item} className="badge badge-warn">{item}</span>
          ))}
        </div>
      ) : null}

      <div className={`search-layout${selected ? " has-evidence" : ""}`}>
        <section className="stack results-pane">
          {searchError ? null : searchLoading ? (
            <div className="panel panel-body stack">
              <div className="skeleton skeleton-50" />
              <div className="skeleton skeleton-80" />
              <div className="skeleton skeleton-65" />
            </div>
          ) : response && response.chunks.length === 0 ? (
            <div className="panel">
              {limited ? (
                <EmptyState title={t("search.incomplete")} />
              ) : (
                <EmptyState title={t("search.empty")} hint={t("search.emptyHint")} />
              )}
            </div>
          ) : !response ? (
            <div className="panel">
              <EmptyState title={t("search.title")} hint={t("search.placeholder")} />
            </div>
          ) : (
            <>
              <div className="row row-between">
                <span className="panel-title">
                  {t("search.direct")} · {directCount} / {t("search.related")} · {response.chunks.length - directCount}
                </span>
              </div>
              {directCount === 0 && (
                <p className="muted" role="status">{t(limited ? "search.incomplete" : "search.relatedOnly")}</p>
              )}
              {response.chunks.map((result) => {
                const resultLocator = asLocator(result.locator);
                const source = resultSource(result);
                return (
                  <article
                    key={result.chunk_id}
                    data-chunk={result.chunk_id}
                    className="result-card"
                    data-selected={selected?.chunk_id === result.chunk_id}
                  >
                    <div className="result-head">
                      <div>
                        <div className="result-title">{source?.title ?? result.document_id}</div>
                        <span className="chip">
                          {"text_match" in result && result.text_match === true ? t("search.direct") : t("search.related")}
                        </span>
                        <div className="result-meta">
                          {source && t(`docType.${source.doc_type}` as MessageKey)} ·{" "}
                          {locationLabel(resultLocator, t)}
                        </div>
                        {inspect ? (
                          <div className="result-inspect">
                            <span className="chip num">
                              {t("search.score")}: {result.score.toFixed(4)}
                            </span>
                            {(result.recall_sources ?? []).map((source) => (
                              <span key={source} className="chip">
                                {source}
                              </span>
                            ))}
                          </div>
                        ) : null}
                      </div>
                    </div>
                    <div>
                      <div className="label">{t("search.quote")}</div>
                      <div className="quote quote-clamp">{result.quote}</div>
                      {matchedRows(resultLocator).map((row) => (
                        <button key={row.evidence_id} className="btn btn-sm" type="button"
                          onClick={(event) => void openEvidence({
                            ...result, evidence_id: row.evidence_id,
                            locator: { kind: "xlsx", sheet: row.sheet, range: row.range },
                          }, event.currentTarget)}>
                          {t("search.openEvidence")} · {row.sheet} {row.range}
                        </button>
                      ))}
                    </div>
                    <div className="result-actions">
                      {result.evidence_id ? (
                        <button
                          className="btn btn-primary btn-sm"
                          onClick={(event) => void openEvidence(result, event.currentTarget)}
                        >
                          {t("search.openEvidence")}
                        </button>
                      ) : (
                        <Link
                          className="btn btn-primary btn-sm"
                          to={sourceHref(pid, result)}
                          state={{ search: location.search, focusChunk: result.chunk_id }}
                        >
                          {t("evidence.openSource")}
                        </Link>
                      )}
                    </div>
                  </article>
                );
              })}
            </>
          )}
        </section>

        {selected ? (
          <>
            <div className="drawer-backdrop" onClick={closeEvidence} aria-hidden="true" />
            <aside ref={drawer} role={modal ? "dialog" : undefined} aria-modal={modal || undefined} className="drawer search-drawer" aria-label={t("evidence.title")}>
              <div className="drawer-head">
                <span className="panel-title">{t("evidence.title")}</span>
                <button
                  ref={drawerCloseRef}
                  className="btn btn-ghost btn-sm"
                  onClick={closeEvidence}
                  aria-label={t("common.close")}
                >
                  {t("common.close")}
                </button>
              </div>
              <div className="drawer-body">
                <div className="evidence-doc">
                  <strong>{selectedSource?.title ?? selected.document_id}</strong>
                  <span className="result-meta">
                    {selectedSource && t(`docType.${selectedSource.doc_type}` as MessageKey)} ·{" "}
                    {locationLabel(locator, t)}
                  </span>
                </div>
                {evidenceLoading ? (
                  <div className="skeleton skeleton-80" />
                ) : evidenceError ? (
                  <ErrorNotice
                    error={evidenceError}
                    onRetry={() => void openEvidence(selected)}
                  />
                ) : evidence ? (
                  <>
                    <div className="label">{t("evidence.quote")}</div>
                    <div className="quote">{evidence.quote}</div>
                    {evidence.context_before ? (
                      <div>
                        <div className="label">{t("evidence.contextBefore")}</div>
                        <div className="context">{evidence.context_before}</div>
                      </div>
                    ) : null}
                    {evidence.context_after ? (
                      <div>
                        <div className="label">{t("evidence.contextAfter")}</div>
                        <div className="context">{evidence.context_after}</div>
                      </div>
                    ) : null}
                    <Link
                      className="btn btn-primary"
                      to={sourceHref(pid, selected)}
                      state={{ search: location.search, focusChunk: selected.chunk_id }}
                    >
                      {t("evidence.openSource")}
                    </Link>
                  </>
                ) : (
                  <p className="muted drawer-empty">{t("evidence.missing")}</p>
                )}
              </div>
            </aside>
          </>
        ) : null}
      </div>
    </AppShell>
  );
}
