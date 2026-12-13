import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice } from "../components/ui";
import {
  getGraphStats,
  getJob,
  getGraphSubgraph,
  getOntology,
  getTraceability,
  rebuildGraph,
  searchGraphEntities,
} from "../lib/api";
import type {
  GraphEntity,
  GraphStatsResponse,
  GraphSubgraphResponse,
  Me,
  Membership,
  OntologyResponse,
  TraceabilityResponse,
} from "../lib/types";
import { PROJECTED_TYPES, asLocator } from "../lib/types";
import { locationLabel } from "../lib/evidence";
import { useT } from "../i18n";

const WIDTH = 900;
const HEIGHT = 520;

type SourceProperties = {
  document_id?: string;
  revision_id?: string;
  node_type?: string;
  locator?: unknown;
};

function sourceProperties(node: GraphEntity) {
  return (node.properties ?? {}) as SourceProperties;
}

// Names often share a long document title. Keep the identifying suffix on
// the canvas and the full structural position in the accessible list.
function shortLabel(name: string) {
  const chars = Array.from(name);
  return chars.length <= 16 ? name : "…" + chars.slice(-15).join("");
}

export function GraphPage({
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
  const [stats, setStats] = useState<GraphStatsResponse | null>(null);
  const [ontology, setOntology] = useState<OntologyResponse | null>(null);
  const [entities, setEntities] = useState<GraphEntity[]>([]);
  const [query, setQuery] = useState("");
  const [entityType, setEntityType] = useState("");
  const [selected, setSelected] = useState<GraphEntity | null>(null);
  const [graph, setGraph] = useState<GraphSubgraphResponse | null>(null);
  const [trace, setTrace] = useState<TraceabilityResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [detailLoading, setDetailLoading] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const [listError, setListError] = useState<unknown>(null);
  const [moreError, setMoreError] = useState<unknown>(null);
  const [continuation, setContinuation] = useState<{ q: string; type: string; cursor: string } | null>(null);
  const [paging, setPaging] = useState(false);
  const [page, setPage] = useState(0);
  const [job, setJob] = useState<string | null>(null);
  const [jobError, setJobError] = useState<unknown>(null);
  const [jobStatus, setJobStatus] = useState("");
  const selection = useRef(0);
  const listing = useRef(0);

  const selectEntity = useCallback(async (entity: GraphEntity | null) => {
    const id = ++selection.current;
    setPage(0);
    setSelected(entity);
    setGraph(null);
    setTrace(null);
    setError(null);
    setDetailLoading(!!entity);
    if (!entity) return;
    try {
      const [subgraph, traceability] = await Promise.all([
        getGraphSubgraph(pid, entity.id, 1),
        getTraceability(pid, entity.id),
      ]);
      if (id !== selection.current) return;
      setGraph(subgraph);
      setTrace(traceability);
    } catch (cause) {
      if (id === selection.current) setError(cause);
    } finally {
      if (id === selection.current) setDetailLoading(false);
    }
  }, [pid]);

  const load = useCallback(async (q = "", type = "") => {
    const id = ++listing.current;
    setLoading(true);
    setPaging(false);
    setListError(null);
    setMoreError(null);
    setContinuation(null);
    setEntities([]);
    void selectEntity(null);
    try {
      const [graphStats, published, results] = await Promise.all([
        getGraphStats(pid),
        getOntology(pid),
        searchGraphEntities(pid, { q, entityType: type || undefined, limit: 50 }),
      ]);
      if (id !== listing.current) return;
      setStats(graphStats);
      setOntology(published);
      setEntities(results.items);
      if (results.next_cursor) setContinuation({ q, type, cursor: results.next_cursor });
      if (results.items[0]) void selectEntity(results.items[0]);
    } catch (cause) {
      if (id === listing.current) setListError(cause);
    } finally {
      if (id === listing.current) setLoading(false);
    }
  }, [pid, selectEntity]);

  useEffect(() => {
    void load();
  }, [load]);

  async function loadMore() {
    if (paging || !continuation) return;
    const id = ++listing.current;
    const { q, type, cursor } = continuation;
    setPaging(true);
    setMoreError(null);
    try {
      const result = await searchGraphEntities(pid, { q, entityType: type || undefined, limit: 50, cursor });
      if (id !== listing.current) return;
      setEntities((current) => {
        const seen = new Set(current.map((item) => item.id));
        return [...current, ...result.items.filter((item) => !seen.has(item.id))];
      });
      setContinuation(result.next_cursor ? { q, type, cursor: result.next_cursor } : null);
    } catch (cause) {
      if (id === listing.current) setMoreError(cause);
    } finally {
      if (id === listing.current) setPaging(false);
    }
  }

  async function enqueueRebuild() {
    setJobError(null);
    setJobStatus("");
    setJob("requesting");
    try {
      const accepted = await rebuildGraph(pid);
      setJobStatus(accepted.status);
      setJob(accepted.job_id);
    } catch (cause) {
      setJob(null);
      setJobError(cause);
    }
  }

  useEffect(() => {
    if (!job || job === "requesting") return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function check(id: string) {
      try {
        const result = await getJob(id);
        if (cancelled) return;
        setJobError(null);
        setJobStatus(result.status);
        if (["SUCCEEDED", "FAILED", "CANCELLED", "TIMEOUT", "SUCCEEDED_WITH_ERRORS"].includes(result.status)) {
          const next = await getGraphStats(pid);
          if (!cancelled) { setStats(next); setJob(null); }
          return;
        }
        timer = setTimeout(() => void check(id), 2000);
      } catch (cause) {
        if (cancelled) return;
        setJobError(cause);
        setJob(null);
      }
    }
    void check(job);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [pid, job]);

  const root = graph?.nodes.find((node) => node.id === selected?.id);
  const children = graph?.nodes.filter((node) => node.id !== selected?.id) ?? [];
  const pageSize = 6;
  const visible = root ? [root, ...children.slice(page * pageSize, (page + 1) * pageSize)] : [];
  const positions = layout(visible);
  const properties = selected ? sourceProperties(selected) : null;
  const locator = asLocator(properties?.locator);
  const sourceParams = new URLSearchParams({ revision: selected?.revision ?? "" });
  const structural = !!selected && selected.entity_type !== "Document" && !locator.page;
  if (locator.page) sourceParams.set("page", String(locator.page));
  if (structural) sourceParams.set("node_id", selected.id);

  function nodeLabel(node: GraphEntity) {
    const pos = asLocator(sourceProperties(node).locator);
    if (!pos.kind || node.entity_type === "Document") return node.name;
    const label = locationLabel(pos, t);
    return label === t("evidence.noLocation") || node.name.includes(label)
      ? node.name : node.name + " · " + label;
  }

  return (
    <AppShell me={me} project={membership} active="graph" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("graph.title")}</h1>
          <p className="page-subtitle">{t("graph.subtitle")}</p>
        </div>
        <div className="row">
          {stats ? (
            <>
              <span className="chip num">{t("graph.nodes")}: {stats.pg_nodes}</span>
              <span className="chip num">{t("graph.relationships")}: {stats.pg_relationships}</span>
              {stats.projection_mode === "off" && <span className="chip">{t("graph.projectionOff")}</span>}
              {stats.projection_mode === "paused" && <span className="chip">{t("graph.projectionPaused")}</span>}
              {stats.projection_mode === "live" && (
                <>
                  <span className="chip num">
                    Neo4j:{" "}
                    {stats.neo4j_nodes == null
                      ? t("graph.neo4jUnavailable")
                      : `${stats.neo4j_nodes}/${stats.neo4j_relationships}`}
                  </span>
                  <span className="chip num">
                    {t("graph.drift")}:{" "}
                    {stats.drift_rate == null ? "—" : stats.drift_rate.toFixed(3)}
                  </span>
                  <span className="chip num">
                    {t("graph.lastDrift")}: {stats.last_drift_checked_at ? new Date(stats.last_drift_checked_at).toLocaleString("ja-JP") : "-"}
                  </span>
                  {stats.drift_degraded ? <span className="chip chip-warn">{t("graph.driftDegraded")}</span> : null}
                  <span className="chip num">
                    {t("graph.lastBuild")}: {stats.last_build ? `${stats.last_build.status}${stats.last_build.drift_rate != null ? ` / ${stats.last_build.drift_rate.toFixed(3)}` : ""}` : "-"}
                  </span>
                </>
              )}
              {(stats.projection_mode !== "off" || stats.pending_events > 0) && (
                <span className="chip num">{t("graph.pendingEvents")}: {stats.pending_events}</span>
              )}
              <span className="chip">{t("graph.ontologyVersion")}: {stats.ontology_version}</span>
            </>
          ) : null}
          <Link className="btn btn-sm" to={`/projects/${membership.project_id}/ontology`}>
            {t("graph.openOntology")}
          </Link>
          {membership.role === "OWNER" && stats?.projection_mode === "live" && (
            <button className="btn btn-sm" disabled={loading || !!job} onClick={() => void enqueueRebuild()}>
              {t("graph.rebuild")}
            </button>
          )}
        </div>
      </div>

      {stats?.projection_mode === "live" && stats.rebuild_required && (
        <div className="page-notice" role="status">{t("graph.rebuildRequired")}</div>
      )}
      {jobStatus && <div role="status">{t("graph.rebuild")}: {jobStatus}</div>}
      {jobError ? <ErrorNotice error={jobError} /> : null}
      {listError ? <div className="page-error"><ErrorNotice error={listError} onRetry={() => void load(query.trim(), entityType)} /></div> : null}
      {error ? <div className="page-error"><ErrorNotice error={error} onRetry={() => void selectEntity(selected)} /></div> : null}

      <form
        className="panel panel-body filters section-gap"
        onSubmit={(event) => {
          event.preventDefault();
          void load(query.trim(), entityType);
        }}
      >
        <input
          className="input search-query"
          aria-label={t("graph.searchPlaceholder")}
          placeholder={t("graph.searchPlaceholder")}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <select
          className="select"
          value={entityType}
          onChange={(event) => setEntityType(event.target.value)}
          aria-label={t("graph.entityType")}
        >
          <option value="">{t("common.all")}</option>
          {ontology?.entity_types.filter((type) => PROJECTED_TYPES.has(type.name)).map((type) => (
            <option key={type.name} value={type.name}>
              {type.display_name_ja}
            </option>
          ))}
        </select>
        <button className="btn btn-primary" type="submit">{t("search.submit")}</button>
      </form>

      {loading ? (
        <div className="panel panel-body stack">
          <div className="skeleton skeleton-50" />
          <div className="skeleton skeleton-80" />
        </div>
      ) : listError ? null : (
        <div className="graph-layout">
          <aside className="panel">
            <div className="panel-head">
              <span className="panel-title">{t("graph.entities")}</span>
              <span className="chip num" role="status">
                {t("graph.loaded", { count: entities.length })}{continuation ? "+" : ""}
              </span>
            </div>
            <div className="panel-body">
              {entities.length === 0 ? (
                <EmptyState title={t("graph.empty")} hint={t("graph.searchPlaceholder")} />
              ) : (
                <ul className="tree-list">
                  {entities.map((entity) => (
                    <li key={entity.id}>
                      <button
                        className="tree-item"
                        data-selected={selected?.id === entity.id}
                        onClick={() => void selectEntity(entity)}
                      >
                        <span style={{ overflowWrap: "anywhere" }}>{nodeLabel(entity)}</span>
                        <span className="faint">{entity.entity_type}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
              {moreError ? <ErrorNotice error={moreError} onRetry={() => void loadMore()} /> : null}
              {continuation && !moreError && <button className="btn btn-sm" disabled={paging}
                onClick={() => void loadMore()}>{t(paging ? "common.loading" : "graph.more")}</button>}
            </div>
          </aside>

          <section className="stack">
            <div className="panel">
              <div className="panel-head">
                <span className="panel-title">{t("graph.subgraph")}</span>
                {graph && <span className="chip num">{graph.edges.length}</span>}
              </div>
              <div className="panel-body">
                {detailLoading ? <span role="status">{t("common.loading")}</span> : error ? null : graph && root ? (
                  <>
                  {children.length > pageSize && <div className="row">
                    <button className="btn btn-sm" disabled={page === 0} onClick={() => setPage(page - 1)}>{t("graph.prev")}</button>
                    <span>{page * pageSize + 1}–{Math.min(children.length, (page + 1) * pageSize)} / {children.length}</span>
                    <button className="btn btn-sm" disabled={(page + 1) * pageSize >= children.length} onClick={() => setPage(page + 1)}>{t("graph.next")}</button>
                  </div>}
                  {"has_more" in graph && graph.has_more === true && <p role="status">{t("graph.truncated")}</p>}
                  <svg
                    className="graph-canvas"
                    viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
                    role="group"
                    aria-label={t("graph.subgraph")}
                  >
                    {graph.edges.map((edge) => {
                      const from = positions.get(edge.src_id);
                      const to = positions.get(edge.dst_id);
                      if (!from || !to) return null;
                      return (
                        <g key={`${edge.src_id}-${edge.dst_id}-${edge.rel_type}`}>
                          <line
                            x1={from.x}
                            y1={from.y}
                            x2={to.x}
                            y2={to.y}
                            className="graph-edge"
                          />
                          <text
                            x={(from.x + to.x) / 2}
                            y={(from.y + to.y) / 2 - 4}
                            className="graph-edge-label"
                          >
                            {edge.rel_type}
                          </text>
                        </g>
                      );
                    })}
                    {visible.map((node) => {
                      const point = positions.get(node.id);
                      if (!point) return null;
                      return (
                        <g
                          key={node.id}
                          className="graph-node"
                          data-selected={selected?.id === node.id}
                          role="button"
                          tabIndex={0}
                          aria-label={nodeLabel(node)}
                          aria-pressed={selected?.id === node.id}
                          onKeyDown={(event) => {
                            if (event.key !== "Enter" && event.key !== " ") return;
                            event.preventDefault();
                            void selectEntity(node);
                          }}
                          onClick={() => void selectEntity(node)}
                        >
                          <title>{nodeLabel(node)}</title>
                          <circle cx={point.x} cy={point.y} r={point.root ? 26 : 18} />
                          <text x={point.x} y={point.y + 34} textAnchor="middle">
                            {shortLabel(nodeLabel(node))}
                          </text>
                        </g>
                      );
                    })}
                  </svg>
                  <ul className="tree-list">
                    {visible.slice(1).map((node) => <li key={node.id}>
                      <button className="tree-item" style={{overflowWrap: "anywhere"}} onClick={() => void selectEntity(node)}>{nodeLabel(node)}</button>
                    </li>)}
                  </ul>
                  </>
                ) : (
                  <p className="muted m-0">{t("graph.selectHint")}</p>
                )}
              </div>
            </div>

            <div className="panel">
              <div className="panel-head">
                <span className="panel-title">{t("graph.detail")}</span>
                {selected ? <span className="chip">{selected.entity_type}</span> : null}
              </div>
              <div className="panel-body stack">
                {detailLoading ? (
                  <div className="skeleton skeleton-60" />
                ) : error ? null : selected ? (
                  <>
                    <div className="row row-wrap">
                      <strong style={{ overflowWrap: "anywhere" }}>{nodeLabel(selected)}</strong>
                      {properties?.document_id && properties.revision_id === selected.revision && (
                        <Link className="btn btn-sm" to={`/projects/${pid}/documents/${properties.document_id}${structural ? "/explorer" : ""}?${sourceParams}`}>
                          {t(structural ? "graph.openStructure" : "evidence.openSource")}
                        </Link>
                      )}
                      <span className="chip num">{t("graph.revision")}: {selected.revision.slice(0, 8)}</span>
                      <span className="chip">{selected.resolution}</span>
                    </div>
                    <div>
                      <div className="label">{t("graph.ancestors")}</div>
                      <div className="row row-wrap">
                        {(trace?.ancestors ?? []).map((item) => (
                          <button
                            key={item.id}
                            className="chip"
                            onClick={() => void selectEntity(item)}
                          >
                            {item.name} · {item.entity_type}
                          </button>
                        ))}
                        {!trace?.ancestors.length ? <span className="faint">—</span> : null}
                      </div>
                    </div>
                    <div>
                      <div className="label">{t("graph.descendants")}</div>
                      <div className="row row-wrap">
                        {(trace?.descendants ?? []).map((item) => (
                          <button
                            key={item.id}
                            className="chip"
                            onClick={() => void selectEntity(item)}
                          >
                            {item.name} · {item.entity_type}
                          </button>
                        ))}
                        {!trace?.descendants.length ? <span className="faint">—</span> : null}
                      </div>
                    </div>
                  </>
                ) : (
                  <p className="muted m-0">{t("graph.selectHint")}</p>
                )}
              </div>
            </div>
          </section>
        </div>
      )}
    </AppShell>
  );
}

function layout(nodes: GraphEntity[]): Map<string, { x: number; y: number; root: boolean }> {
  const positions = new Map<string, { x: number; y: number; root: boolean }>();
  if (nodes.length === 0) return positions;
  const root = nodes[0];
  positions.set(root.id, { x: WIDTH / 2, y: HEIGHT / 2, root: true });
  const others = nodes.slice(1);
  others.forEach((node, index) => {
    const angle = (Math.PI * 2 * index) / Math.max(others.length, 1) - Math.PI / 2;
    const radius = 185;
    positions.set(node.id, {
      x: WIDTH / 2 + Math.cos(angle) * 290,
      y: HEIGHT / 2 + Math.sin(angle) * radius,
      root: false,
    });
  });
  return positions;
}
