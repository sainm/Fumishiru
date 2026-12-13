import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { OfficePreview } from "../components/OfficePreview";
import { AppShell } from "../components/AppShell";
import { EmptyState, ErrorNotice } from "../components/ui";
import { getDocument, getDocumentChunks, getDocumentTree } from "../lib/api";
import { formatNumber } from "../lib/format";
import type {
  DocumentChunkSummary,
  DocumentDetail,
  Me,
  Membership,
  TreeNode,
} from "../lib/types";
import { useT } from "../i18n";

import { locationLabel } from "../lib/evidence";
import { asLocator } from "../lib/types";

export function ChunkExplorerPage({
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
  const [params] = useSearchParams();
  const requested = params.get("revision") || undefined;
  const nodeId = params.get("node_id") || undefined;
  const [document, setDocument] = useState<DocumentDetail | null>(null);
  const [nodes, setNodes] = useState<TreeNode[]>([]);
  const [crumbs, setCrumbs] = useState<TreeNode[]>([]);
  const [chunks, setChunks] = useState<DocumentChunkSummary[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const [selectedNode, setSelectedNode] = useState<TreeNode | null>(null);
  const [selectedChunk, setSelectedChunk] = useState<DocumentChunkSummary | null>(null);
  const [loading, setLoading] = useState(true);
  const [treeLoading, setTreeLoading] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const revisionId = requested ?? document?.current_revision?.id;
  const [treeCursor, setTreeCursor] = useState<string | null>(null);
  const [paging, setPaging] = useState(false);
  const sequence = useRef(0);

  const load = useCallback(async () => {
    const seq = ++sequence.current;
    setLoading(true);
    setError(null);
    setSelectedChunk(null);
    setDocument(null);
    setSelectedNode(null);
    setChunks([]);
    setNodes([]);
    setCrumbs([]);
    setTreeCursor(null);
    setHasMore(false);
    try {
      const loaded = await getDocument(did);
      const fixed = requested ?? loaded.current_revision?.id;
      if (loaded.id !== did || loaded.project_id !== membership.project_id || !fixed || (nodeId && !requested)) {
        throw new Error(t("document.requestedRevisionMissing"));
      }
      const [tree, list] = await Promise.all([
        getDocumentTree(did, { revisionId: fixed, parent: nodeId }),
        getDocumentChunks(did, { revisionId: fixed, nodeId }),
      ]);
      if (seq !== sequence.current) return;
      if (nodeId) {
        const target = tree.parent_node;
        if (!target || target.id !== nodeId) throw new Error(t("document.requestedRevisionMissing"));
        setSelectedNode(target);
        setCrumbs([target]);
      }
      setDocument(loaded);
      setNodes(tree.nodes);
      setTreeCursor(tree.next_cursor ?? null);
      setChunks(list.items);
      setCursor(list.next_cursor ?? null);
      setHasMore(list.has_more);
      setSelectedChunk(list.items[0] ?? null);
    } catch (cause) {
      if (seq === sequence.current) setError(cause);
    } finally {
      if (seq === sequence.current) {
        setLoading(false);
        setTreeLoading(false);
        setPaging(false);
      }
    }
  }, [did, requested, nodeId, membership.project_id, t]);

  useEffect(() => {
    void load();
    return () => { sequence.current++; };
  }, [load]);

  async function browse(node: TreeNode | null, trail: TreeNode[], keepSiblings = false) {
    if (!revisionId) return;
    const seq = ++sequence.current;
    setError(null);
    setSelectedNode(node);
    setTreeLoading(true);
    setChunks([]);
    setSelectedChunk(null);
    setHasMore(false);
    try {
      const [tree, list] = await Promise.all([
        keepSiblings ? null : getDocumentTree(did, { revisionId, parent: node?.id }),
        getDocumentChunks(did, { revisionId, nodeId: node?.id }),
      ]);
      if (seq !== sequence.current) return;
      if (tree) {
        setNodes(tree.nodes);
        setCrumbs(trail);
        setTreeCursor(tree.next_cursor ?? null);
      }
      setChunks(list.items);
      setSelectedChunk(list.items[0] ?? null);
      setCursor(list.next_cursor ?? null);
      setHasMore(list.has_more);
    } catch (cause) {
      if (seq === sequence.current) setError(cause);
    } finally {
      if (seq === sequence.current) setTreeLoading(false);
    }
  }

  async function loadMore(tree: boolean) {
    if (!revisionId || paging || treeLoading) return;
    const seq = sequence.current;
    setError(null);
    setPaging(true);
    try {
      if (tree && treeCursor) {
        const next = await getDocumentTree(did, { revisionId, parent: crumbs.at(-1)?.id, cursor: treeCursor });
        if (seq !== sequence.current) return;
        setNodes((items) => [...items, ...next.nodes]);
        setTreeCursor(next.next_cursor ?? null);
      } else if (!tree && cursor) {
        const next = await getDocumentChunks(did, { revisionId, nodeId: selectedNode?.id, cursor });
        if (seq !== sequence.current) return;
        setChunks((items) => [...items, ...next.items]);
        setCursor(next.next_cursor ?? null);
        setHasMore(next.has_more);
      }
    } catch (cause) {
      if (seq === sequence.current) setError(cause);
    } finally {
      setPaging(false);
    }
  }

  const scope = revisionId ? "?revision=" + encodeURIComponent(revisionId) : "";
  const searchScope = revisionId ? "?" + new URLSearchParams({ revision: revisionId, document: did }) : "";

  return (
    <AppShell me={me} project={membership} active="documents" onLoggedOut={onLoggedOut}>
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("explorer.title")}</h1>
          <p className="page-subtitle">
            {document?.title ?? t("explorer.subtitle")} · {revisionId?.slice(0, 8)}
          </p>
        </div>
        <div className="row">
          <Link className="btn btn-sm" to={`/projects/${membership.project_id}/documents/${did}${scope}`}>
            {t("document.title")}
          </Link>
          <Link className="btn btn-sm" to={`/projects/${membership.project_id}/search${searchScope}`}>
            {t("search.title")}
          </Link>
        </div>
      </div>

      {error ? <div className="page-error"><ErrorNotice error={error} onRetry={() => void load()} /></div> : null}

      {loading ? (
        <div className="panel panel-body stack">
          <div className="skeleton" style={{ width: "40%" }} />
          <div className="skeleton" style={{ width: "70%" }} />
        </div>
      ) : error && !document ? null : (
        <div className="explorer-layout">
          <aside className="panel explorer-tree">
            <div className="panel-head">
              <span className="panel-title">{t("explorer.tree")}</span>
            </div>
            <div className="panel-body stack">
              <div className="row">
                <button className="btn btn-sm btn-ghost" onClick={() => void browse(null, [])}>
                  {t("explorer.root")}
                </button>
                {crumbs.map((crumb, index) => (
                  <button
                    key={crumb.id}
                    className="btn btn-sm btn-ghost"
                    onClick={() => void browse(crumb, crumbs.slice(0, index + 1))}
                  >
                    / {crumb.name ?? locationLabel(asLocator(crumb.locator), t)}
                  </button>
                ))}
              </div>
              {selectedNode && <p className="muted m-0" data-node={selectedNode.id}>
                {selectedNode.kind} · {locationLabel(asLocator(selectedNode.locator), t)}
              </p>}
              {treeLoading ? (
                <div className="skeleton" style={{ width: "80%" }} />
              ) : nodes.length === 0 ? (
                <p className="muted" style={{ margin: 0 }}>{t("explorer.noNodes")}</p>
              ) : (
                <ul className="tree-list">
                  {nodes.map((node) => (
                    <li key={node.id}>
                      <button
                        className="tree-item"
                        data-selected={selectedNode?.id === node.id}
                        onClick={() => void browse(node, [...crumbs, node], node.child_count === 0)}
                      >
                        <span>{node.name ?? node.kind}</span>
                        <span className="faint">
                          {node.kind}
                          {node.child_count > 0
                            ? ` · ${t("explorer.childCount", { count: node.child_count })}`
                            : ""}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
              {treeCursor && <button className="btn btn-sm more-nodes" disabled={paging || treeLoading}
                onClick={() => void loadMore(true)}>{t("documents.more")}</button>}
            </div>
          </aside>

          <section className="stack explorer-main">
            <div className="panel">
              <div className="panel-head">
                <span className="panel-title">
                  {t("explorer.chunks")} · {formatNumber(chunks.length, lang)}
                </span>
              </div>
              <div className="panel-body stack">
                {treeLoading ? <span role="status">{t("common.loading")}</span> : error && !chunks.length ? null : chunks.length === 0 ? (
                  <EmptyState title={t("explorer.noChunks")} hint={t("explorer.noChunksHint")} />
                ) : (
                  <div className="chunk-list">
                    {chunks.map((chunk) => (
                      <button
                        key={chunk.id}
                        className="chunk-card"
                        data-selected={selectedChunk?.id === chunk.id}
                        onClick={() => setSelectedChunk(chunk)}
                      >
                        <span className="row row-between">
                          <strong>{locationLabel(asLocator(chunk.locator), t)}</strong>
                          <span className="chip">{chunk.chunk_type}</span>
                        </span>
                        <span className="chunk-excerpt">{chunk.text.slice(0, 180)}</span>
                        <span className="faint">
                          {t("explorer.tokenCount", { count: chunk.token_count })} · #{chunk.ordinal + 1}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
                {hasMore ? (
                  <button className="btn btn-sm" disabled={paging || treeLoading} onClick={() => void loadMore(false)}>
                    {t("explorer.loadMore")}
                  </button>
                ) : null}
              </div>
            </div>

            <div className="panel explorer-detail">
              <div className="panel-head">
                <span className="panel-title">{t("explorer.detail")}</span>
                {selectedNode ? <span className="chip">{selectedNode.name ?? selectedNode.kind}</span> : null}
              </div>
              <div className="panel-body stack">
                {selectedChunk ? (
                  <>
                    <div className="row">
                      <span className="chip chip-accent">
                        {locationLabel(asLocator(selectedChunk.locator), t)}
                      </span>
                      <span className="chip">{selectedChunk.chunk_type}</span>
                      <span className="chip num">
                        {t("explorer.tokenCount", { count: selectedChunk.token_count })}
                      </span>
                    </div>
                    {["xlsx", "docx", "pptx"].includes(asLocator(selectedChunk.locator).kind ?? "")
                      ? <div className="chunk-text">
                          <OfficePreview location={asLocator(selectedChunk.locator)} text={selectedChunk.text} indexed />
                        </div>
                      : <pre className="chunk-text">{selectedChunk.text}</pre>}
                    <details>
                      <summary className="label">{t("explorer.locator")}</summary>
                      <pre className="mono chunk-locator">
                        {JSON.stringify(selectedChunk.locator, null, 2)}
                      </pre>
                    </details>
                  </>
                ) : (
                  <p className="muted" style={{ margin: 0 }}>{t("explorer.selectHint")}</p>
                )}
              </div>
            </div>
          </section>
        </div>
      )}
    </AppShell>
  );
}
